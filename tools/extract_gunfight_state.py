#!/usr/bin/env python3
"""Derive gunfight_state.json from an export: per-equippable ammo, zoom and
state-machine writes, joined to the player who held the equippable.

Three components are read, each a sub-object of an equippable actor
(`actor_net_guid` is the equippable, `object_net_guid` the component):

* `AmmoComponent.AuthResourceAmount`: one component per resource, named by the
  component's own net_guids path (`MagazineAmmo`, `ReserveAmmo` on every
  measured build 13.01-13.11). Every write is kept with the amount it replaced;
  the first write of a component has no previous amount, so its delta is null,
  and so has the write after one that could not be read (counted).
  A write is not a shot or a reload: the extractor reports the direction and
  size of each change and never pairs a magazine rise with a reserve fall (no
  pairing within 30 packets held on 13.11).
* `ZoomMultiplierComponent`: Source/Target Fov, Fov1P and ZoomLevel,
  `TotalTransitionTimeDuration` and the two 2-bit enums `TransitionState` and
  `CooldownOption`. The exporter leaves both enums untyped, so each is read
  from its raw bits and kept as the integer on the wire; no enum name is
  invented. A member that is not on the wire is null, never 0.
* `EquippableStateMachineComponent`: `CurrentState` and `TransitionContext`
  (object references, named through net_guids), `AuthStartWorldTime` and the
  `ClientResetStateMachine` RPC (counted per player).

The holder is the equippable's own `Owner` as written at or before the row's
packet (the last write of that actor in file order; GUID 0 is unowned), joined
to a player through `player_identity.py`. A row whose owner is unwritten, null,
zero or not a player body is counted and kept with a null subject. An actor that
actors.parquet gives two class paths has a null class and name.

Same-packet writes are never overwritten: two writes of one ammo component in a
packet stay two records, and a zoom or state-machine member that repeats in a
(component, packet) opens a new record. Counted.
"""

from __future__ import annotations

import bisect
import math
import struct
from collections import Counter, defaultdict
from functools import partial
from pathlib import Path

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import load_manifest, run_json_cli
from equippable_table import EQUIPPABLE_BY_PATH
from export_scan import read_round_starts
from player_identity import load_player_bodies
from wire_bits import Bits, InputError, iter_selected, selected_guid_names, text_mask

SCHEMA_VERSION = 1
AMMO_GROUP = "/Script/ShooterGame.AmmoComponent"
ZOOM_GROUP = "/Script/ShooterGame.ZoomMultiplierComponent"
STATE_GROUP = "/Script/ShooterGame.EquippableStateMachineComponent"
STATE_RPC_GROUP = STATE_GROUP + "_ClassNetCache"
AMMO_FIELD = "AuthResourceAmount"
RESET_RPC = "ClientResetStateMachine"
ZOOM_FLOATS = {"SourceFov": "source_fov", "SourceFov1P": "source_fov_1p", "TargetFov": "target_fov",
               "TargetFov1P": "target_fov_1p", "TotalTransitionTimeDuration": "total_transition_time"}
ZOOM_INTS = {"SourceZoomLevel": "source_zoom_level", "TargetZoomLevel": "target_zoom_level"}
#: The two 2-bit enums, untyped by the exporter: kept as the integer on the wire.
ZOOM_ENUMS = {"TransitionState": "transition_state", "CooldownOption": "cooldown_option"}
ZOOM_MEMBERS = {**ZOOM_FLOATS, **ZOOM_INTS, **ZOOM_ENUMS}
_ZOOM_FIELDS = tuple(ZOOM_MEMBERS.values())
_UNSET = object()
STATE_MEMBERS = {"CurrentState": "state_net_guid", "TransitionContext": "transition_context_net_guid",
                 "AuthStartWorldTime": "auth_start_world_time"}
STATE_FIELDS = tuple(STATE_MEMBERS.values())
_COLUMNS = ["time_ms", "packet_id", "actor_net_guid", "object_net_guid", "group_path", "field_name",
            "bit_count", "raw_bits", "value_i64", "value_f64"]
COUNT_KEYS = (
    "ammo rows", "ammo unrecognised members", "ammo rows without a usable value", "ammo integer rows read from raw bits",
    "ammo first writes", "ammo writes after an unreadable one", "ammo writes sharing a packet",
    "ammo writes that did not change the amount", "ammo decreases", "ammo increases",
    "ammo components without a resolvable name",
    "zoom rows", "zoom records", "zoom writes sharing a packet", "zoom unrecognised members",
    "zoom float rows read from raw bits", "zoom integer rows read from raw bits",
    "zoom enum rows read from raw bits", "zoom rows without a usable value",
    "state machine rows", "state machine records", "state machine writes sharing a packet",
    "state machine unrecognised members", "state machine float rows read from raw bits",
    "state machine object references read from raw bits",
    "state machine rows without a usable value", "state machine reset RPCs",
    "state machine rows of other RPCs", "records without an owner write",
    "records whose owner is null", "records whose owner is zero",
    "records whose owner is not a player body", "records before the first round",
    "equippable actors without an actors row", "equippable actors with more than one class path",
    "rows out of packet order",
)


def _finite_float(value):
    if not math.isfinite(value):
        raise InputError("non-finite float")
    return value


def _scalar(row, kind, counts, prefix):
    """The row's value: typed, else read from its raw bits (counted), else None.
    `kind` is "float" (32-bit float), "int" (32-bit signed), "enum" (the whole
    window as an unsigned integer) or "ref" (a packed object reference). A
    non-finite float is not a usable value and is never returned."""
    if kind in ("int", "enum", "ref") and row["value_i64"] is not None:
        return row["value_i64"]
    try:
        if kind == "float" and row["value_f64"] is not None:
            return _finite_float(row["value_f64"])
        width = row["bit_count"]
        bits = Bits(row["raw_bits"], width)
        if kind == "float" and width == 32:
            value = _finite_float(struct.unpack("<f", bits.take_bytes(32))[0])
        elif kind == "int" and width == 32:
            value = bits.i32()
        elif kind == "enum" and 0 < width <= 8:
            value = bits.read(width)
        elif kind == "ref":
            value = bits.packed()
            if bits.remaining():
                raise InputError("object reference did not fill its window")
        else:
            raise InputError("unreadable width")
    except (InputError, TypeError):
        counts[f"{prefix} rows without a usable value"] += 1
        return None
    counts[{"float": f"{prefix} float rows read from raw bits",
            "int": f"{prefix} integer rows read from raw bits",
            "enum": f"{prefix} enum rows read from raw bits",
            "ref": f"{prefix} object references read from raw bits"}[kind]] += 1
    return value


_GROUPS = pa.array([AMMO_GROUP, ZOOM_GROUP, STATE_GROUP, STATE_RPC_GROUP])


def _mask(batch):
    # A null field name (an unnamed handle) must not turn a test null and drop the row.
    is_owner = text_mask(batch, "field_name", pc.equal, "Owner")
    owner = pc.and_(pc.fill_null(is_owner, False), pc.is_null(batch.column("object_net_guid")))
    groups = text_mask(batch, "group_path", pc.is_in, _GROUPS)
    return pc.or_(owner, groups)


def _tally(values) -> dict:
    """{value: count} with text keys, numbers in numeric order and null last."""
    counter = Counter(values)
    return {("null" if key is None else str(key)): n for key, n in sorted(
        counter.items(), key=lambda kv: (kv[0] is None, not isinstance(kv[0], (int, float)),
                                         kv[0] if isinstance(kv[0], (int, float)) else str(kv[0])))}


def _label(name, path):
    return name or (path.rsplit("/", 1)[-1].rsplit(".", 1)[-1] if path else None)


class _Scan:
    """What the selected fields.parquet rows say, in file order."""

    def __init__(self):
        self.owner_writes = defaultdict(list)  # equippable -> [(packet_id, owner)]
        self.last_amount = {}  # (actor, component) -> last amount, None after an unreadable write
        self.ammo, self.zoom, self.state, self.resets = [], [], [], []
        self.open_zoom, self.open_state, self.ammo_packets = {}, {}, set()


def _add_ammo(scan: _Scan, ordinal: int, row: dict, counts: Counter) -> None:
    counts["ammo rows"] += 1
    if row["field_name"] != AMMO_FIELD:
        counts["ammo unrecognised members"] += 1
        return
    actor, component, packet = row["actor_net_guid"], row["object_net_guid"], row["packet_id"]
    key = (actor, component)
    amount = _scalar(row, "int", counts, "ammo")
    if amount is None:
        scan.last_amount[key] = None
        return
    seen = key in scan.last_amount
    previous = scan.last_amount.get(key)
    if (key, packet) in scan.ammo_packets:
        counts["ammo writes sharing a packet"] += 1
    scan.ammo_packets.add((key, packet))
    scan.last_amount[key] = amount
    if previous is None:
        counts["ammo writes after an unreadable one" if seen else "ammo first writes"] += 1
    elif amount == previous:
        counts["ammo writes that did not change the amount"] += 1
    else:
        counts["ammo decreases" if amount < previous else "ammo increases"] += 1
    scan.ammo.append({"_order": ordinal, "time_ms": row["time_ms"], "packet_id": packet,
                      "equippable_net_guid": actor, "component_net_guid": component,
                      "amount": amount, "previous_amount": previous,
                      "delta": None if previous is None else amount - previous})


def _add_zoom(scan: _Scan, ordinal: int, row: dict, counts: Counter) -> None:
    counts["zoom rows"] += 1
    name = row["field_name"]
    if name not in ZOOM_MEMBERS:
        counts["zoom unrecognised members"] += 1
        return
    kind = "float" if name in ZOOM_FLOATS else "enum" if name in ZOOM_ENUMS else "int"
    value = _scalar(row, kind, counts, "zoom")
    _add_member(scan.open_zoom, scan.zoom, ZOOM_MEMBERS[name], value, row, ordinal, counts,
                "zoom writes sharing a packet", _ZOOM_FIELDS)


def _add_state(scan: _Scan, ordinal: int, row: dict, counts: Counter) -> None:
    counts["state machine rows"] += 1
    name = row["field_name"]
    if name not in STATE_MEMBERS:
        counts["state machine unrecognised members"] += 1
        return
    value = _scalar(row, "float" if name == "AuthStartWorldTime" else "ref", counts, "state machine")
    _add_member(scan.open_state, scan.state, STATE_MEMBERS[name], value, row, ordinal, counts,
                "state machine writes sharing a packet", STATE_FIELDS)


def _scan(export: Path, counts: Counter) -> _Scan:
    scan, last_packet = _Scan(), -1
    for ordinal, row in iter_selected(export / "fields.parquet", _COLUMNS, _mask, batch_size=16384):
        packet, name, group = row["packet_id"], row["field_name"], row["group_path"]
        if packet < last_packet:
            counts["rows out of packet order"] += 1
        last_packet = max(last_packet, packet)
        if name == "Owner":
            scan.owner_writes[row["actor_net_guid"]].append((packet, row["value_i64"]))
        elif group == AMMO_GROUP:
            _add_ammo(scan, ordinal, row, counts)
        elif group == STATE_RPC_GROUP:
            if name != RESET_RPC:
                counts["state machine rows of other RPCs"] += 1
                continue
            counts["state machine reset RPCs"] += 1
            scan.resets.append((packet, row["actor_net_guid"]))
        elif group == ZOOM_GROUP:
            _add_zoom(scan, ordinal, row, counts)
        else:
            _add_state(scan, ordinal, row, counts)
    for records, fields in ((scan.zoom, _ZOOM_FIELDS), (scan.state, STATE_FIELDS)):
        for record in records:
            for field in fields:
                if record[field] is _UNSET:
                    record[field] = None
    counts["zoom records"], counts["state machine records"] = len(scan.zoom), len(scan.state)
    return scan


def _name_records(export: Path, scan: _Scan, counts: Counter) -> dict:
    """Set each record's component and state names; returns {equippable: class path}."""
    guids = {r["equippable_net_guid"] for records in (scan.ammo, scan.zoom, scan.state) for r in records}
    actors = _equippable_classes(export, guids, {a for _, a in scan.resets}, counts)
    wanted = {r["component_net_guid"] for r in scan.ammo}
    wanted.update(r.get(k) for r in scan.state for k in ("state_net_guid", "transition_context_net_guid"))
    names = _guid_names(export, {g for g in wanted if g})
    for record in scan.ammo:
        record["resource"] = names.get(record["component_net_guid"])
    counts["ammo components without a resolvable name"] = len({
        r["component_net_guid"] for r in scan.ammo if r["resource"] is None})
    for record in scan.state:
        for guid, label in (("state_net_guid", "state"),
                            ("transition_context_net_guid", "transition_context")):
            record[label] = names.get(record.get(guid)) if record.get(guid) else None
    return actors


def _holder(histories: dict, bodies: dict, actor: int, packet: int, counts: Counter) -> tuple:
    """`(owner GUID, subject)` of an equippable as written at or before `packet`;
    either is None when unknown, and why is counted."""
    packets, owners = histories.get(actor, ((), ()))
    at = bisect.bisect_right(packets, packet) - 1
    if at < 0:
        counts["records without an owner write"] += 1
        return None, None
    owner = owners[at]
    if owner is None:
        counts["records whose owner is null"] += 1
        return None, None
    if owner == 0:
        counts["records whose owner is zero"] += 1
        return None, None
    subject = bodies.get(owner)
    counts["records whose owner is not a player body"] += subject is None
    return owner, subject


def _place(record: dict, actors: dict, holder, rounds: tuple, counts: Counter) -> None:
    actor = record["equippable_net_guid"]
    path = actors.get(actor)
    hit = EQUIPPABLE_BY_PATH.get(path)
    owner, subject = holder(actor, record["packet_id"], counts)
    starts, round_numbers = rounds
    index = bisect.bisect_right(starts, record["time_ms"]) - 1
    if index < 0:
        counts["records before the first round"] += 1
    record.update(round_number=round_numbers[index] if index >= 0 else None,
                  equippable_class_path=path, equippable_name=hit[0] if hit else None,
                  owner_net_guid=owner, subject=subject)
    record.pop("_order", None)


def _order(record):
    return (record["time_ms"], record["packet_id"], record["equippable_net_guid"],
            record["component_net_guid"] or 0, record["_order"])


def _summary(players: int, ammo: list, zoom: list, state: list) -> dict:
    return {"players": players, "ammo_writes": len(ammo), "zoom_records": len(zoom),
            "state_records": len(state),
            "ammo_resources": _tally(r["resource"] for r in ammo),
            "zoom_transition_states": _tally(r.get("transition_state") for r in zoom),
            "zoom_cooldown_options": _tally(r.get("cooldown_option") for r in zoom),
            "zoom_target_zoom_levels": _tally(r.get("target_zoom_level") for r in zoom),
            "states": _tally(r["state"] for r in state)}


def build(export: Path) -> dict:
    manifest = load_manifest(export)
    counts = Counter(dict.fromkeys(COUNT_KEYS, 0))
    bodies = load_player_bodies(export, manifest).subjects
    subjects = sorted({p["subject"] for p in manifest.get("players", ()) if p.get("subject")})
    rounds = read_round_starts(export)
    scan = _scan(export, counts)
    actors = _name_records(export, scan, counts)
    histories = {}
    for actor, writes in scan.owner_writes.items():
        ordered = sorted(writes, key=lambda x: x[0])
        histories[actor] = ([p for p, _ in ordered], [o for _, o in ordered])
    holder = partial(_holder, histories, bodies)
    records = scan.ammo, scan.zoom, scan.state
    for items in records:
        items.sort(key=_order)
        for record in items:
            _place(record, actors, holder, rounds, counts)
    players = _players(subjects, records, scan.resets, holder, counts)
    stray = sorted(set(counts) - set(COUNT_KEYS))
    if stray:  # a counter the summary would never print
        raise ValueError(f"counters missing from COUNT_KEYS: {stray}")
    return {"schema_version": SCHEMA_VERSION, "build": manifest.get("replay_build"),
            "players": players, "ammo": scan.ammo, "zoom": scan.zoom, "state_transitions": scan.state,
            "summary": _summary(len(subjects), *records), "counts": {key: counts[key] for key in COUNT_KEYS}}


def _add_member(open_records, out, member, value, row, ordinal, counts, shared_counter, fields):
    """Add one member to the open record of (actor, component, packet); a repeated
    member opens a new record rather than overwriting the earlier write."""
    key = (row["actor_net_guid"], row["object_net_guid"], row["packet_id"])
    record = open_records.get(key)
    if record is None or record.get(member) is not _UNSET:
        if record is not None:
            counts[shared_counter] += 1
        record = dict.fromkeys(fields, _UNSET)
        record["_order"] = ordinal
        record["time_ms"] = row["time_ms"]
        record["packet_id"] = row["packet_id"]
        record["equippable_net_guid"] = key[0]
        record["component_net_guid"] = key[1]
        open_records[key] = record
        out.append(record)
    record[member] = value


def _equippable_classes(export, guids, reset_guids, counts) -> dict:
    seen = defaultdict(set)
    for guid, path in selected_guid_names(export, guids | reset_guids, actors=True):
        if path is not None:
            seen[guid].add(path)
    counts["equippable actors without an actors row"] = len((guids | reset_guids) - set(seen))
    counts["equippable actors with more than one class path"] = sum(len(p) > 1 for p in seen.values())
    return {guid: next(iter(paths)) for guid, paths in seen.items() if len(paths) == 1}


def _guid_names(export, guids) -> dict:
    if not guids:
        return {}
    names = {}
    for guid, path in selected_guid_names(export, guids):
        names.setdefault(guid, path)
    return names


def _blank_player() -> dict:
    return {"ammo_writes": 0, "ammo": {}, "zoom_records": 0, "zoom_transition_states": Counter(),
            "zoom_cooldown_options": Counter(), "zoom_target_zoom_levels": Counter(),
            "state_records": 0, "states": Counter(), "state_machine_resets": 0,
            "equippables": Counter()}


def _add_player_ammo(entry: dict, record: dict) -> None:
    entry["ammo_writes"] += 1
    entry["equippables"][_label(record["equippable_name"], record["equippable_class_path"])] += 1
    resource = entry["ammo"].setdefault(record["resource"] or "unresolved", {
        "writes": 0, "decreases": 0, "decreased_by": 0, "increases": 0, "increased_by": 0})
    resource["writes"] += 1
    delta = record["delta"]
    if delta:
        resource["decreases" if delta < 0 else "increases"] += 1
        resource["decreased_by" if delta < 0 else "increased_by"] += abs(delta)


def _players(subjects, records, resets, holder, counts) -> list:
    """One row per subject, and one for the records no subject held."""
    ammo, zoom, state = records
    table = defaultdict(_blank_player, {subject: _blank_player() for subject in [*subjects, None]})
    for record in ammo:
        _add_player_ammo(table[record["subject"]], record)
    for record in zoom:
        entry = table[record["subject"]]
        entry["zoom_records"] += 1
        for key in ("transition_state", "cooldown_option", "target_zoom_level"):
            entry[f"zoom_{key}s"][record[key]] += 1
    for record in state:
        entry = table[record["subject"]]
        entry["state_records"] += 1
        entry["states"][record["state"]] += 1
    for packet, actor in resets:
        table[holder(actor, packet, counts)[1]]["state_machine_resets"] += 1
    rows = []
    for subject, entry in table.items():
        if subject is None and not any((entry["ammo_writes"], entry["zoom_records"],
                                        entry["state_records"], entry["state_machine_resets"])):
            continue
        for key in ("zoom_transition_states", "zoom_cooldown_options", "zoom_target_zoom_levels",
                    "states", "equippables"):
            entry[key] = _tally(entry[key].elements())
        rows.append({"subject": subject, **entry})
    rows.sort(key=lambda r: (r["subject"] is None, r["subject"] or ""))
    return rows


def summarize(document: dict, out: Path):
    s = document["summary"]
    yield (f"{s['ammo_writes']} ammo write(s), {s['zoom_records']} zoom record(s), "
           f"{s['state_records']} state transition(s) for {s['players']} player(s)")
    for key, value in document["counts"].items():
        yield f"  {key}: {value}"
    yield f"  ammo writes by resource: {s['ammo_resources']}"
    yield f"  zoom TransitionState (raw): {s['zoom_transition_states']}"
    yield f"  zoom CooldownOption (raw): {s['zoom_cooldown_options']}"
    for name, rows, columns in (("ammo", document["ammo"], ("subject", "resource", "delta")),
                                ("zoom", document["zoom"], ("subject", "target_fov", "transition_state")),
                                ("state", document["state_transitions"], ("subject", "state"))):
        yield f"  non-null {name}: " + ", ".join(
            f"{c} {sum(r[c] is not None for r in rows)}/{len(rows)}" for c in columns)
    yield f"wrote {out}"


def main(argv=None) -> int:
    return run_json_cli(__doc__, build, summarize, argv, sources=[Path(__file__)])


if __name__ == "__main__":
    raise SystemExit(main())
