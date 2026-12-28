#!/usr/bin/env python3
"""Emit one rounds.parquet row per observed round start.

Check MulticastSetPhase against the named reset, start, buy-end and switch
RPCs in each frame. Phase 5 has no named RPC. The buy end anchors cast times.
Join RoundResults by round number. A surrender award can share the final
start's index. Keep that start distinct from played results and score awards.

Use the two transmitted site fields for observed_site_index. Only a complete
plant invocation can omit the site and default to A. Keep destination names
separate from the transmitted values.

Leave unobserved phases and bomb counters null. Count defuse state starts
and corroborated restarts or taps. Track unmatched RPCs separately.
"""

from __future__ import annotations

import bisect
from collections import Counter
from pathlib import Path
from typing import NamedTuple

import pyarrow as pa
import pyarrow.compute as pc
import pyarrow.parquet as pq

from atomic_io import parquet_cli
from continuous_values import scalar
from export_scan import bomb_destinations, is_i64, is_u32, named_guids as _named, plant_site_evidence
from spike_calls import BOMB, call_key, scoped_call
from wire_bits import (InputError, check_typed_column, column_rows, event_table, finite_vector_text,
                       indexed_member, iter_selected, require_u32_keys, text_mask)

SET_PHASE = "MulticastSetPhase.NewPhase"
PHASE_COLUMNS = {2: "reset_ms", 3: "start_ms", 4: "buy_end_ms", 5: "post_round_ms",
                 6: "side_switch_ms"}
PHASE_RPCS = {2: "ClientResetRound", 3: "ClientRoundStart", 4: "ClientBuyPhaseEnd",
              6: "Multicast Side Switch Event"}
SPIKE_COLUMNS = {"spikePlanted": "plant_ms", "spikeDefused": "defuse_ms",
                 "spikeExploded": "explode_ms"}
RESULT_COLUMNS = {"WinningTeam": "winning_team", "WinningTeamRole": "winning_role",
                  "RoundResult": "result"}
CORE_RESULT = ("RoundNumber", *RESULT_COLUMNS)
FULL_RESULT = (*CORE_RESULT, "WinningTeamMode",
               *(f"TeamResults[{i}].Team{k}" for i in range(2) for k in ("Name", "Number", "Role", "Outcome")))
AWARDED = "surrendered"
PLAYED = frozenset(("elimination", "defuse", "detonate", "time_expired"))
RESULT_FIELDS = {"result_index": pa.uint32(), "has_played_result": pa.bool_(), "score_award": pa.bool_()}
OTHER_TEAM = {"Red": "Blue", "Blue": "Red"}
PLANTED_AT_SITE = "PlantedAtSite"
SITE_EFFECTS = "MulticastActivateBombSiteEffects.BombLocation"
PLANT_LOCATION = "BombPlantedRPC.PlantLocation"
PLANTER = "BombPlantedRPC.BombPlanter"
PLANTED_RPC = "BombPlantedRPC"  # bare: the exporter's fallback for a call it cut short
RPC_PLANT_SITE = "BombPlantedRPC.PlantSite"
PLANT_START = "BombPlantStartRPC"  # also its `.Planter` / `.PlantSite` parameter rows
DEFUSE_STATE, DEFUSER, DEFUSE_SECTION = "BombDefuseState", "CurrentDefuser", "CurrentDefuseSection"
DEFUSE_START, DEFUSE_STOP = "BombDefuseStartRPC.Defuser", "BombDefuseStopRPC"
CEREMONY = "ChosenCeremonyForRound"
#: `BombDefuseState` value of a defuse in progress; 0 is idle, 2 is defused.
DEFUSING = 1
#: A `CurrentDefuseSection` of 1 is the half-way checkpoint, 2 the finished defuse.
HALF_SECTION = 1
#: The defuser is written when the defuse starts, 8 ms before the defuse event at the latest.
DEFUSE_SLACK_MS = 100
_NAMES = pa.array([SET_PHASE, PLANTED_AT_SITE, SITE_EFFECTS, PLANT_LOCATION, PLANTER,
                   PLANTED_RPC, RPC_PLANT_SITE, DEFUSE_STATE, DEFUSER, DEFUSE_SECTION, CEREMONY,
                   PLANT_START, PLANT_START + ".Planter", PLANT_START + ".PlantSite",
                   DEFUSE_START, DEFUSE_STOP,
                   *PHASE_RPCS.values()])
_FIELD_COLUMNS = ("time_ms", "packet_id", "actor_net_guid", "object_net_guid", "channel_index", "group_path",
                  "field_name", "value_i64", "value_str")

SITE_FIELDS = {"observed_site_index": pa.int32(), "site_source": pa.string(),
               "destination_site": pa.string(), "site_agrees_with_destination": pa.bool_()}
SCHEMA = pa.schema([
    ("round_ordinal", pa.int32()), ("round_number", pa.int32()),
    *((column, pa.int64()) for column in PHASE_COLUMNS.values()),
    *((column, pa.string()) for column in (*RESULT_COLUMNS.values(), "attacker_team")),
    ("plant_ms", pa.int64()), ("plant_site", pa.int32()),
    ("defuse_ms", pa.int64()), ("explode_ms", pa.int64()),
    *((axis, pa.float64()) for axis in ("plant_x", "plant_y", "plant_z")),
    ("planter_guid", pa.int64()), ("defuser_guid", pa.int64()), ("defuse_reached_half", pa.bool_()),
    ("plant_attempts", pa.int32()), ("defuse_taps", pa.int32()), ("ceremony", pa.string()),
    ("ultimates_used", pa.int32()), *SITE_FIELDS.items(), *RESULT_FIELDS.items(),
])

#: Values filed into a round by time: roundStarted word0, spike events, the site
#: (as PlantedAtSite names it) and the plant's other single-valued sources.
PLACED = ("round_number", "plant_site", *SPIKE_COLUMNS.values(), "site_effects", "rpc_site",
          "effects_location", "rpc_location", "planter", "ceremony")
#: Columns whose count is null when the replay never replicates the field.
SITE_SOURCES = ("PlantedAtSite", "BombPlantedRPC.PlantSite", "default A")
COUNT_KEYS = (*(f"phase {p}" for p in PHASE_COLUMNS), "phase other",
              "phase repeated in a round (first kept)", *PHASE_RPCS.values(),
              "named RPC repeated in its frame", "unstarted final round (dropped)",
              "RoundResults entries", "RoundResults identical projected resends", "RoundResults joined to a played round",
              "RoundResults awarded, not played", "RoundResults awards at a started index",
              "starts without a known result",
              *(f"{what} before the first round" for what in PLACED),
              *(f"{what} repeated in a round (left null)" for what in PLACED),
              "max |roundStarted - start_ms| ms",
              *(f"plant_site from {source}" for source in SITE_SOURCES),
              "plants without a plant_site", "plant site sources disagree",
              "BombDestination name disagrees with plant_site",
              "plant location sources disagree", "BombLocation rows on an unnamed actor",
              "BombDestination GUIDs named two sites", "truncated BombPlantedRPC rows",
              "TimedBomb rows outside the actor scope",
              "BombPlantStartRPC invocations", "BombDefuseStartRPC invocations",
              "defuse start RPCs without a defusing write", "defusing writes without a start RPC",
              "defuse taps recovered from paired RPCs", "defuse restarts recovered from paired RPCs",
              "same-millisecond defuse taps recovered from paired RPCs", "uncorroborated defuse RPC pairs",
              "BombDefuseState defusing writes", "CurrentDefuseSection rows",
              "ceremony GUIDs without a class", "ceremony GUIDs named two classes",
              "characterUltimateUsed events", "switchTeams events",
              "switchTeams events on a side-switch round",
              "switchTeams events after the last played round", "TeamResults entries",
              "TeamResults disagreeing with the winner")


def _mask(batch):
    def selected(names):
        return pc.or_(pc.is_in(names, value_set=_NAMES), pc.starts_with(names, "RoundResults["))

    return text_mask(batch, "field_name", selected)


def _site_actors(export: Path, counts: Counter) -> dict:
    sites = bomb_destinations(export, counts, "BombDestination GUIDs named two sites", optional=True)
    return {guid: letter for guid, (letter, _) in sites.items() if letter}


def _ceremony_classes(export: Path, counts: Counter) -> dict:
    """{actor GUID: class name} of the ceremony actors in actors.parquet."""
    paths = _named(export, "actors", "class_path",
                   lambda batch: text_mask(batch, "class_path", pc.ends_with, "Ceremony_C"),
                   counts, "ceremony GUIDs named two classes")
    return {g: path.rsplit(".", 1)[-1] for g, path in paths.items() if path}


class _Fields:
    """What fields.parquet says: the rounds its phases open, and the values to file into them."""

    def __init__(self):
        self.rounds, self.results, self.result_rows = [], {}, {}
        self.observed = []  # (what, time, value) of every value filed into a round by time
        self.attempts, self.plant_call, self.fields_seen = [], None, set()
        self.taps, self.sections, self.defusers, self.truncated = [], [], [], []
        self.location = None
        self.rpc_times = {rpc: [] for rpc in PHASE_RPCS.values()}
        self.starts, self.stops = Counter(), Counter()


def _checked(ordinal: int, row: dict) -> tuple:
    """`(name, time_ms, value_i64)` of a selected row whose ids and value are in range."""
    require_u32_keys(ordinal, row, "fields", "time_ms")
    for key in ("packet_id", "actor_net_guid", "object_net_guid", "channel_index"):
        if row.get(key) is not None:
            require_u32_keys(ordinal, row, "fields", key)
    name, value = row["field_name"], row["value_i64"]
    if value is not None and not is_i64(value):
        raise InputError(f"fields row {ordinal} has invalid value_i64")
    if name in (PLANTER, DEFUSER, CEREMONY) and value is not None and not is_u32(value):
        raise InputError(f"fields row {ordinal} has invalid {name} NetGUID")
    if name in (PLANTED_AT_SITE, RPC_PLANT_SITE) and value not in (None, 0, 1, 2):
        raise InputError(f"fields row {ordinal} has unknown plant site")
    return name, row["time_ms"], value


def _add_phase(rounds: list, t: int, value, counts: Counter) -> None:
    column = PHASE_COLUMNS.get(value)
    counts[f"phase {value}" if column else "phase other"] += 1
    if column is None:
        return
    if value == 2 or not rounds:
        rounds.append(dict.fromkeys(SCHEMA.names))
    if rounds[-1][column] is None:
        rounds[-1][column] = t
    else:  # a second phase 3 inside one round on 11.08 and 12.03
        counts["phase repeated in a round (first kept)"] += 1


def _add_plant_source(seen: _Fields, ordinal: int, row: dict, value, site_of: dict, counts: Counter) -> bool:
    """File a plant or ceremony value by time; False when the row is neither."""
    name, t = row["field_name"], row["time_ms"]
    if name == PLANTED_AT_SITE:
        seen.observed.append(("plant_site", t, value))
    elif name == SITE_EFFECTS:
        site = site_of.get(row.get("actor_net_guid"))
        if site is None:
            counts["BombLocation rows on an unnamed actor"] += 1
        else:
            seen.observed.append(("site_effects", t, site))
        seen.observed.append(("effects_location", t, finite_vector_text(row["value_str"])))
    elif name == RPC_PLANT_SITE:
        seen.observed.append(("rpc_site", t, value))
    elif name == PLANTED_RPC:
        counts["truncated BombPlantedRPC rows"] += 1
        seen.truncated.append(t)
    elif name == PLANT_LOCATION:
        seen.location = ordinal, call_key(row)
        seen.observed.append(("rpc_location", t, finite_vector_text(row["value_str"])))
    elif name == PLANTER:
        key = call_key(row)
        adjacent = scoped_call(key) and seen.location == (ordinal - 1, key)
        seen.observed.append(("planter", t, (value, adjacent)))
    elif name == CEREMONY:
        if value:  # 0 clears it when the next round resets
            seen.observed.append(("ceremony", t, value))
    else:
        return False
    return True


def _add_activity(seen: _Fields, ordinal: int, row: dict, value, counts: Counter) -> None:
    """File a defuse, plant start, phase RPC or RoundResults row."""
    name, t = row["field_name"], row["time_ms"]
    if name == DEFUSE_STATE:
        seen.fields_seen.add(DEFUSE_STATE)
        if value == DEFUSING:
            counts["BombDefuseState defusing writes"] += 1
            seen.taps.append(t)
    elif name in (DEFUSE_START, DEFUSE_STOP):
        calls = seen.starts if name == DEFUSE_START else seen.stops
        calls[t, row.get("actor_net_guid"), row.get("object_net_guid")] += 1
    elif name == DEFUSER:
        seen.defusers.append((t, value))
    elif name == DEFUSE_SECTION:
        seen.fields_seen.add(DEFUSE_SECTION)
        counts["CurrentDefuseSection rows"] += 1
        seen.sections.append((t, value))
    elif name.startswith(PLANT_START):
        key = call_key(row)
        previous = seen.plant_call
        if not previous or previous[:2] != (ordinal - 1, key) or name in previous[2]:
            members = set()
            seen.attempts.append(t)
        else:
            members = previous[2]
        members.add(name)
        seen.plant_call = ordinal, key, members
    elif name in seen.rpc_times:
        seen.rpc_times[name].append(t)
    else:
        index, member = indexed_member(name, "RoundResults")
        if member.startswith("TeamResults["):
            indexed_member(member, "TeamResults")
        numeric = member in ("RoundNumber", "WinningTeamMode") or member.endswith((".TeamNumber", ".TeamOutcome"))
        seen.results.setdefault(index, {}).setdefault(member, value if numeric else row["value_str"])
        seen.result_rows.setdefault(index, []).append((ordinal, call_key(row), member, value, row["value_str"]))


def _check_resends(seen, counts):
    """Only a complete contiguous projection can repeat. Raw list identity belongs to match_results."""
    for index, writes in seen.result_rows.items():
        entry = seen.results[index]
        width = len(entry)
        if len(writes) == width:
            continue
        error = f"repeated member on RoundResults index {index}"
        if (tuple(entry) not in (CORE_RESULT, FULL_RESULT) or None in entry.values()
                or entry["RoundNumber"] != index or len(writes) % width):
            raise InputError(error)
        first = previous = writes[0][1]
        for start in range(0, len(writes), width):
            ordinal, key, *_ = writes[start]
            if (key[:2] != first[:2] or key[4:] != first[4:] or key[3] < previous[3]
                    or (key[2] or 0) < (previous[2] or 0)):
                raise InputError(error)
            for k in range(width):
                if writes[start + k] != (ordinal + k, key, *writes[k][2:]):
                    raise InputError(error)
            previous = key
        counts["RoundResults identical projected resends"] += len(writes) // width - 1


def _read_fields(export: Path, site_of: dict, counts: Counter) -> _Fields:
    fields = export / "fields.parquet"
    seen = _Fields()
    required = ("time_ms", "field_name", "value_i64", "value_str")
    for ordinal, row in iter_selected(fields, _FIELD_COLUMNS, _mask, require_columns=required,
                                      text_columns=("field_name", "value_str")):
        name, t, value = _checked(ordinal, row)
        if (name in (PLANTED_AT_SITE, DEFUSE_STATE, DEFUSER, DEFUSE_SECTION)
                and (row.get("object_net_guid") is not None or row.get("group_path", BOMB) != BOMB)):
            counts["TimedBomb rows outside the actor scope"] += 1
        elif name == SET_PHASE:
            _add_phase(seen.rounds, t, value, counts)
        elif not _add_plant_source(seen, ordinal, row, value, site_of, counts):
            _add_activity(seen, ordinal, row, value, counts)
    _check_resends(seen, counts)
    counts["BombPlantStartRPC invocations"] = len(seen.attempts)
    starts = Counter(t for t, _, _ in seen.starts.elements())
    writes = Counter(seen.taps)
    counts["BombDefuseStartRPC invocations"] = sum(starts.values())
    counts["defuse start RPCs without a defusing write"] = sum((starts - writes).values())
    counts["defusing writes without a start RPC"] = sum((writes - starts).values())
    pairs = {t for t, actor, component in seen.starts.keys() & seen.stops.keys()
             if actor and component and actor != component and starts[t] == 1 and not writes[t]}
    if pairs:
        from extract_spike_interactions import recovered_starts
        with pq.ParquetFile(fields, pre_buffer=False) as reader:
            available = set(reader.schema_arrow.names)
        recovered = recovered_starts(export, available)
        for t in sorted(pairs):
            if t not in recovered:
                counts["uncorroborated defuse RPC pairs"] += 1
                continue
            seen.taps.append(t)
            seen.fields_seen.add(DEFUSE_STATE)
            counts["defuse taps recovered from paired RPCs"] += 1
            kind = "defuse restarts" if recovered[t] == "restart" else "same-millisecond defuse taps"
            counts[f"{kind} recovered from paired RPCs"] += 1
    return seen


def _check_phase_rpcs(rounds: list, rpc_times: dict, counts: Counter, problems: list) -> None:
    for phase, rpc in PHASE_RPCS.items():
        # An overtime side switch sends ClientResetRound twice in one frame.
        sent = [t for i, t in enumerate(rpc_times[rpc]) if i == 0 or rpc_times[rpc][i - 1] != t]
        counts[rpc] = len(sent)
        counts["named RPC repeated in its frame"] += len(rpc_times[rpc]) - len(sent)
        kept = [r[PHASE_COLUMNS[phase]] for r in rounds if r[PHASE_COLUMNS[phase]] is not None]
        if kept != sent:
            problems.append(f"phase {phase} at {kept[:3]}... ({len(kept)}) disagrees with "
                            f"{rpc} at {sent[:3]}... ({len(sent)})")


def _read_events(export: Path, counts: Counter) -> tuple:
    """`(roundStarted items, spike items, ultimate times, side switch times)` of events.parquet."""
    events = event_table(export / "events.parquet", ["group", "time1", "word0"])
    ultimates, switches, round_started, spike_events = [], [], [], []
    for ordinal, (group, t, word) in enumerate(column_rows(events)):
        if group == "roundStarted":
            if word is not None and not is_u32(word):
                raise InputError(f"events row {ordinal} has invalid word0")
            round_started.append(("round_number", t, word))
        elif group in SPIKE_COLUMNS:
            spike_events.append((SPIKE_COLUMNS[group], t, t))
        elif group == "characterUltimateUsed":
            ultimates.append(t)
        elif group == "switchTeams":
            switches.append(t)
        else:
            continue
        if not is_u32(t):
            raise InputError(f"events row {ordinal} has invalid time1")
    counts["characterUltimateUsed events"], counts["switchTeams events"] = len(ultimates), len(switches)
    return round_started, spike_events, ultimates, switches


def _place(rounds: list, opens: list, items: tuple, counts: Counter) -> dict:
    """{(round index, what): [(time, value)]} of the items, by their times."""
    placed: dict[tuple[int, str], list] = {}
    for what, t, value in items:
        index = bisect.bisect_right(opens, t) - 1
        # A recording can begin at phase 3 with no preceding reset.
        # The corresponding event clock can precede the field by 1 ms.
        if (index < 0 and what == "round_number" and rounds
                and rounds[0]["reset_ms"] is None and rounds[0]["start_ms"] == t + 1):
            index = 0
        if index < 0:
            counts[f"{what} before the first round"] += 1
        else:
            placed.setdefault((index, what), []).append((t, value))
    return placed


def _settle(rounds: list, placed: dict, counts: Counter) -> None:
    """Give each round its one value of each kind; several are left null."""
    for (index, what), values in placed.items():
        if what in ("plant_site", "rpc_site"):
            if any(value is None for _, value in values):
                rounds[index]["_site_unusable"] = True
            values = [(t, value) for t, value in values if value is not None]
            if not values:
                continue
        if len(values) > 1:  # never pick one
            counts[f"{what} repeated in a round (left null)"] += 1
            if what in ("plant_site", "rpc_site"):
                rounds[index]["_site_ambiguous"] = True
            continue
        t, value = values[0]
        if what in ("plant_site", "round_number") or what in SPIKE_COLUMNS.values():
            rounds[index][what] = value
        else:
            rounds[index].setdefault("_" + what, value)
        start = rounds[index]["start_ms"]
        if what == "round_number" and start is not None:
            key = "max |roundStarted - start_ms| ms"
            counts[key] = max(counts[key], abs(t - start))


class _Activity(NamedTuple):
    """Per-round lists; None when the replay never replicates the field."""

    plant_attempts: list | None
    defuse_taps: list | None
    reached_half: list | None
    ultimates: list | None
    defusers: dict  # round index -> [(time, defuser)] in time order


def _per_round(opens: list, times, size: int) -> list:
    """How many of `times` fall in each of the first `size` rounds."""
    found = [0] * size
    for t in times:
        index = bisect.bisect_right(opens, t) - 1
        if 0 <= index < size:
            found[index] += 1
    return found


def _activity(opens: list, seen: _Fields, ultimates: list) -> _Activity:
    size = len(opens)
    reached_at = (t for t, section in seen.sections if section is not None and section >= HALF_SECTION)
    reached = [count > 0 for count in _per_round(opens, reached_at, size)]
    defusers = {}
    for t, who in sorted(seen.defusers, key=lambda x: x[0]):
        index = bisect.bisect_right(opens, t) - 1
        if index >= 0:
            defusers.setdefault(index, []).append((t, who))
    return _Activity(
        _per_round(opens, seen.attempts, size) if seen.attempts else None,
        _per_round(opens, seen.taps, size) if DEFUSE_STATE in seen.fields_seen else None,
        reached if DEFUSE_SECTION in seen.fields_seen else None,
        _per_round(opens, ultimates, size) if ultimates else None,
        defusers)


def _set_activity(r: dict, ordinal: int, activity: _Activity) -> None:
    """The bomb and ultimate columns of one round, after its plant is resolved."""
    planted = r["plant_ms"] is not None or r["plant_site"] is not None
    if activity.plant_attempts is not None:
        r["plant_attempts"] = activity.plant_attempts[ordinal]
    if planted and activity.defuse_taps is not None:
        r["defuse_taps"] = activity.defuse_taps[ordinal]
    if planted and activity.reached_half is not None:
        r["defuse_reached_half"] = activity.reached_half[ordinal]
    if activity.ultimates is not None:
        r["ultimates_used"] = activity.ultimates[ordinal]
    if r["defuse_ms"] is not None:
        low = r["plant_ms"] or 0
        high = r["defuse_ms"] + DEFUSE_SLACK_MS
        # A zero is an explicit clear. An untyped legacy row supplies no value.
        for t, who in reversed(activity.defusers.get(ordinal, ())):
            if low <= t <= high and who is not None:
                r["defuser_guid"] = who or None
                break


def _join_result(r: dict, by_number: dict, counts: Counter, problems: list) -> None:
    entry = by_number.pop(r["round_number"], None) if r["round_number"] is not None else None
    if entry is None:
        counts["starts without a known result"] += 1
        return
    r["result_index"] = entry["_index"]
    for member, column in RESULT_COLUMNS.items():
        r[column] = entry.get(member)
    if r["result"] == AWARDED:
        r.update(score_award=True, has_played_result=False)
        counts["RoundResults awards at a started index"] += 1
        counts["RoundResults awarded, not played"] += 1
    elif r["result"] in PLAYED:
        r.update(score_award=False, has_played_result=True)
        counts["RoundResults joined to a played round"] += 1
    else:
        counts["starts without a known result"] += 1
    team, role = entry.get("WinningTeam"), entry.get("WinningTeamRole")
    r["attacker_team"] = {"attacker": team, "defender": OTHER_TEAM.get(team)}.get(role)
    _check_team_results(entry, team, role, counts, problems)


def _results_by_number(results: dict, counts: Counter, problems: list) -> dict:
    counts["RoundResults entries"] = len(results)
    by_number = {entry.get("RoundNumber", ("index", i)): dict(entry, _index=i) for i, entry in results.items()}
    if len(by_number) != len(results):
        problems.append("RoundResults repeats a RoundNumber")
    return by_number


def _finish_rounds(rounds: list, activity: _Activity, ceremonies: dict, results: dict,
                   counts: Counter, problems: list) -> None:
    by_number = _results_by_number(results, counts, problems)
    for ordinal, r in enumerate(rounds):
        r["round_ordinal"] = ordinal
        _finish_plant(r, counts, problems)
        _set_activity(r, ordinal, activity)
        guid = r.pop("_ceremony", None)
        if guid is not None:
            r["ceremony"] = ceremonies.get(guid)
            counts["ceremony GUIDs without a class"] += r["ceremony"] is None
        _join_result(r, by_number, counts, problems)
    for number, entry in by_number.items():
        if entry.get("RoundResult") == AWARDED:
            counts["RoundResults awarded, not played"] += 1
        else:
            problems.append(f"RoundResults round {number} ({entry.get('RoundResult')}) "
                            "has no played round")


def _count_switches(rounds: list, opens: list, switches: list, counts: Counter) -> None:
    """Only roundStarted declares a round number in word0, so a switch is placed by time."""
    switch_rounds = _per_round(opens, switches, len(rounds))
    counts["switchTeams events on a side-switch round"] = sum(
        found for r, found in zip(rounds, switch_rounds) if r["side_switch_ms"] is not None)
    counts["switchTeams events after the last played round"] = sum(
        bisect.bisect_right(opens, t) > len(rounds) for t in switches)


def build(export: Path) -> tuple[list[dict], Counter, list[str]]:
    """`(rows, counts, problems)`; any problem means the rows are not trusted."""
    counts, problems = Counter(dict.fromkeys(COUNT_KEYS, 0)), []
    seen = _read_fields(export, _site_actors(export, counts), counts)
    rounds = seen.rounds
    _check_phase_rpcs(rounds, seen.rpc_times, counts, problems)
    opens = [r["reset_ms"] if r["reset_ms"] is not None
             else min(r[c] for c in PHASE_COLUMNS.values() if r[c] is not None)
             for r in rounds]
    if any(later <= earlier for earlier, later in zip(opens, opens[1:])):
        problems.append(f"round openings are not strictly increasing: {opens}")
        return [], counts, problems  # bisect requires sorted opening times
    round_started, spike_events, ultimates, switches = _read_events(export, counts)
    for items in (round_started, spike_events, seen.observed):
        _settle(rounds, _place(rounds, opens, items, counts), counts)
    for t in seen.truncated:
        if (index := bisect.bisect_right(opens, t) - 1) >= 0:
            rounds[index]["_site_unusable"] = True
    activity = _activity(opens, seen, ultimates)
    if rounds and rounds[-1]["start_ms"] is None:  # the last side switch resets into no round
        rounds.pop()
        counts["unstarted final round (dropped)"] += 1
    _count_switches(rounds, opens, switches, counts)
    _finish_rounds(rounds, activity, _ceremony_classes(export, counts), seen.results, counts, problems)
    return rounds, counts, problems


def _finish_plant(r: dict, counts: Counter, problems: list) -> None:
    """Resolve site and location, then discard the per-round join keys."""
    destination = r.pop("_site_effects", None)
    prop, rpc = r["plant_site"], r.pop("_rpc_site", None)
    planter, adjacent = r.pop("_planter", (None, False))
    planted = r["plant_ms"] is not None or "_effects_location" in r or "_rpc_location" in r or bool(planter)
    r["plant_site"], evidence = plant_site_evidence(
        prop, rpc, destination, planted=planted, unreadable=r.pop("_site_unusable", False),
        complete=adjacent and bool(planter) and r.get("_rpc_location") is not None,
        ambiguous=r.pop("_site_ambiguous", False))
    r.update(evidence)
    source = r["site_source"]
    if source == "conflict":
        counts["plant site sources disagree"] += 1
        seen = {PLANTED_AT_SITE: prop, RPC_PLANT_SITE: rpc}
        problems.append(f"plant site sources disagree in round {r['round_number']}: {seen}")
    elif source == "omitted":
        counts["plant_site from default A"] += 1
    elif r["observed_site_index"] is not None:
        counts[f"plant_site from {PLANTED_AT_SITE if prop is not None else RPC_PLANT_SITE}"] += 1
    elif planted:
        counts["plants without a plant_site"] += 1
    counts["BombDestination name disagrees with plant_site"] += r["site_agrees_with_destination"] is False
    where = {r.pop("_effects_location", None), r.pop("_rpc_location", None)} - {None}
    if len(where) > 1:
        counts["plant location sources disagree"] += 1
        problems.append(f"plant location sources disagree in round {r['round_number']}: {where}")
    elif where:
        r["plant_x"], r["plant_y"], r["plant_z"] = next(iter(where))
    r["planter_guid"] = planter or None


def _check_team_results(entry: dict, team, role, counts: Counter, problems: list) -> None:
    """`TeamResults[].TeamName/TeamRole` repeats the winner: the entry named
    `team` must carry `role`, and no other entry may."""
    teams = {}
    for member, value in entry.items():
        if member.startswith("TeamResults["):
            index, field = indexed_member(member, "TeamResults")
            teams.setdefault(index, {})[field] = value
    counts["TeamResults entries"] += len(teams)
    seen = set()
    missing = not any(r.get("TeamName") == team for r in teams.values())
    for result in teams.values():
        name, side = result.get("TeamName"), result.get("TeamRole")
        if (missing or name in seen or name not in OTHER_TEAM or side not in ("attacker", "defender")
                or role not in ("attacker", "defender") or (name == team) != (side == role)):
            counts["TeamResults disagreeing with the winner"] += 1
            problems.append(f"TeamResults {result} disagrees with winner {team} ({role})")
        seen.add(name)


class SpikeWrite(NamedTuple):
    row: int
    time_ms: int
    packet_id: int
    bomb: int
    opening: int
    name: str
    value: int | float | bool


class DefuseCall(NamedTuple):
    first_row: int
    last_row: int
    time_ms: int
    packet_id: int
    name: str
    character: int | None
    progress: float | None


class DefuseWindow(NamedTuple):
    bomb: int
    opening: int
    start: SpikeWrite | None
    end: SpikeWrite | None
    outcome: str
    character: int | None
    conflict: bool
    completion_flag: SpikeWrite | None
    completion_call: DefuseCall | None


class SpikeClock(NamedTuple):
    row: int
    time_ms: int
    packet_id: int
    bomb: int
    opening: int
    remaining_s: float


class SpikeBeep(NamedTuple):
    row: int
    time_ms: int
    packet_id: int
    bomb: int
    opening: int
    state_code: int | None
    previous_gap_ms: int | None
    prior_clock: SpikeClock | None
    next_clock: SpikeClock | None

    def nearest(self) -> SpikeClock | None:
        """Return the prior sample in a tie. Never extrapolate the clock."""
        return min((c for c in (self.prior_clock, self.next_clock) if c),
                   key=lambda c: abs(c.time_ms - self.time_ms), default=None)

    def band_agrees(self) -> bool | None:
        """Compare the prior clock with an omitted or known nonzero tick code."""
        if self.prior_clock is None or self.state_code not in (None, 1, 2, 3, 4):
            return None
        band = sum(self.prior_clock.remaining_s <= cut for cut in (20, 10, 5, 0.9))
        return band == (self.state_code or 0)


class SpikeEvidence(NamedTuple):
    writes: tuple[SpikeWrite, ...]
    calls: tuple[DefuseCall, ...]
    windows: tuple[DefuseWindow, ...]
    beeps: tuple[dict, ...]
    refused: tuple[int, ...]
    clocks: tuple[SpikeClock, ...] = ()
    ticks: tuple[SpikeBeep, ...] = ()

    def for_bomb(self, bomb, opening=None):
        """Return only writes on the requested bomb and optional actor opening."""
        return (w for w in self.writes if w.bomb == bomb and (opening is None or w.opening == opening))

    def windows_for(self, bomb, opening):
        return (w for w in self.windows if w.bomb == bomb and w.opening == opening)

    def beeps_for(self, bomb, opening):
        return (b for b in self.ticks if b.bomb == bomb and b.opening == opening)

    def clocks_for(self, bomb, opening):
        return (c for c in self.clocks if c.bomb == bomb and c.opening == opening)

    def defusing_at(self, bomb, opening, row) -> DefuseWindow | None:
        """Require two state edges and exclude the closing write."""
        return next((w for w in self.windows_for(bomb, opening)
                     if w.start and w.end and w.start.row <= row < w.end.row), None)

    def completions(self):
        """A completion requires a state of two. A beep cannot supply one."""
        return (w for w in self.windows if w.outcome == "completed")

    def confirmed_completions(self):
        """Require a true flag and an unambiguous call naming this character."""
        return (w for w in self.completions() if not w.conflict and w.character
                and w.completion_flag and w.completion_flag.value is True
                and w.completion_call and w.completion_call.character == w.character)


def _defuse_windows(writes, calls):
    import spike_calls as spike

    pending, prior, windows, flags, completions = {}, {}, [], {}, {}
    completed, states = {}, Counter()
    for call in calls:
        if call.name == spike.DONE:
            completions.setdefault((call.time_ms, call.character), []).append(call)

    def close(key, entry, end, outcome):
        start, who, conflict = entry
        windows.append(DefuseWindow(*key, start, end, outcome, who, conflict, None, None))

    for row in writes:
        key = row.bomb, row.opening
        clock = row.packet_id, row.time_ms
        if row.name == spike.FLAG:
            flags.setdefault((*key, *clock), []).append(row)
        elif row.name == spike.DEFUSER:
            prior.pop(key, None)
            if not row.value:
                continue
            if key in pending:
                start, who, conflict = pending[key]
                pending[key] = start, who or row.value, conflict or who not in (None, row.value)
            elif key in completed and completed[key][0] == clock:
                index = completed[key][1]
                w = windows[index]
                windows[index] = w._replace(character=w.character or row.value,
                                            conflict=w.conflict or w.character not in (None, row.value))
            else:
                prior[key] = row
        elif row.name == spike.STATE:
            completed.pop(key, None)
            last = prior.pop(key, None)
            who = last.value if last and (last.packet_id, last.time_ms) == clock else None
            previous = pending.pop(key, None)
            if row.value == 1:
                if previous:
                    close(key, previous, row, "superseded")
                pending[key] = row, who, False
            elif row.value == 2:
                completed[key] = clock, len(windows)
                states[(*key, *clock)] += 1
                close(key, previous or (None, who, False), row, "completed")
            elif previous:
                close(key, previous, row, "cancelled")
    for key, entry in pending.items():
        close(key, entry, None, "censored")

    claims = Counter((w.end.time_ms, w.character) for w in windows if w.outcome == "completed")
    for w in sorted(windows, key=lambda w: (w.start or w.end).row):
        if w.outcome == "completed":
            packet = (w.bomb, w.opening, w.end.packet_id, w.end.time_ms)
            changes = flags.get(packet, ())
            key = (w.end.time_ms, w.character)
            options = completions.get(key, ())
            if len(changes) == states[packet] == 1:
                w = w._replace(completion_flag=changes[0])
            if w.character and not w.conflict and len(options) == claims[key] == 1:
                w = w._replace(completion_call=options[0])
        yield w


def _remaining_seconds(row):
    """The complete raw double is required. A projection must agree exactly."""
    check_typed_column(row, "value_f64", "spike_timer_projection")
    return scalar(row, "<d", "value_f64")


def spike_evidence(export: Path | str) -> SpikeEvidence:
    """Read validated bomb properties, defuse calls and independent beep clocks.

    This opt-in query does not change round rows, tap counts, or native outcomes.
    Beep observations keep the nearest clock and both original brackets, including
    omitted tick arguments. Defuse windows use only explicit bomb state writes.
    """
    import combat_stream
    import spike_calls as spike
    import spike_clock as clock
    from wire_bits import FIELDS, WireError, group_slots

    export = Path(export)
    roster = combat_stream.roster(export)
    decoder = spike.Decoder(roster.build, roster.declared, roster.registry, roster.actors)
    beeps = clock.Beeps(roster.declared, roster.actors)
    calls, writes, refused, clocks = [], [], [], {}
    bomb = group_slots((spike.BOMB,), (15, 17, 18, 19, 20, 22))
    beep = group_slots((clock.CACHE,), (1,))
    rpc = group_slots((spike.CACHE,), (1, 2, 4, 5))

    def mask(batch):
        return pc.or_kleene(bomb(batch), pc.or_kleene(beep(batch), rpc(batch)))

    def records():
        for i, row in iter_selected(export / "fields.parquet", FIELDS, mask):
            if row["group_path"] == clock.CACHE:
                try:
                    beeps.observe(i, row)
                except WireError:
                    refused.append(i)
                continue
            if row["group_path"] == spike.BOMB and row["handle"] == 15:
                try:
                    row["value"] = _remaining_seconds(row)
                    beeps.clock(i, row)
                    actor = roster.actors.on_channel(row)
                    clocks[i] = SpikeClock(i, row["time_ms"], row["packet_id"], row["actor_net_guid"],
                                           actor["physical_row_ordinal"], row["value"])
                except WireError:
                    refused.append(i)
                continue
            yield i, row

    for rows in spike.grouped(records()):
        i, row = rows[0]
        try:
            info = decoder.decode(rows)
        except WireError:
            refused.append(i)
            continue
        if "function" in info:
            calls.append(DefuseCall(i, rows[-1][0], row["time_ms"], row["packet_id"], info["function"],
                                    info.get("character_net_guid"), info.get("progress")))
        else:
            actor = roster.actors.on_channel(row)
            writes.append(SpikeWrite(i, row["time_ms"], row["packet_id"], row["actor_net_guid"],
                                     actor["physical_row_ordinal"], info["property"], info["value"]))
    def tick(record):
        guid = record["bomb_net_guid"]
        opening = roster.actors.opens[guid]["physical_row_ordinal"]

        def bracket(key):
            sample = record[key]
            return clocks[sample["physical_row_ordinal"]] if sample else None

        return SpikeBeep(record["physical_row_ordinal"], record["time_ms"], record["packet_id"],
                         guid, opening, record["state_code"], record["previous_gap_ms"],
                         bracket("prior_clock"), bracket("next_clock"))

    raw = tuple(beeps.finish()["beeps"])
    return SpikeEvidence(tuple(writes), tuple(calls), tuple(_defuse_windows(writes, calls)),
                         raw, tuple(sorted(refused)), tuple(clocks.values()), tuple(map(tick, raw)))


def main(argv=None) -> int:
    return parquet_cli(__doc__, build, SCHEMA, "round start(s)", argv, source=Path(__file__))


if __name__ == "__main__":
    raise SystemExit(main())
