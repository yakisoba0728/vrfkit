"""Round intervals anchored to phase RPCs, with independent result and bomb joins."""
from __future__ import annotations

from bisect import bisect_right
from collections import Counter, defaultdict
from itertools import groupby

from ..parquet import Export, match_labels
from ..parquet import spike_events as bomb
from ..wire import InputError, finite_vector_text, indexed_member, is_i64, is_u32, require_u32_keys
from ._model import Table

LAYOUT = (
    "round_ordinal:i round_number:i reset_ms:l start_ms:l buy_end_ms:l post_round_ms:l side_switch_ms:l "
    "winning_team:s winning_role:s result:s attacker_team:s plant_ms:l plant_site:i defuse_ms:l explode_ms:l "
    "plant_x:d plant_y:d plant_z:d planter_guid:l defuser_guid:l defuse_reached_half:b plant_attempts:i "
    "defuse_taps:i ceremony:s ultimates_used:i observed_site_index:i site_source:s destination_site:s "
    "site_agrees_with_destination:b result_index has_played_result:b score_award:b"
)
COLUMNS = tuple(field.partition(":")[0] for field in LAYOUT.split())
PHASE = "MulticastSetPhase.NewPhase"
PHASES = dict(enumerate(("reset_ms", "start_ms", "buy_end_ms", "post_round_ms", "side_switch_ms"), 2))
NAMED = {2: "ClientResetRound", 3: "ClientRoundStart", 4: "ClientBuyPhaseEnd", 6: "Multicast Side Switch Event"}
NAMED_CALLS = frozenset(NAMED.values())
SPIKE = {"spikePlanted": "plant_ms", "spikeExploded": "explode_ms", "spikeDefused": "defuse_ms"}
RESULT = {"WinningTeam": "winning_team", "WinningTeamRole": "winning_role", "RoundResult": "result"}
CORE = ("RoundNumber", *RESULT)
EXTENDED = (*CORE, "WinningTeamMode", *(f"TeamResults[{i}].Team{key}" for i in range(2)
                                       for key in ("Name", "Number", "Role", "Outcome")))
PLAYED = {"elimination", "defuse", "detonate", "time_expired"}
OPPOSITE = {"Blue": "Red", "Red": "Blue"}
LOCATION, PLANTER, SITE_ARG = (bomb.PLANT + "." + s for s in ("PlantLocation", "BombPlanter", "PlantSite"))
CEREMONY = "ChosenCeremonyForRound"
START = bomb.START + ".Defuser"
SELECTED = {PHASE, *NAMED.values(), bomb.SITE, bomb.SITE_EFFECT, bomb.PLANT, LOCATION, PLANTER, SITE_ARG,
            CEREMONY, bomb.BEGIN, bomb.BEGIN + ".Planter", bomb.BEGIN + ".PlantSite", START, bomb.STOP,
            bomb.STATE, bomb.DEFUSER, bomb.SECTION}
_TIMED = ("round_number", "plant_site", *SPIKE.values(), "site_effects", "rpc_site", "effects_location",
          "rpc_location", "planter", "ceremony")
COUNT_KEYS = (
    *(f"phase {value}" for value in PHASES), "phase other", "phase repeated in a round (first kept)",
    *NAMED.values(), "named RPC repeated in its frame", "unstarted final round (dropped)",
    *("RoundResults " + key for key in ("entries", "identical projected resends", "joined to a played round",
                                        "awarded, not played", "awards at a started index")),
    "starts without a known result",
    *(key + suffix for suffix in (" before the first round", " repeated in a round (left null)") for key in _TIMED),
    "max |roundStarted - start_ms| ms", *("plant_site from " + k for k in (bomb.SITE, SITE_ARG, "default A")),
    "plants without a plant_site", "plant site sources disagree", "BombDestination name disagrees with plant_site",
    "plant location sources disagree", "BombLocation rows on an unnamed actor", "BombDestination GUIDs named two sites",
    "truncated BombPlantedRPC rows", "TimedBomb rows outside the actor scope", bomb.BEGIN + " invocations",
    bomb.START + " invocations", "defuse start RPCs without a defusing write", "defusing writes without a start RPC",
    *(kind + " recovered from paired RPCs" for kind in ("defuse taps", "defuse restarts", "same-millisecond defuse taps")),
    "uncorroborated defuse RPC pairs", bomb.STATE + " defusing writes", bomb.SECTION + " rows",
    "ceremony GUIDs without a class", "ceremony GUIDs named two classes", "characterUltimateUsed events",
    "switchTeams events", "switchTeams events on a side-switch round", "switchTeams events after the last played round",
    "TeamResults entries", "TeamResults disagreeing with the winner",
)


def spike_evidence(export):
    """Load the opt-in defuse evidence reader only when requested."""
    from ..parquet.spike_evidence import spike_evidence as read

    return read(export)


def _results(writes: dict, counts: Counter):
    """Permit exact contiguous repeats only. Two array positions cannot claim one number."""
    by_number = {}
    for index, series in writes.items():
        members = {}
        for _, _, member, integer, text in series:
            numeric = member in ("RoundNumber", "WinningTeamMode") or member.endswith((".TeamNumber", ".TeamOutcome"))
            members.setdefault(member, integer if numeric else text)
        length = len(members)
        if length < len(series):
            invalid = InputError(f"repeated member on RoundResults index {index}")
            if (tuple(members) not in (CORE, EXTENDED) or members.get("RoundNumber") != index
                    or None in members.values() or len(series) % length):
                raise invalid
            prior = series[0][1]
            for offset in range(0, len(series), length):
                row, key = series[offset][:2]
                if (prior[:2] != key[:2] or prior[4:] != key[4:] or prior[3] > key[3]
                        or (prior[2] or 0) > (key[2] or 0)):
                    raise invalid
                if any(series[offset + n] != (row + n, key, *series[n][2:]) for n in range(length)):
                    raise invalid
                prior = key
            counts["RoundResults identical projected resends"] += len(series) // length - 1
        number = members.get("RoundNumber", ("index", index))
        if number in by_number:
            raise InputError("RoundResults repeats a RoundNumber")
        by_number[number] = index, members
    return by_number


def _winner(row, result, counts):
    if not result:
        counts["starts without a known result"] += 1
        return
    row["result_index"], members = result
    for key, column in RESULT.items():
        row[column] = members.get(key)
    outcome = row["result"]
    if outcome in PLAYED or outcome == "surrendered":
        award = outcome == "surrendered"
        row.update(score_award=award, has_played_result=not award)
        counts["RoundResults awarded, not played" if award else "RoundResults joined to a played round"] += 1
        counts["RoundResults awards at a started index"] += award
    else:
        counts["starts without a known result"] += 1
    side, team = row["winning_role"], row["winning_team"]
    row["attacker_team"] = {"attacker": team, "defender": OPPOSITE.get(team)}.get(side)
    teams = defaultdict(dict)
    for key, value in members.items():
        if key.startswith("TeamResults["):
            n, prop = indexed_member(key, "TeamResults")
            teams[n][prop] = value
    counts["TeamResults entries"] += len(teams)
    seen = set()
    for entry in teams.values():
        name, role = entry.get("TeamName"), entry.get("TeamRole")
        if (name not in OPPOSITE or name in seen or role not in {"attacker", "defender"}
                or side not in {"attacker", "defender"} or (team == name) != (side == role)):
            raise InputError("TeamResults disagrees with winner")
        seen.add(name)
    if teams and team not in seen:
        raise InputError("missing TeamResults winner")


def _plant(row, evidence, counts):
    omitted, ambiguous = bool(evidence.pop("truncated", None)), False
    for name in ("plant_site", "rpc_site"):
        choices = evidence.get(name, ())
        omitted |= any(value is None for _, value in choices)
        evidence[name] = [(t, v) for t, v in choices if v is not None]
        ambiguous |= len(evidence[name]) > 1
    singles = {}
    for name, choices in evidence.items():
        if len(choices) > 1:
            counts[f"{name} repeated in a round (left null)"] += 1
        elif choices:
            when, value = choices[0]
            singles[name] = value
            if name in SPIKE.values() or name == "round_number":
                row[name] = value
            if name == "round_number" and row["start_ms"] is not None:
                key = "max |roundStarted - start_ms| ms"
                counts[key] = max(counts[key], abs(when - row["start_ms"]))
    planter, paired = singles.get("planter", (None, False))
    planted = row["plant_ms"] is not None or bool(planter) or bool({"rpc_location", "effects_location"} & singles.keys())
    site, match = bomb.plant_site_evidence(
        singles.get("plant_site"), singles.get("rpc_site"), singles.get("site_effects"), planted=planted,
        complete=paired and bool(planter) and singles.get("rpc_location") is not None,
        unreadable=omitted, ambiguous=ambiguous)
    row.update(match, plant_site=site, planter_guid=planter or None)
    if match["site_source"] == "conflict":
        raise InputError("plant site sources disagree")
    if match["site_source"] == "omitted":
        counts["plant_site from default A"] += 1
    elif site is not None:
        counts["plant_site from " + (bomb.SITE if "plant_site" in singles else SITE_ARG)] += 1
    elif planted:
        counts["plants without a plant_site"] += 1
    counts["BombDestination name disagrees with plant_site"] += match["site_agrees_with_destination"] is False
    locations = {singles.get("rpc_location"), singles.get("effects_location")} - {None}
    if len(locations) > 1:
        raise InputError("plant location sources disagree")
    if locations:
        row.update(zip(("plant_x", "plant_y", "plant_z"), locations.pop(), strict=True))
    return singles.get("ceremony")


def build(source: Export) -> Table:
    counts = Counter(dict.fromkeys(COUNT_KEYS, 0))
    sites = bomb.bomb_destinations(source, counts, "BombDestination GUIDs named two sites", optional=True)
    select = match_labels("class_path", suffixes=("Ceremony_C",))
    ceremonies, conflicts = source.names(actors=True, select=select, optional=True)
    counts["ceremony GUIDs named two classes"] = len(conflicts)
    rounds, placed, activity = [], [], defaultdict(list)
    results, named = defaultdict(list), defaultdict(list)
    taps, starts, stops = [], Counter(), Counter()
    previous_call, location = None, None
    required = ("time_ms", "field_name", "value_i64", "value_str")
    columns = (*required, "packet_id", "actor_net_guid", "object_net_guid", "channel_index", "group_path")
    for i, f in source.fields(SELECTED, prefixes=["RoundResults["], columns=columns, required=required):
        name, t, value = f["field_name"], f["time_ms"], f["value_i64"]
        require_u32_keys(i, f, "fields", "time_ms", *(k for k in columns[4:8] if f.get(k) is not None))
        if value is not None and (not is_i64(value) or (name in (PLANTER, bomb.DEFUSER, CEREMONY) and not is_u32(value))):
            raise InputError("invalid round integer or reference")
        if name in (SITE_ARG, bomb.SITE) and value not in (None, 0, 1, 2):
            raise InputError("unknown plant site")
        if (name in (bomb.SITE, bomb.DEFUSER, bomb.STATE, bomb.SECTION)
                and (f.get("object_net_guid") is not None or f.get("group_path", bomb.BOMB) != bomb.BOMB)):
            counts["TimedBomb rows outside the actor scope"] += 1
        elif name == PHASE:
            phase = PHASES.get(value)
            counts[f"phase {value}" if phase else "phase other"] += 1
            if phase:
                if value == 2 or not rounds:
                    rounds.append(dict.fromkeys(COLUMNS))
                if rounds[-1][phase] is None:
                    rounds[-1][phase] = t
                else:
                    counts["phase repeated in a round (first kept)"] += 1
        elif name in NAMED_CALLS:
            named[name].append(t)
        elif name.startswith("RoundResults["):
            n, member = indexed_member(name, "RoundResults")
            if member.startswith("TeamResults["):
                indexed_member(member, "TeamResults")
            results[n].append((i, bomb.call_key(f), member, value, f["value_str"]))
        elif name in (bomb.SITE, SITE_ARG):
            placed.append((t, "plant_site" if name == bomb.SITE else "rpc_site", value))
        elif name == bomb.SITE_EFFECT:
            letter = sites.get(f.get("actor_net_guid"), (None, None))[0]
            if letter:
                placed.append((t, "site_effects", letter))
            else:
                counts["BombLocation rows on an unnamed actor"] += 1
            placed.append((t, "effects_location", finite_vector_text(f["value_str"])))
        elif name == LOCATION:
            location = i, bomb.call_key(f)
            placed.append((t, "rpc_location", finite_vector_text(f["value_str"])))
        elif name == PLANTER:
            key = bomb.call_key(f)
            paired = bomb.scoped_call(key) and location == (i - 1, key)
            placed.append((t, "planter", (value, paired)))
        elif name == bomb.PLANT:
            counts["truncated BombPlantedRPC rows"] += 1
            placed.append((t, "truncated", True))
        elif name == CEREMONY and value:
            placed.append((t, "ceremony", value))
        elif name.startswith(bomb.BEGIN):
            key = bomb.call_key(f)
            if previous_call and previous_call[:2] == (i - 1, key) and name not in previous_call[2]:
                members = previous_call[2]
            else:
                members = set()
                activity["plant_attempts"].append((t, True))
            members.add(name)
            previous_call = i, key, members
        elif name in (START, bomb.STOP):
            (starts if name == START else stops)[t, f.get("actor_net_guid"), f.get("object_net_guid")] += 1
        elif name == bomb.STATE:
            activity["defuse_taps"]
            if value == 1:
                taps.append(t)
        elif name in (bomb.SECTION, bomb.DEFUSER):
            activity[name].append((t, value))

    for phase, rpc in NAMED.items():
        seen = [t for t, _ in groupby(named[rpc])]
        counts[rpc] = len(seen)
        counts["named RPC repeated in its frame"] += len(named[rpc]) - len(seen)
        expected = [r[PHASES[phase]] for r in rounds if r[PHASES[phase]] is not None]
        if seen != expected:
            raise InputError(f"phase {phase} disagrees with {rpc}")
    opens = [r["reset_ms"] if r["reset_ms"] is not None else min(r[k] for k in PHASES.values() if r[k] is not None)
             for r in rounds]
    if any(a >= b for a, b in zip(opens, opens[1:])):
        raise InputError("round openings are not strictly increasing")
    starts_at = Counter(t for t, _, _ in starts.elements())
    counts["BombDefuseStartRPC invocations"] = starts_at.total()
    counts["BombDefuseState defusing writes"] = len(taps)
    taps_at = Counter(taps)
    counts["defusing writes without a start RPC"] = (taps_at - starts_at).total()
    counts["defuse start RPCs without a defusing write"] = (starts_at - taps_at).total()
    paired = {t for t, a, c in starts.keys() & stops.keys()
              if a and c and a != c and starts_at[t] == 1 and t not in taps_at}
    if paired:
        from ..parquet.spike_attempts import recovered_starts
        recovered = recovered_starts(source)
        for time in sorted(paired):
            if time in recovered:
                taps.append(time)
                counts["defuse taps recovered from paired RPCs"] += 1
                kind = "defuse restarts" if recovered[time] == "restart" else "same-millisecond defuse taps"
                counts[kind + " recovered from paired RPCs"] += 1
            else:
                counts["uncorroborated defuse RPC pairs"] += 1
    for time in taps:
        activity["defuse_taps"].append((time, True))
    counts["BombPlantStartRPC invocations"] = len(activity.get("plant_attempts", ()))
    counts["CurrentDefuseSection rows"] = len(activity.get(bomb.SECTION, ()))
    for i, ev in source.events({"roundStarted", "characterUltimateUsed", "switchTeams", *SPIKE},
                               ["group", "time1", "word0"]):
        group, time = ev["group"], ev["time1"]
        require_u32_keys(i, ev, "events", "time1")
        if group == "roundStarted":
            if ev["word0"] is not None:
                require_u32_keys(i, ev, "events", "word0")
            placed.append((time, "round_number", ev["word0"]))
        elif group in SPIKE:
            placed.append((time, SPIKE[group], time))
        else:
            counts[group + " events"] += 1
            activity["ultimates_used" if group == "characterUltimateUsed" else "switches"].append((time, True))

    buckets = defaultdict(lambda: defaultdict(list))
    for t, name, value in placed:
        index = bisect_right(opens, t) - 1
        if index < 0 and rounds and name == "round_number" and rounds[0]["reset_ms"] is None and rounds[0]["start_ms"] == t + 1:
            index = 0
        if index < 0:
            if name != "truncated":
                counts[name + " before the first round"] += 1
        else:
            buckets[index][name].append((t, value))
    grouped = defaultdict(lambda: defaultdict(list))
    for name, records in activity.items():
        for t, value in records:
            grouped[bisect_right(opens, t) - 1][name].append((t, value))
    if rounds and rounds[-1]["start_ms"] is None:
        counts["unstarted final round (dropped)"] += 1
        rounds.pop()
    by_number = _results(results, counts)
    counts["RoundResults entries"] = len(by_number)
    for n, item in enumerate(rounds):
        item["round_ordinal"] = n
        ceremony = _plant(item, buckets[n], counts)
        if ceremony is not None:
            item["ceremony"] = ceremonies[ceremony].split(".")[-1] if ceremony in ceremonies else None
            counts["ceremony GUIDs without a class"] += ceremony not in ceremonies
        entries = grouped[n]
        for key in ("plant_attempts", "ultimates_used"):
            if key in activity:
                item[key] = len(entries[key])
        if item["plant_ms"] is not None or item["plant_site"] is not None:
            if "defuse_taps" in activity:
                item["defuse_taps"] = len(entries["defuse_taps"])
            if bomb.SECTION in activity:
                item["defuse_reached_half"] = any(v is not None and v >= 1 for _, v in entries[bomb.SECTION])
        if item["defuse_ms"] is not None:
            pending = sorted(entries[bomb.DEFUSER], key=lambda x: x[0])
            for t, who in reversed(pending):
                if (item["plant_ms"] or 0) <= t <= item["defuse_ms"] + 100 and who is not None:
                    item["defuser_guid"] = who or None
                    break
        if item["side_switch_ms"] is not None:
            counts["switchTeams events on a side-switch round"] += len(entries["switches"])
        _winner(item, by_number.pop(item["round_number"], None) if item["round_number"] is not None else None, counts)
    counts["switchTeams events after the last played round"] = len(grouped[len(rounds)]["switches"])
    for _, entry in by_number.values():
        if entry.get("RoundResult") != "surrendered":
            raise InputError("RoundResults has no played round")
        counts["RoundResults awarded, not played"] += 1
    return Table(LAYOUT, rounds, counts)
