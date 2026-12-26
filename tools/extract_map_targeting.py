#!/usr/bin/env python3
"""Derive map_targeting.json from an export: where each player aimed the tactical
map cursor and where each confirmed map click landed.

Three things are read from `MapTargetingStateComponent`, a sub-object of the
ability actor that opens the map (`actor_net_guid` the ability, `object_net_guid`
the component):

* `CursorWorldLocation`: one `(x, y, z)` sample per replicated write. Builds
  12.03, 13.01, 13.05, 13.11 and china-13.11 export the component's group
  without its name (`MapTargetingState`, no field names): its 192-bit rows on
  handle 2 are read as three little-endian doubles, an FVector, and counted as
  `cursor rows from an unnamed group` so the reading is visible. 12.03 sends
  only unresolved RPC payloads there. By default unresolved RPCs are counted
  and left in the source export.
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

import pyarrow.compute as pc

from atomic_io import load_manifest, run_json_cli
from domain_report import closed_counts, source_files
from export_scan import read_round_starts
from extract_recovered_rpcs import observation, schema_for
from player_identity import _spawned_pending, load_player_bodies, player_bodies
from replication_schema import registries
from rpc_signatures import MAP_CLASSES, TELEPORT
from wire_bits import (VALUE_COLUMNS, InputError, PendingTuples, check_typed_column, indexed_member,
                       iter_selected, packed_guid, parse_array, require_field_keys, require_u32_keys,
                       same_number, selected_guid_names, string_flags, unique_names, vector_double)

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
            "field_name", "handle", "bit_count", "raw_bits", *VALUE_COLUMNS]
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


class _Records:
    """The selected rows filed as cursor samples, clicks, RPCs and owner writes."""

    def __init__(self, counts: Counter, recovery: tuple | None):
        self.counts = counts
        self.recovery = recovery  # (schema, guids, classes) with --recover-unresolved
        self.owner_writes = defaultdict(list)
        self.cursor, self.singles, self.rpcs, self.calls = [], [], [], []
        self.recovered, self.windows = [], []
        self._open_call, self._shared_singles = {}, set()
        self._last_packet = -1

    def add(self, ordinal: int, row: dict) -> None:
        require_field_keys(ordinal, row)
        for key in ("channel_index", "handle"):
            if row.get(key) is not None:
                require_u32_keys(ordinal, row, "fields", key)
        packet, name, group = row["packet_id"], row["field_name"], row["group_path"]
        if packet < self._last_packet:
            self.counts["rows out of packet order"] += 1
        self._last_packet = max(self._last_packet, packet)
        if name == "Owner" and row["object_net_guid"] is None:
            check_typed_column(row, "value_i64", "invalid Owner value_i64")
            owner = row["value_i64"]
            if owner is not None:
                require_u32_keys(ordinal, row, "Owner", "value_i64")
                raw = row["raw_bits"]
                if raw is not None and (raw != packed_guid(owner) or len(raw) * 8 != row["bit_count"]):
                    owner = None  # conflicting evidence breaks the history, as does a null write
            self.owner_writes[row["actor_net_guid"]].append(((packet, ordinal), owner))
            return
        base = {"_order": ordinal, "time_ms": row["time_ms"], "packet_id": packet,
                "actor_net_guid": row["actor_net_guid"], "component_net_guid": row["object_net_guid"]}
        if self.recovery and group in MAP_CLASSES and name == UNRESOLVED_PAYLOAD:
            self._add_recovered(row, ordinal, base)
        elif not row["object_net_guid"]:
            raise InputError(f"fields row {ordinal} lacks a component GUID")
        elif group == UNNAMED_GROUP:
            self._add_unnamed(row, base)
        elif group == COMPONENT_GROUP and name == CURSOR:
            self._add_cursor(row, base, "named", row["value_str"])
        elif group == RPC_GROUP and name == SINGLE:
            self._add_single(row, base)
        elif group == RPC_GROUP and (name == MULTI or (name or "").startswith(ELEMENT)):
            _multi_row(row, base, name, self._open_call, self.calls, self.counts)
        elif group == RPC_GROUP and name in RPC_COUNTED:
            self.counts[RPC_COUNTED[name]] += 1
            self.rpcs.append({**base, "rpc": name})
        else:
            self.counts["map targeting unrecognised rows"] += 1

    def _add_recovered(self, row: dict, ordinal: int, base: dict) -> None:
        self.counts["unresolved map targeting RPC payloads"] += 1
        record = observation(row, ordinal, *self.recovery)
        self.windows.append(record)
        _recover(record, base, self.recovered, self.rpcs, self.counts)

    def _add_unnamed(self, row: dict, base: dict) -> None:
        name = row["field_name"]
        if name == UNRESOLVED_PAYLOAD:
            self.counts["unresolved map targeting RPC payloads"] += 1
        elif name is None and row["handle"] == CURSOR_HANDLE and row["bit_count"] == VECTOR_WIDTH:
            self.counts["cursor rows from an unnamed group"] += 1
            self._add_cursor(row, base, "unnamed group", None)
        else:
            self.counts["unnamed group rows not read"] += 1

    def _add_cursor(self, row: dict, base: dict, source: str, value_str: str | None) -> None:
        self.counts["cursor rows"] += 1
        check_typed_column(row, "value_str" if source == "named" else None, "invalid cursor projection")
        value = _vector(value_str, row["raw_bits"], row["bit_count"], self.counts)
        self.counts["cursor rows without a usable vector"] += value is None
        self.cursor.append({**base, "source": source, **_point(value)})

    def _add_single(self, row: dict, base: dict) -> None:
        self.counts["single click rows"] += 1
        key = (base["actor_net_guid"], base["component_net_guid"], base["packet_id"],
               base["time_ms"], row["channel_index"])
        self.counts["single click rows sharing a packet"] += key in self._shared_singles
        self._shared_singles.add(key)
        check_typed_column(row, "value_str", "invalid single click projection")
        value = _vector(row["value_str"], row["raw_bits"], row["bit_count"], self.counts)
        self.counts["single click rows without a usable vector"] += value is None
        source = "unreadable" if value is None else "raw bits" if row["value_str"] is None else "typed row"
        self.singles.append({**base, "kind": "single", "locations": [_point(value)], "locations_source": source})


def _read_records(export: Path, counts: Counter, recover: bool, pending: tuple) -> _Records:
    recovery = None
    if recover:
        schema = schema_for(export)
        guids, classes = registries(export, False)
        recovery = (schema, guids[None], classes[None])
    records = _Records(counts, recovery)
    path = export / "fields.parquet"
    rows = (pending[1].dict_rows(path) if pending else
            iter_selected(path, _columns(recover), partial(_mask, recover=recover), require_columns=True))
    with closing(rows):
        for ordinal, row in rows:
            records.add(ordinal, row)
    return records


def _subjects_by_body(export: Path, manifest: dict, pending: tuple) -> dict:
    if not pending:
        return load_player_bodies(export, manifest).subjects
    with closing(pending[0].dict_rows(export / "fields.parquet")) as rows:
        return player_bodies(manifest, [row for _, row in rows]).subjects


def _owner_histories(owner_writes: dict) -> dict:
    """{actor: (positions, owners)} in packet then file order."""
    histories = {}
    for actor, writes in owner_writes.items():
        ordered = sorted(writes, key=lambda x: x[0])
        histories[actor] = ([p for p, _ in ordered], [o for _, o in ordered])
    return histories


def _place(record: dict, actors: dict, histories: dict, bodies: dict, rounds: tuple,
           counts: Counter) -> None:
    """Add the round, ability, owner and subject as of the record's packet."""
    starts, round_numbers = rounds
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


def _document(manifest: dict, subjects: list, cursor: list, clicks: list, rpcs: list,
              counts: Counter) -> dict:
    summary = {"cursor_samples": len(cursor), "click_events": len(clicks),
               "click_locations": sum(len(c["locations"]) for c in clicks),
               "clicks_by_kind": dict(sorted(Counter(c["kind"] for c in clicks).items())),
               "clicks_by_ability": dict(sorted(Counter(c["ability"] or "null" for c in clicks).items()))}
    return {"schema_version": SCHEMA_VERSION, "build": manifest.get("replay_build"),
            "players": _players(subjects, cursor, clicks, rpcs), "cursor_samples": cursor,
            "clicks": clicks, "summary": summary, "counts": closed_counts(counts, COUNT_KEYS)}


def _build(export: Path, *, recover_unresolved=False, include_ordinals=False,
           pending=()) -> dict:
    manifest = load_manifest(export)
    counts = Counter(dict.fromkeys(COUNT_KEYS, 0))
    bodies = _subjects_by_body(export, manifest, pending)
    subjects = sorted({p["subject"] for p in manifest.get("players", ()) if p.get("subject")})
    rounds = read_round_starts(export)
    found = _read_records(export, counts, recover_unresolved, pending)
    cursor, rpcs = found.cursor, found.rpcs
    clicks = found.singles
    clicks.extend(_finish_call(call, counts) for call in found.calls)
    clicks.extend(found.recovered)
    actors = _classes(export, {r["actor_net_guid"] for r in (*cursor, *clicks, *rpcs)}, counts)
    histories = _owner_histories(found.owner_writes)
    for records in (cursor, clicks, rpcs):
        records.sort(key=lambda r: (r["time_ms"], r["packet_id"], r["actor_net_guid"], r["_order"]))
        for record in records:
            _place(record, actors, histories, bodies, rounds, counts)
            ordinal = record.pop("_order")
            if include_ordinals:
                record["source_row_ordinal"] = ordinal
    doc = _document(manifest, subjects, cursor, clicks, rpcs, counts)
    if recover_unresolved:
        decoded = sum(w["call"] is not None for w in found.windows)
        doc.update(schema_version=2, recovery={
            "windows": found.windows, "decoded": decoded,
            "rejected": len(found.windows) - decoded, "clicks": len(found.recovered)})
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
        try:
            index, tail = indexed_member(name, MULTI)
        except InputError:
            tail = None
        if tail != "WorldLocation":
            counts["map targeting unrecognised rows"] += 1
            return
    check_typed_column(row, None if is_window else "value_str", "invalid multi click projection")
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
    """({index: (x, y, z) or None}, how many were read from raw bits) of a multi-click
    window, or (None, 0) if it does not decode exactly. The raw reads are not
    counted here: child rows, when present, are what gets published."""
    read = Counter()
    try:
        _, changed, leaves = parse_array(*window, allowed={MULTI_ELEMENT_HANDLE}, canonical=True)
        if len(leaves) != changed or any(width != VECTOR_WIDTH for _, _, width, _ in leaves):
            raise InputError("an element is not one 192-bit vector")
        points = {index: _vector(None, payload, width, read) for index, _, width, payload in leaves}
    except (InputError, TypeError):
        counts["multi click windows that did not decode"] += 1
        return None, 0
    raw_reads = read.pop("vector rows read from raw bits", 0)
    counts.update(read)
    return points, raw_reads


def _finish_call(call, counts) -> dict:
    children, window = call.pop("children"), call.pop("window")
    decoded, raw_reads = _window_locations(window, counts) if window is not None else (None, 0)
    if children and decoded is not None:
        agree = children.keys() == decoded.keys() and all(
            point is not None and decoded[i] is not None and all(map(same_number, point, decoded[i]))
            for i, point in children.items())
        counts["multi click calls with child rows and a window (agreeing)" if agree else
               "multi click calls with child rows and a window (disagreeing)"] += 1
        source = "child rows and window agree" if agree else "child rows (window disagrees)"
        locations = children
    elif children:
        counts["multi click calls read from child rows only"] += 1
        source, locations = "child rows only", children
    elif decoded is not None:
        counts["multi click calls read from the window only"] += 1
        counts["vector rows read from raw bits"] += raw_reads
        source, locations = "window only", decoded
    else:
        source, locations = "unreadable", {}
    counts["multi click elements without a usable vector"] += sum(v is None for v in locations.values())
    return {**call, "locations": [_point(locations[i]) for i in sorted(locations)],
            "locations_source": source}


def _classes(export, guids, counts) -> dict:
    names, conflicts = unique_names(selected_guid_names(export, guids, actors=True))
    counts["actors without an actors row"] = len(guids - names.keys())
    counts["actors with more than one class path"] = len(conflicts)
    return names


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
    sources = [Path(__file__).with_name(name) for name in source_files(__file__)]
    return run_json_cli(__doc__, extract, summarize, argv, sources=sources)


if __name__ == "__main__":
    raise SystemExit(main())
