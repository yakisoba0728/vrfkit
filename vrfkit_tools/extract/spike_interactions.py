"""Report plant and defuse attempts with independently corroborated sites and endpoints."""
from __future__ import annotations

from bisect import bisect_right
from collections import Counter, defaultdict
from operator import itemgetter

from ..parquet import Export, spike_clock, spike_events as rpc
from ..parquet.export_scan import read_round_starts
from ..parquet.player_identity import PendingBodies, manifest_players
from ..parquet.spike_attempts import SPECIAL, Scan, scalar
from ..wire import InputError

COUNT_KEYS = (
    "plant RPC calls", "defuse RPC calls", "bomb RPC calls sharing a packet",
    "bomb RPC unrecognised calls", "bomb RPC unrecognised members", "bomb RPC rows with an unresolved name",
    "bomb RPC object references read from raw bits", "bomb RPC rows without a usable value",
    "bomb RPC rows with a non-finite value", "TimedBomb object references read from raw bits",
    "vector rows read from raw bits", "vector rows with a non-finite value", "vector rows where typed and raw disagree",
    "plant starts superseded by another start", "plant cancels without an open start", "plants without an open start",
    "plants by another player than the open start", "plant attempts still open at the end",
    "plants without a site effect", "site effects not matched to a plant", "BombDestination GUIDs named two paths",
    "destination effects of an actor without a site name", "site letters named by more than one destination",
    "plants without a bomb actor", "plant site sources disagree", "BombDestination name disagrees with plant_site",
    "plant sites from default A", "truncated BombPlantedRPC calls", "TimedBomb rows without a usable value",
    "TimedBomb rows with a non-finite value", "TimedBomb rows outside the actor scope", "TimedBomb rows without channel evidence",
    "defuse starts that superseded an open attempt", "defuse restarts recovered from paired RPCs",
    "same-millisecond defuses recovered from paired RPCs", "defuse state 0 without an open attempt",
    "defuse state 2 without an open attempt", "defuse states of another value", "defusers written after the start",
    "defusers that changed within an attempt", "defuse attempts without a defuser",
    "BombHasBeenDefused outside an attempt", "defuse attempts still open at the end",
    "defuse starts also sent as an RPC", "defuse starts without an RPC", "defuse start RPCs without an attempt",
    "defuse completions also sent as an RPC", "defuse completions without an RPC", "defused RPCs without a completion",
    "defuse attempt ends also sent as a stop RPC", "defuse attempt ends without a stop RPC",
    "defuse stop RPCs without an attempt end", "defuse checkpoint RPCs matched to one attempt",
    "defuse checkpoint RPCs not matched to one attempt", "plant attempts without a player body",
    "defuse attempts without a player body", "attempts before the first round", "rows out of packet order",
    "plant attempts credited through a proxy Instigator", "defuse attempts credited through a proxy Instigator",
    *SPECIAL.values(), *spike_clock.COUNT_KEYS, "Instigator object references read from raw bits",
    "Instigator rows without a usable value", "defuse attempts ended by the bomb actor closing",
)
PLANT_FIELDS = ("start_time_ms start_packet_id end_time_ms end_packet_id duration_ms outcome planter_net_guid "
                "start_site_param end_site_param bomb_planter_net_guid plant_x plant_y plant_z plant_site_param "
                "site site_index destination_net_guid destination_path bomb_net_guid planted_at_site_property "
                "observed_site_index destination_site site_source site_agrees_with_destination").split()
LOCATION = itemgetter("plant_x", "plant_y", "plant_z")
ROUNDS = ("plant_attempts", "plants_planted", "defuse_attempts", "defuses_completed")


def _end(attempt, call, outcome):
    attempt.update(outcome=outcome, end_packet_id=call["packet_id"], end_time_ms=call["time_ms"])
    if attempt["start_time_ms"] is not None:
        attempt["duration_ms"] = call["time_ms"] - attempt["start_time_ms"]


def _pair(calls, counts):
    current, attempts = None, []
    for call in calls:
        params, fn = call["params"], call["rpc"]
        if fn == rpc.BEGIN:
            if current:
                counts["plant starts superseded by another start"] += 1
                _end(current, call, "superseded")
            current = dict.fromkeys(PLANT_FIELDS)
            attempts.append(current)
            current.update(start_time_ms=call["time_ms"], start_packet_id=call["packet_id"],
                           planter_net_guid=params.get("Planter"), start_site_param=params.get("PlantSite"),
                           _credit=spike_clock.POSITION(call))
        elif fn == rpc.CANCEL:
            if current:
                current["end_site_param"] = params.get("PlantSite")
                _end(current, call, "cancelled")
                current = None
            else:
                counts["plant cancels without an open start"] += 1
        else:
            actor, loc = params.get("BombPlanter"), params.get("PlantLocation")
            if current is None:
                counts["plants without an open start"] += 1
                current = dict.fromkeys(PLANT_FIELDS)
                attempts.append(current)
            elif actor and current["planter_net_guid"] not in (None, 0, actor):
                counts["plants by another player than the open start"] += 1
            if actor:
                current["_credit"] = spike_clock.POSITION(call)
            current["plant_x"], current["plant_y"], current["plant_z"] = loc or (None,) * 3
            current["end_site_param"] = current["plant_site_param"] = params.get("PlantSite")
            current["bomb_planter_net_guid"] = actor
            current["_complete"] = (rpc.scoped_call(call["key"]) and list(params) == ["PlantLocation", "BombPlanter"]
                                    and loc is not None and bool(actor))
            current["_unreadable"] = "" in params or "PlantSite" in params and params["PlantSite"] is None
            counts["truncated BombPlantedRPC calls"] += "" in params
            _end(current, call, "planted")
            current = None
    if current:
        counts["plant attempts still open at the end"] += 1
        current["outcome"] = "open_at_end"
    return attempts


def _sites(source, scan, plants):
    counts = scan.counts
    destinations = rpc.bomb_destinations(source, counts, "BombDestination GUIDs named two paths")
    letters = Counter(letter for letter, _ in destinations.values() if letter)
    counts["site letters named by more than one destination"] = sum(n > 1 for n in letters.values())
    effects, openings = defaultdict(list), defaultdict(list)
    for ms, position, guid in scan.effects:
        effects[ms, position].append(guid)
    for guid, history in scan.actors.events.items():
        if guid and not guid & 1:
            for i, (at, event, path) in enumerate(history, 1):
                if event == "open" and path == rpc.BOMB:
                    openings[at[0]].append((guid, i))
    finished = [row for row in plants if row["outcome"] == "planted"]
    points = Counter((row["end_time_ms"], LOCATION(row)) for row in finished)
    stamps = Counter(row["end_time_ms"] for row in finished)
    counts["site effects not matched to a plant"] = len(scan.effects)
    for row in finished:
        ms = row["end_time_ms"]
        point = ms, LOCATION(row)
        letter = None
        if points[point] == 1 and len(effects[point]) == 1:
            guid, = effects[point]
            row["destination_net_guid"] = guid
            letter, row["destination_path"] = destinations.get(guid, (None, None))
            counts["site effects not matched to a plant"] -= 1
            counts["destination effects of an actor without a site name"] += letter is None
        else:
            counts["plants without a site effect"] += 1
        complete, unreadable = row.pop("_complete"), row.pop("_unreadable")
        properties = ()
        if stamps[ms] == 1 and len(openings[ms]) == 1:
            lifetime, = openings[ms]
            row["_lifetime"] = lifetime
            row["bomb_net_guid"] = lifetime[0]
            properties = scan.sites.get(lifetime, ())
        else:
            counts["plants without a bomb actor"] += 1
            complete &= stamps[ms] == 1
            unreadable |= any(key in scan.sites for key in openings[ms])
        declared = [v for v in properties if v is not None]
        if len(declared) == 1:
            row["planted_at_site_property"] = declared[0]
        index, proof = rpc.plant_site_evidence(row["planted_at_site_property"], row["plant_site_param"], letter,
                                             planted=True, complete=complete, unreadable=unreadable or None in properties,
                                             ambiguous=len(declared) > 1)
        row.update(proof, site_index=index, site=rpc.SITE_LETTERS.get(index))
        counts["plant site sources disagree"] += proof["site_source"] in ("conflict", "ambiguous")
        counts["plant sites from default A"] += proof["site_source"] == "omitted"
        counts["BombDestination name disagrees with plant_site"] += proof["site_agrees_with_destination"] is False


def _match(scan):
    by_name, counts = defaultdict(list), scan.counts
    for call in scan.calls:
        by_name[call["rpc"]].append(call)
    defuses = scan.defuses

    def reconcile(fn, key, clock, records, matched, missing, left):
        available = defaultdict(list)
        for call in by_name[fn]:
            available[call["time_ms"], call["params"].get(key)].append(call)
        attempts = [(row, (row[clock], row["defuser_net_guid"] if key else None)) for row in records]
        frequencies = Counter(k for _, k in attempts)
        for row, k in attempts:
            candidates = available[k]
            if not candidates or key and not k[1]:
                counts[missing] += 1
                continue
            if fn == rpc.START and len(candidates) == frequencies[k] == 1 and candidates[0]["packet_id"] <= row["start_packet_id"]:
                row["_credit"] = spike_clock.POSITION(candidates[0])
            candidates.pop()
            counts[matched] += 1
        counts[left] = sum(map(len, available.values()))

    reconcile(rpc.START, "Defuser", "start_time_ms", (r for r in defuses if r["start_time_ms"] is not None),
              "defuse starts also sent as an RPC", "defuse starts without an RPC", "defuse start RPCs without an attempt")
    reconcile(rpc.DONE, "DefusingCharacter", "end_time_ms", (r for r in defuses if r["outcome"] == "completed"),
              "defuse completions also sent as an RPC", "defuse completions without an RPC", "defused RPCs without a completion")
    reconcile(rpc.STOP, None, "end_time_ms", (r for r in defuses if r["outcome"] in ("completed", "cancelled", "bomb_closed")),
              "defuse attempt ends also sent as a stop RPC", "defuse attempt ends without a stop RPC",
              "defuse stop RPCs without an attempt end")
    for call in by_name[rpc.HALF]:
        who, ms = call["params"].get("Defuser"), call["time_ms"]
        checkpoint = call["params"].get("CheckpointNumber")
        hits = [r for r in defuses if who and who == r["defuser_net_guid"] and r["start_time_ms"] is not None
                and r["start_time_ms"] <= ms and (r["end_time_ms"] is None or ms <= r["end_time_ms"])]
        if len(hits) == 1 and checkpoint is not None:
            hits[0]["checkpoint_numbers"].append(checkpoint)
            counts["defuse checkpoint RPCs matched to one attempt"] += 1
        else:
            counts["defuse checkpoint RPCs not matched to one attempt"] += 1

def _proxy(scan, guid, at, bodies, require_bot):
    writes = scan.instigators.get(guid, ())
    previous = max((item for item in writes if item[0] < at), key=itemgetter(0), default=None)
    if not previous:
        return None
    position, row = previous
    path = None
    for boundary, action, path in reversed(scan.actors.events.get(guid, ())):
        if boundary <= at:
            if action == "close" or boundary > position:
                return None
            break
        path = None
    if require_bot and (path != rpc.BOT or row["group_path"] != rpc.BOT):
        return None
    linked = scalar(row, "ref", scan.counts, "Instigator")
    if linked in bodies:
        return linked, path.rsplit("/", 1)[-1] if path else None
    return None


def _order(row):
    return tuple(row["start_" + key] if row["start_" + key] is not None else row["end_" + key] or 0
                 for key in ("time_ms", "packet_id"))


def _annotate(scan, records, kind, bodies, starts, numbers):
    counts = scan.counts
    records.sort(key=_order)
    for i, row in enumerate(records):
        if row["duration_ms"] is not None and row["duration_ms"] < 0:
            raise InputError("attempt end precedes its start")
        guid = row["defuser_net_guid"] if kind == "defuse" else row["bomb_planter_net_guid"] or row["planter_net_guid"]
        at = row.pop("_credit", None)
        via = None
        if at and guid and guid not in bodies:
            link = _proxy(scan, guid, at, bodies, kind == "defuse")
            if link:
                guid, via = link
                counts[kind + " attempts credited through a proxy Instigator"] += 1
        subject = bodies.get(guid) if guid else None
        counts[kind + " attempts without a player body"] += subject is None
        k = bisect_right(starts, _order(row)[0]) - 1
        counts["attempts before the first round"] += k < 0
        row[kind + "_index"] = i
        row.update(subject=subject, via_proxy_class=via, credited_body_net_guid=guid if subject is not None else None,
                   round_number=numbers[k] if k >= 0 else None)


def _players(subjects, plants, defuses):
    grouped = defaultdict(list)
    for label, records in (("plant", plants), ("defuse", defuses)):
        for row in records:
            grouped[row["subject"], label].append(row)
    for subject in (*subjects, None):
        if subject is None and (None, "plant") not in grouped and (None, "defuse") not in grouped:
            continue
        result = {"subject": subject}
        for label, states in (("plant", ("planted",)), ("defuse", ("completed", "bomb_closed"))):
            records = grouped[subject, label]
            summary = Counter(row["outcome"] for row in records)
            result[label + "_attempts"] = len(records)
            for state in (*states, "cancelled", "superseded", "open_at_end"):
                result[label + "s_" + state] = summary[state]
            cancelled = [row for row in records if row["outcome"] == "cancelled"]
            result[f"cancelled_{label}_durations_ms"] = sorted(row["duration_ms"] for row in cancelled
                                                               if row["duration_ms"] is not None)
            if label == "defuse":
                result["cancelled_defuses_with_section_1"] = sum(1 in row["sections_written"] for row in cancelled)
        yield result


def _rounds(plants, defuses):
    grouped = defaultdict(Counter)
    for label, success, records in (("plant", "planted", plants), ("defuse", "completed", defuses)):
        for row in records:
            group = grouped[row["round_number"]]
            group[label + "_attempts"] += 1
            group[label + "s_" + success] += row["outcome"] == success
    for n in sorted(grouped, key=lambda k: (k is None, k or 0)):
        yield dict(round_number=n, **{key: grouped[n][key] for key in ROUNDS})


def _tally(records, key):
    values = Counter("null" if row[key] is None else str(row[key]) for row in records)
    return dict(sorted(values.items()))


def build(source: Export, *, with_beeps=False):
    starts, numbers = read_round_starts(source)
    counts = Counter(dict.fromkeys(COUNT_KEYS, 0))
    spawns = PendingBodies()
    scan = Scan(source, counts, beeps=with_beeps, spawns=spawns)
    scan.finish()
    bodies = spawns.resolve(source).subjects
    subjects = sorted({p["subject"] for p in manifest_players(source.info) if p.get("subject")})
    streams = defaultdict(list)
    for call in scan.calls:
        if call["rpc"] in (rpc.BEGIN, rpc.CANCEL, rpc.PLANT):
            streams[bisect_right(starts, call["time_ms"]), *call["key"][:2]].append(call)
    plants = [row for stream in streams.values() for row in _pair(stream, counts)]
    _sites(source, scan, plants)
    spike_clock.attach(plants, scan.calls, scan.bombs, scan.actors.events, counts)
    _match(scan)
    defuses = scan.defuses
    counts["defuse attempts without a defuser"] = sum(r["defuser_net_guid"] is None for r in defuses)
    _annotate(scan, plants, "plant", bodies, starts, numbers)
    _annotate(scan, defuses, "defuse", bodies, starts, numbers)
    if counts.keys() != set(COUNT_KEYS):
        raise InputError("unregistered spike counter")
    summary = dict(plant_attempts=len(plants), defuse_attempts=len(defuses), plant_outcomes=_tally(plants, "outcome"),
                   defuse_outcomes=_tally(defuses, "outcome"),
                   plants_by_site=_tally((row for row in plants if row["outcome"] == "planted"), "site"))
    return dict(schema_version=1, build=source.info.get("replay_build"), plant_attempts=plants, defuse_attempts=defuses,
                players=list(_players(subjects, plants, defuses)), rounds=list(_rounds(plants, defuses)), summary=summary,
                counts=dict(counts), **(scan.beeps.finish() if scan.beeps else {}))
