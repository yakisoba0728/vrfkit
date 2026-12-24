#!/usr/bin/env python3
"""Derive map_targeting.json from an export: where each player aimed the tactical
map cursor and where each confirmed map click landed.

Three things are read from `MapTargetingStateComponent`, a sub-object of the
ability actor that opens the map (`actor_net_guid` the ability, `object_net_guid`
the component):

* `CursorWorldLocation`: one `(x, y, z)` sample per replicated write. Builds
  13.01 and china-13.11 export the component's group without its name
  (`MapTargetingState`, no field names): its 192-bit rows on handle 2 are read
  as three little-endian doubles, the shape `CursorWorldLocation` has on 13.11,
  and counted as `cursor rows from an unnamed group` so the reading is visible.
  By default its unresolved RPCs are counted and left in the source export.
* `MulticastRespondToValidSingleMapClick.ClickedLocation`: one confirmed click.
* `MulticastRespondToValidMapClick.WorldLocation`: a confirmed multi-point
  click, an array of locations. The exporter writes each element as a child row
  `WorldLocation[i].WorldLocation` before the raw window; each call is read from
  its child rows and, independently, from its window (`parse_array`), and the
  two must agree: a call that does not is counted and keeps the child rows.

The caster is the ability actor's own `Owner` as written at or before the row's
packet (in file order within a packet), joined to a player through
`player_identity.py`; an owner that is unwritten, null, zero or no player body
is counted and the row keeps a null subject.
A location that is not on the wire is null, never 0.

--recover-unresolved requires a checkpoint export. It adds confirmed map
and teleport clicks from strictly framed ClassNetCache records, uses only
preceding owner writes within each packet, and preserves all selected raw
records under recovery (schema version 2). See docs/RECOVERED_RPCS.md.
"""

from __future__ import annotations

import argparse
import bisect
from contextlib import closing
from functools import partial
from collections import Counter, defaultdict
from pathlib import Path

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import load_manifest, run_json_cli
from extract_recovered_rpcs import observation, schema_for
from player_identity import _spawned_pending, load_player_bodies, player_bodies
from replication_schema import registries
from rpc_signatures import MAP_CLASSES, TELEPORT
from wire_bits import (InputError, PendingTuples, iter_selected, parse_array,
                       read_parquet, read_selected, string_flags, vector_double)

SCHEMA_VERSION = 1
COMPONENT_GROUP = "/Script/ShooterGame.MapTargetingStateComponent"
RPC_GROUP = COMPONENT_GROUP + "_ClassNetCache"
UNNAMED_GROUP = "MapTargetingState"
CURSOR = "CursorWorldLocation"
SINGLE = "MulticastRespondToValidSingleMapClick.ClickedLocation"
MULTI = "MulticastRespondToValidMapClick.WorldLocation"
ELEMENT = MULTI + "["
RPC_COUNTED = {"MulticastClearClickedLocations": "clear RPCs",
               "MulticastStopClickedLocationsFXCs": "stop FX RPCs", "ClientMapClosed": "map closed RPCs"}
#: The handle `CursorWorldLocation` has on a build that names it, and the width of an FVector.
CURSOR_HANDLE, VECTOR_WIDTH = 2, 192
#: The handle of each multi-click `WorldLocation` element in its array window.
MULTI_ELEMENT_HANDLE = 1
UNRESOLVED_PAYLOAD = "__vrfkit_unresolved_class_net_cache_payload__"
_COLUMNS = ["time_ms", "packet_id", "channel_index", "actor_net_guid", "object_net_guid", "group_path",
            "field_name", "handle", "bit_count", "raw_bits", "value_i64", "value_str"]
COUNT_KEYS = (
    "cursor rows", "cursor rows from an unnamed group", "cursor rows without a usable vector",
    "unnamed group rows not read", "unresolved map targeting RPC payloads",
    "single click rows", "single click rows sharing a packet", "single click rows without a usable vector",
    "multi click calls", "multi click calls sharing a packet", "multi click child rows",
    "multi click windows", "multi click calls with child rows and a window (agreeing)",
    "multi click calls with child rows and a window (disagreeing)",
    "multi click calls read from child rows only", "multi click calls read from the window only",
    "multi click windows that did not decode", "multi click elements without a usable vector",
    "clear RPCs", "stop FX RPCs", "map closed RPCs", "map targeting unrecognised rows",
    "vector rows read from raw bits", "vector rows where typed and raw disagree",
    "vector rows that are not finite",
    "records without an owner write", "records whose owner is null", "records whose owner is zero",
    "records whose owner is not a player body", "records before the first round",
    "actors without an actors row", "actors with more than one class path", "rows out of packet order",
)


def _round_starts(export: Path):
    """([start times], [round numbers]) from the roundStarted events, by time."""
    table = read_parquet(export / "events.parquet", columns=["group", "time1", "word0"])
    selected = table.filter(pc.and_(
        pc.fill_null(pc.equal(pc.cast(table.column("group"), pa.string()), "roundStarted"), False),
        pc.is_valid(table.column("word0"))))
    rows = sorted(zip(selected.column("time1").to_pylist(),
                      selected.column("word0").to_pylist()))
    return [t for t, _ in rows], [n for _, n in rows]


_GROUPS = frozenset((COMPONENT_GROUP, RPC_GROUP, UNNAMED_GROUP))


def _mask(batch, recover=False):
    # A null field name (an unnamed handle) must not turn the whole test null.
    owner = pc.and_(
        string_flags(batch.column("field_name"), lambda name: name == "Owner"),
        pc.is_null(batch.column("object_net_guid")))
    groups = string_flags(batch.column("group_path"), lambda group: group in _GROUPS)
    keep = pc.or_(owner, groups)
    if recover:
        teleport = pc.and_(string_flags(batch.column("group_path"), lambda g: g == TELEPORT),
                           string_flags(batch.column("field_name"), lambda n: n == UNRESOLVED_PAYLOAD))
        keep = pc.or_(keep, teleport)
    return keep


def _columns(recover=False):
    return [*_COLUMNS, "compatible_checksum"] if recover else _COLUMNS


def _cast_pending(limit_bytes):
    """The player and map secondary projections for extract_cast_effects."""
    maps = PendingTuples(partial(_mask, recover=True), _columns(True), limit_bytes=limit_bytes)
    return _spawned_pending(limit_bytes), maps


def _vector(value_str, raw, width, counts):
    point, status = vector_double(value_str, raw, width)
    if status == "nonfinite":
        counts["vector rows that are not finite"] += 1
    elif status == "disagree":
        counts["vector rows where typed and raw disagree"] += 1
    elif status == "raw":
        counts["vector rows read from raw bits"] += 1
    return point


def _point(value):
    return {"x": None, "y": None, "z": None} if value is None else {"x": value[0], "y": value[1],
                                                                    "z": value[2]}


def _recover(record, base, clicks, rpcs, counts):
    call = record["call"]
    if call is None:
        return
    name = call["function"]
    if name in RPC_COUNTED:
        counts[RPC_COUNTED[name]] += 1
        rpcs.append({**base, "rpc": name})
        return
    (param,) = call["parameters"]
    single = param["name"] == "ClickedLocation"
    points = [param["value"]] if single else param["value"]
    clicks.append({**base, "kind": "single" if single else "multi",
                   "locations": [_point(p) for p in points], "locations_source": "recovered ClassNetCache",
                   "source_row_ordinal": record["physical_row_ordinal"]})


def build(export: Path, *, recover_unresolved=False, include_ordinals=False) -> dict:
    """The cast join needs the first physical row even for native clicks.
    Keep this opt-in so existing targeting reports remain byte-compatible."""
    return _build(export, recover_unresolved=recover_unresolved,
                  include_ordinals=include_ordinals)


def _build(export: Path, *, recover_unresolved=False, include_ordinals=False,
           pending=()) -> dict:
    manifest = load_manifest(export)
    counts = Counter(dict.fromkeys(COUNT_KEYS, 0))
    if pending:
        with closing(pending[0].dict_rows(export / "fields.parquet")) as rows:
            bodies = player_bodies(manifest, [row for _, row in rows]).subjects
    else:
        bodies = load_player_bodies(export, manifest).subjects
    subjects = sorted({p["subject"] for p in manifest.get("players", ()) if p.get("subject")})
    starts, round_numbers = _round_starts(export)

    owner_writes = defaultdict(list)
    cursor, singles, rpcs, calls = [], [], [], []
    recovered, windows = [], []
    columns = _columns(recover_unresolved)
    if recover_unresolved:
        schema = schema_for(export)
        guids, classes = registries(export, False)
    open_call = {}
    shared_singles = set()
    last_packet = -1
    path = export / "fields.parquet"
    rows = (pending[1].dict_rows(path) if pending else
            iter_selected(path, columns, partial(_mask, recover=recover_unresolved)))
    with closing(rows):
        for ordinal, row in rows:
            packet, name, group = row["packet_id"], row["field_name"], row["group_path"]
            if packet < last_packet:
                counts["rows out of packet order"] += 1
            last_packet = max(last_packet, packet)
            actor, component = row["actor_net_guid"], row["object_net_guid"]
            if name == "Owner":
                owner_writes[actor].append(((packet, ordinal), row["value_i64"]))
            elif recover_unresolved and group in MAP_CLASSES and name == UNRESOLVED_PAYLOAD:
                counts["unresolved map targeting RPC payloads"] += 1
                record = observation(row, ordinal, schema, guids[None], classes[None])
                windows.append(record)
                base = {"_order": ordinal, "time_ms": row["time_ms"], "packet_id": packet,
                        "actor_net_guid": actor, "component_net_guid": component}
                _recover(record, base, recovered, rpcs, counts)
            elif group == UNNAMED_GROUP:
                if name == UNRESOLVED_PAYLOAD:
                    counts["unresolved map targeting RPC payloads"] += 1
                elif name is None and row["handle"] == CURSOR_HANDLE and row["bit_count"] == VECTOR_WIDTH:
                    counts["cursor rows"] += 1
                    counts["cursor rows from an unnamed group"] += 1
                    value = _vector(None, row["raw_bits"], row["bit_count"], counts)
                    counts["cursor rows without a usable vector"] += value is None
                    cursor.append({"_order": ordinal, "time_ms": row["time_ms"], "packet_id": packet,
                                   "actor_net_guid": actor, "component_net_guid": component,
                                   "source": "unnamed group", **_point(value)})
                else:
                    counts["unnamed group rows not read"] += 1
            elif group == COMPONENT_GROUP and name == CURSOR:
                counts["cursor rows"] += 1
                value = _vector(row["value_str"], row["raw_bits"], row["bit_count"], counts)
                counts["cursor rows without a usable vector"] += value is None
                cursor.append({"_order": ordinal, "time_ms": row["time_ms"], "packet_id": packet,
                               "actor_net_guid": actor, "component_net_guid": component,
                               "source": "named", **_point(value)})
            elif group == RPC_GROUP and name == SINGLE:
                counts["single click rows"] += 1
                key = (actor, component, packet, row["time_ms"], row["channel_index"])
                counts["single click rows sharing a packet"] += key in shared_singles
                shared_singles.add(key)
                value = _vector(row["value_str"], row["raw_bits"], row["bit_count"], counts)
                counts["single click rows without a usable vector"] += value is None
                singles.append({"_order": ordinal, "time_ms": row["time_ms"], "packet_id": packet,
                                "actor_net_guid": actor, "component_net_guid": component,
                                "kind": "single", "locations": [_point(value)],
                                "locations_source": "typed row"})
            elif group == RPC_GROUP and (name == MULTI or (name or "").startswith(ELEMENT)):
                base = {"_order": ordinal, "time_ms": row["time_ms"], "packet_id": packet,
                        "actor_net_guid": actor, "component_net_guid": component}
                _multi_row(row, base, name, open_call, calls, counts)
            elif group == RPC_GROUP and name in RPC_COUNTED:
                counts[RPC_COUNTED[name]] += 1
                rpcs.append({"_order": ordinal, "time_ms": row["time_ms"], "packet_id": packet,
                             "actor_net_guid": actor, "component_net_guid": component, "rpc": name})
            else:
                counts["map targeting unrecognised rows"] += 1

    clicks = singles
    clicks.extend(_finish_call(call, counts) for call in calls)
    clicks.extend(recovered)
    guids = {r["actor_net_guid"] for r in cursor}
    guids.update(r["actor_net_guid"] for r in clicks)
    guids.update(r["actor_net_guid"] for r in rpcs)
    actors = _classes(export, guids, counts)
    histories = {}
    for actor, writes in owner_writes.items():
        ordered = sorted(writes, key=lambda x: x[0])
        histories[actor] = ([p for p, _ in ordered], [o for _, o in ordered])

    def place(record):
        path = actors.get(record["actor_net_guid"])
        packets, owners = histories.get(record["actor_net_guid"], ((), ()))
        at = bisect.bisect_right(packets, (record["packet_id"], record["_order"])) - 1
        owner = subject = None
        if at < 0:
            counts["records without an owner write"] += 1
        elif owners[at] is None:
            counts["records whose owner is null"] += 1
        elif owners[at] == 0:
            counts["records whose owner is zero"] += 1
        else:
            owner = owners[at]
            subject = bodies.get(owner)
            counts["records whose owner is not a player body"] += int(subject is None)
        index = bisect.bisect_right(starts, record["time_ms"]) - 1
        counts["records before the first round"] += index < 0
        record.update(round_number=round_numbers[index] if index >= 0 else None,
                      ability=path.rsplit("/", 1)[-1].rsplit(".", 1)[-1] if path else None,
                      actor_class_path=path, owner_net_guid=owner, subject=subject)
        ordinal = record.pop("_order")
        if include_ordinals:
            record["source_row_ordinal"] = ordinal

    for records in (cursor, clicks, rpcs):
        records.sort(key=lambda r: (r["time_ms"], r["packet_id"], r["actor_net_guid"], r["_order"]))
        for record in records:
            place(record)

    stray = sorted(set(counts) - set(COUNT_KEYS))
    if stray:  # a counter the summary would never print
        raise ValueError(f"counters missing from COUNT_KEYS: {stray}")
    summary = {"cursor_samples": len(cursor), "click_events": len(clicks),
               "click_locations": sum(len(c["locations"]) for c in clicks),
               "clicks_by_kind": dict(sorted(Counter(c["kind"] for c in clicks).items())),
               "clicks_by_ability": dict(sorted(Counter(c["ability"] or "null" for c in clicks).items()))}
    doc = {"schema_version": SCHEMA_VERSION, "build": manifest.get("replay_build"),
           "players": _players(subjects, cursor, clicks, rpcs), "cursor_samples": cursor,
           "clicks": clicks, "summary": summary, "counts": {key: counts[key] for key in COUNT_KEYS}}
    if recover_unresolved:
        decoded = sum(w["call"] is not None for w in windows)
        doc.update(schema_version=2, recovery={"windows": windows, "decoded": decoded,
                   "rejected": len(windows) - decoded, "clicks": len(recovered)})
    return doc


def _multi_row(row, base, name, open_call, calls, counts):
    """Group a multi-click call's child rows and window: a call is closed by its
    window, a repeated element index opens a new one, and rows in another
    packet or time never join it."""
    key = (base["actor_net_guid"], base["component_net_guid"], base["packet_id"],
           base["time_ms"], row["channel_index"])
    call = open_call.get(key)
    is_window = name == MULTI
    index = None
    if not is_window:
        counts["multi click child rows"] += 1
        head, _, tail = name[len(ELEMENT):].partition("].")
        index = int(head) if head.isdigit() and tail == "WorldLocation" else None
        if index is None:
            counts["map targeting unrecognised rows"] += 1
            return
    stale = call is not None and (call["window"] is not None or (
        not is_window and index in call["children"]))
    if call is None or stale:
        if call is not None and (call["packet_id"], call["time_ms"]) == (base["packet_id"], base["time_ms"]):
            counts["multi click calls sharing a packet"] += 1
        call = {**base, "kind": "multi", "children": {}, "window": None}
        open_call[key] = call
        calls.append(call)
        counts["multi click calls"] += 1
    if is_window:
        counts["multi click windows"] += 1
        call["window"] = (row["raw_bits"], row["bit_count"])
    else:
        call["children"][index] = _vector(row["value_str"], row["raw_bits"], row["bit_count"], counts)


def _window_locations(window, counts):
    """{index: (x, y, z) or None} of a multi-click window, or None if it does not decode exactly."""
    try:
        _, _, leaves = parse_array(*window)
        valid, seen = [], set()
        for index, handle, width, payload in leaves:
            if handle != MULTI_ELEMENT_HANDLE or width != VECTOR_WIDTH or index in seen:
                raise InputError("an element is not one 192-bit vector")
            seen.add(index)
            valid.append((index, payload, width))
        return {index: _vector(None, payload, width, counts) for index, payload, width in valid}
    except (InputError, TypeError):
        counts["multi click windows that did not decode"] += 1
        return None


def _finish_call(call, counts) -> dict:
    children, window = call.pop("children"), call.pop("window")
    decoded = _window_locations(window, counts) if window is not None else None
    if children and decoded is not None:
        agree = children == decoded
        counts["multi click calls with child rows and a window (agreeing)" if agree else
               "multi click calls with child rows and a window (disagreeing)"] += 1
        source = "child rows and window agree" if agree else "child rows (window disagrees)"
        locations = children
    elif children:
        counts["multi click calls read from child rows only"] += 1
        source, locations = "child rows only", children
    elif decoded is not None:
        counts["multi click calls read from the window only"] += 1
        source, locations = "window only", decoded
    else:
        source, locations = "unreadable", {}
    counts["multi click elements without a usable vector"] += sum(v is None for v in locations.values())
    return {**call, "locations": [_point(locations[i]) for i in sorted(locations)],
            "locations_source": source}


def _classes(export, guids, counts) -> dict:
    wanted = pa.array(sorted(guids), pa.uint32())
    table = read_selected(export / "actors.parquet", ["actor_net_guid", "class_path"],
                          lambda b: pc.is_in(b.column("actor_net_guid"), value_set=wanted))
    seen = defaultdict(set)
    for guid, path in zip(table["actor_net_guid"], table["class_path"]):
        paths = seen[guid]  # a close may supply the only row, with no class
        if path is not None:
            paths.add(path)
    counts["actors without an actors row"] = len(guids - seen.keys())
    counts["actors with more than one class path"] = sum(len(p) > 1 for p in seen.values())
    return {guid: next(iter(paths)) for guid, paths in seen.items() if len(paths) == 1}


def _players(subjects, cursor, clicks, rpcs) -> list:
    def blank():
        return {"cursor_samples": 0, "first_cursor_time_ms": None, "last_cursor_time_ms": None,
                "single_clicks": 0, "multi_click_events": 0, "multi_click_locations": 0,
                "clear_rpcs": 0, "stop_fx_rpcs": 0, "abilities": {}}

    table = {subject: blank() for subject in [*subjects, None]}

    def ability(entry, record):
        return entry["abilities"].setdefault(record["ability"] or "null",
                                             {"cursor_samples": 0, "click_events": 0})

    for record in cursor:
        entry = table.setdefault(record["subject"], blank())
        entry["cursor_samples"] += 1
        entry["first_cursor_time_ms"] = record["time_ms"] if entry["first_cursor_time_ms"] is None \
            else entry["first_cursor_time_ms"]
        entry["last_cursor_time_ms"] = record["time_ms"]
        ability(entry, record)["cursor_samples"] += 1
    for record in clicks:
        entry = table.setdefault(record["subject"], blank())
        if record["kind"] == "single":
            entry["single_clicks"] += 1
        else:
            entry["multi_click_events"] += 1
            entry["multi_click_locations"] += len(record["locations"])
        ability(entry, record)["click_events"] += 1
    for record in rpcs:
        entry = table.setdefault(record["subject"], blank())
        if record["rpc"] == "MulticastClearClickedLocations":
            entry["clear_rpcs"] += 1
        elif record["rpc"] == "MulticastStopClickedLocationsFXCs":
            entry["stop_fx_rpcs"] += 1
    rows = []
    for subject, entry in table.items():
        if subject is None and not (entry["cursor_samples"] or entry["single_clicks"]
                                    or entry["multi_click_events"] or entry["clear_rpcs"]
                                    or entry["stop_fx_rpcs"]):
            continue
        entry["abilities"] = dict(sorted(entry["abilities"].items()))
        rows.append({"subject": subject, **entry})
    rows.sort(key=lambda r: (r["subject"] is None, r["subject"] or ""))
    return rows


def summarize(document: dict, out: Path):
    s = document["summary"]
    yield (f"{s['cursor_samples']} cursor sample(s), {s['click_events']} click event(s) "
           f"({s['click_locations']} location(s))")
    for key, value in document["counts"].items():
        yield f"  {key}: {value}"
    yield f"  clicks by kind: {s['clicks_by_kind']}"
    yield f"  clicks by ability: {s['clicks_by_ability']}"
    if "recovery" in document:
        r = document["recovery"]
        yield (f"  recovered {r['clicks']} click call(s) in {r['decoded']} decoded RPCs, "
               f"{r['rejected']} rejected")
    for name, rows in (("cursor", document["cursor_samples"]), ("clicks", document["clicks"])):
        yield f"  non-null {name}: " + ", ".join(
            f"{c} {sum(r[c] is not None for r in rows)}/{len(rows)}"
            for c in ("subject", "round_number", "ability"))
    yield "  non-null cursor x/y/z: " + ", ".join(
        f"{c} {sum(r[c] is not None for r in document['cursor_samples'])}/{len(document['cursor_samples'])}"
        for c in ("x", "y", "z"))
    yield f"wrote {out}"


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(add_help=False, allow_abbrev=False)
    parser.add_argument("--recover-unresolved", action="store_true")
    args, argv = parser.parse_known_args(argv)
    extract = partial(build, recover_unresolved=args.recover_unresolved)
    sources = [Path(__file__).with_name(name) for name in
               ("extract_map_targeting.py", "extract_recovered_rpcs.py", "recovered_rpcs.py",
                "rpc_signatures.py", "replication_schema.py", "wire_bits.py")]
    return run_json_cli(__doc__, extract, summarize, argv, sources=sources)


if __name__ == "__main__":
    raise SystemExit(main())
