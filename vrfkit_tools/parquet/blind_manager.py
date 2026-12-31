"""Decode ActiveBlinds and track membership by blind id through sparse slot changes."""
from __future__ import annotations

import math
from dataclasses import dataclass
from operator import itemgetter

from ..wire import (GROUP_COORDINATES, MAX_ELEMENTS, ExactBits, WireError, field_scope, same_array_source,
                    same_coordinates, valid_window)
from . import continuous_effects as fx
from .export_scan import RELEASE_PREFIX, SAMPLED_12_10_TO_13_00, SAMPLED_26
from .inventory_slots import reference
from .movement_evidence import Position, snapshot_evidence
from .parameters import scalar, small
from .replication_schema import Declarations
from .respawns import typed
from .table_delta import check_json, edits_value
from .validate_ability_array_evidence import BLINDS, BLIND_FIELDS, blind_value, measured_blind, shape_issue

GROUP, ARRAY, _ = BLINDS
COMPONENT = "BlindManagerComponent"
LONGEST = "LongestActiveBlindDuration"
MEMBERS = {**BLIND_FIELDS, 13: (LONGEST, 3668710569)}
HANDLES = {MEMBERS[h][0]: h for h in range(3, 12)}
KEY = itemgetter("actor_net_guid", "object_net_guid", "channel_index")
CURRENT = RELEASE_PREFIX + "13.11"


def window(i, row):
    return dict(physical_row_ordinal=i, **{k: row.get(k) for k in (
        "checkpoint_index", *GROUP_COORDINATES, "field_name", "handle", "compatible_checksum", "bit_count")})


def _member(name, raw, width, indexed):
    position = HANDLES[name]
    row = dict(raw_bits=raw, bit_count=width, value_str=None)
    if position == 5:
        return "value_str", fx.source_identifier(row, indexed)
    if position in (3, 4):
        result = "value_i64", scalar(row, "I" if position == 3 else "q")
    elif position in (6, 7):
        result = "value_bool", small(row, 1, boolean=True)
    elif position in (8, 9):
        result = "value_f64", scalar(row, "f")
    else:
        result = "value_i64", reference(raw, width)
        if position == 10 and width != 16:
            raise WireError("blind_config")
        if position == 11 and width not in (8, 16, 24):
            raise WireError("blind_causer")
    measured_blind(position, result[1])
    return result


def _child(rows, parent, j, name, h, raw, width, column, value):
    i, row = next(rows, (None, None))
    if not row:
        raise WireError("blind_missing_child")
    if (not same_array_source(row, parent) or row["field_name"] != f"{ARRAY}[{j}].{name}" or row["handle"] != h
            or row["compatible_checksum"] is not None or not valid_window(row["raw_bits"], row["bit_count"], width)
            or row["raw_bits"] != raw):
        raise WireError("blind_child")
    typed(row, column)
    if row[column] != value:
        raise WireError("blind_child_value")
    return i


class Decoder:
    def __init__(self, build, decl, registry, actors, scope):
        self.registry, self.actors, self.scope = registry, actors, scope
        self.slots = MEMBERS.copy()
        if build in fx.SOURCE_FIRST:
            self.slots[4], self.slots[5] = self.slots[5], self.slots[4]
        self.indexed = build in fx.INDEXED
        self.valid = (build in SAMPLED_26 and decl.members.get(GROUP) == self.slots
                      and decl.slots.get(GROUP) == (15 if scope is not None else None))

    def _component(self, row, h):
        guid, obj = row["actor_net_guid"], row["object_net_guid"]
        if obj and obj == guid:
            raise WireError("blind_component")
        if (not self.valid or not field_scope(row, self.scope) or not same_coordinates(row, row)
                or row["group_path"] != GROUP or h != row["handle"]
                or self.slots[h] != (row["field_name"], row["compatible_checksum"])):
            raise WireError("blind_declaration")
        if (not self.actors.on_channel(row) or guid & 1 or not obj or obj & 1
                or self.registry.get(obj) != (COMPONENT, guid)):
            raise WireError("blind_component")

    def duration(self, row):
        self._component(row, 13)
        typed(row, "value_f64")
        seconds = scalar(row, "f")
        if seconds < 0:
            raise WireError("blind_longest")
        return seconds

    def array(self, run):
        if not run or any(i != j for j, (i, _) in enumerate(run, run[0][0])):
            raise WireError("blind_sequence")
        parent = run[-1][1]
        self._component(parent, 2)
        bits = ExactBits(parent["raw_bits"], parent["bit_count"])
        bits.check_padding("blind_padding")
        length = bits.packed()
        if length > MAX_ELEMENTS:
            raise WireError("blind_size")
        writes, children = {}, iter(run[:-1])
        while encoded := bits.packed():
            index = encoded - 1
            if index >= length or writes and index <= next(reversed(writes)):
                raise WireError("blind_index")
            fields = writes[index] = {}
            last = 2
            while code := bits.packed():
                h = code - 1
                if not last < h <= 11:
                    raise WireError("blind_member")
                last, name = h, self.slots[h][0]
                width = bits.packed()
                if not 1 <= width <= 297:
                    raise WireError("blind_width")
                start = bits.pos
                raw = bits.take_bytes(width)
                column, value = _member(name, raw, width, self.indexed)
                source = None
                if not self.indexed or len(run) > 1:
                    source = _child(children, parent, index, name, h, raw, width, column, value)
                fields[name] = dict(value=value, start_bit=start, bit_count=width, handle=h, row_ordinal=source)
            if not fields:
                raise WireError("blind_empty_item")
        if next(children, None) is not None:
            raise WireError("blind_extra_child")
        extra = not writes and bits.remaining() == 8
        if extra and bits.read(8):
            raise WireError("blind_trailer")
        bits.finish()

        def companion():
            return edits_value(length, (
                (index, cell["handle"], name, blind_value(name, cell["bit_count"], cell["value"]))
                for index, fields in writes.items() for name, cell in fields.items()
            ))

        check_json(parent, companion, "report_columns")
        return dict(size=length, writes=writes, extra_zero=extra)


def _handoff(before, length, patch, values, refresh):
    if length != 1 or len(before) != 1:
        return False
    prev = before[0]["values"]
    if prev["EffectID"] == values["EffectID"] or not values["CausingActor"]:
        return False
    elapsed = (values["StartNetMovementTime"] - prev["StartNetMovementTime"]) * 128
    expires = math.ceil(prev["InitialDuration"] * 128)
    required = {"BlindId", "EffectID", "StartNetMovementTime"}
    if refresh and patch.keys() == required | {"InitialDuration"}:
        return elapsed > 0 and elapsed + 1 == expires and values["InitialDuration"] > prev["InitialDuration"]
    names = required | {"CausingActor"}
    return (patch.keys() in (names, names | {"BlindConfig", "InitialDuration"})
            and values["CausingActor"] != prev["CausingActor"] and elapsed == expires)


def _transition(before, delta, i, refresh):
    old = {r["values"]["BlindId"]: r for r in before}
    ids, effects, items = set(), set(), []
    for j in range(delta["size"]):
        patch = delta["writes"].get(j, {})
        prior = before[j] if j < len(before) else {}
        values = {**prior.get("values", {}), **{key: cell["value"] for key, cell in patch.items()}}
        if values.keys() != HANDLES.keys():
            raise WireError("blind_incomplete")
        origins = {**prior.get("origins", {}), **dict.fromkeys(patch, i)}
        n, effect = values["BlindId"], values["EffectID"]
        if n in ids or effect in effects:
            raise WireError("blind_duplicate")
        ids.add(n)
        effects.add(effect)
        prev = old.pop(n, None)
        item = dict(index=j, values=values, origins=origins, kind="first", previous_index=None)
        if prev:
            changed = {k for k in values if values[k] != prev["values"][k]}
            if changed and (changed != {"CausingActor"} or values["CausingActor"]):
                raise WireError("blind_identity_changed")
            item.update(kind="moved" if j != prev["index"] else "retained",
                        previous_index=prev["index"], entry_index=prev["entry_index"])
        elif patch.keys() != HANDLES.keys() and not _handoff(before, delta["size"], patch, values, refresh):
            raise WireError("blind_partial_new")
        items.append(item)
    return items, [v["entry_index"] for v in old.values()]


class History:
    def __init__(self):
        self.entries, self.seen, self.active = [], set(), {}

    def reject(self, i, row):
        _, items = self.active.pop(KEY(row), (None, ()))
        for r in items:
            self.entries[r["entry_index"]]["invalidated_at"] = i

    def apply(self, i, row, delta, refresh):
        key = KEY(row)
        previous, before = self.active.get(key, (None, ()))
        point = Position.read(i, row)
        if previous and (not point.follows(previous) or i == previous.row):
            raise WireError("blind_order")
        items, gone = _transition(before, delta, i, refresh)
        if any(r["kind"] == "first" and (key, r["values"]["BlindId"]) in self.seen for r in items):
            raise WireError("blind_reappeared")
        boundary = dict(parent_row_ordinal=i, **point.clock())
        for index in gone:
            self.entries[index]["end"] = boundary
        for item in items:
            if item["kind"] == "first":
                self.seen.add((key, item["values"]["BlindId"]))
                item["entry_index"] = len(self.entries)
                self.entries.append(dict(checkpoint_index=row.get("checkpoint_index"), entry_index=item["entry_index"],
                                         values=item["values"].copy(), first_parent_ordinal=i, first_index=item["index"],
                                         inherited={k: origin for k, origin in item["origins"].items() if origin != i},
                                         moves=0, end=None, invalidated_at=None, causer_clear=None,
                                         **{k: row[k] for k in GROUP_COORDINATES}))
            record = self.entries[item["entry_index"]]
            if record["values"]["CausingActor"] and not item["values"]["CausingActor"] and not record["causer_clear"]:
                record["causer_clear"] = boundary
            record.update(last_parent_ordinal=i, last_index=item["index"], moves=record["moves"] + (item["kind"] == "moved"))
        self.active[key] = point, items
        longest = max((r["values"]["InitialDuration"] for r in items), default=0.0)
        latest = max((r["values"] for r in items), key=lambda v: v["StartNetMovementTime"] + v["InitialDuration"], default=None)
        return dict(items=items, departures=gone, max_initial=longest, latest_expiry_initial=latest["InitialDuration"] if latest else 0.0)


def comparison(snapshot, entries):
    ms, matches = snapshot["time_ms"], []
    for record in entries:
        if (record["actor_net_guid"] != snapshot["actor_net_guid"] or record["object_net_guid"] != snapshot["object_net_guid"]
                or record["invalidated_at"] is not None or ms < record["time_ms"]
                or record["end"] and ms >= record["end"]["time_ms"]):
            continue
        clear, cause = record.get("causer_clear"), snapshot["values"]["CausingActor"]
        if clear and ms >= clear["time_ms"] and cause:
            continue
        changed = {k for k in HANDLES if record["values"][k] != snapshot["values"][k]}
        if not changed or changed == {"CausingActor"} and not cause:
            matches.append(dict(entry_index=record["entry_index"], causer_cleared=bool(changed)))
    return matches[0] if len(matches) == 1 else None


@dataclass(slots=True)
class Population:
    writes: list[dict]
    entries: list[dict]


def _runs(rows):
    batch = []
    for i, row in rows:
        duration = row["field_name"] == LONGEST or row["handle"] == 13
        if batch and (duration or batch[-1][0] + 1 != i
                      or row.get("checkpoint_index") != batch[-1][1].get("checkpoint_index")):
            yield "array", batch
            batch = []
        if duration:
            yield "longest", [(i, row)]
        else:
            batch.append((i, row))
            if row["field_name"] == ARRAY:
                yield "array", batch
                batch = []
    if batch:
        yield "array", batch


def _duration(writes):
    prior = {}
    for n, row in enumerate(writes):
        key = row["checkpoint_index"], KEY(row)
        if row["kind"] == "longest":
            prior[key] = row
        elif row["status"] != "decoded":
            prior.pop(key, None)
        else:
            next_row = writes[n + 1] if n + 1 < len(writes) else None
            adjacent = bool(next_row and next_row["kind"] == "longest"
                            and row["last_row_ordinal"] + 1 == next_row["first_row_ordinal"]
                            and all(next_row[k] == row[k] for k in ("checkpoint_index", *GROUP_COORDINATES)))
            projected = next_row if adjacent else prior.get(key)
            if projected and (projected["status"] != "decoded" or projected["packet_id"] > row["packet_id"]
                              or projected["time_ms"] > row["time_ms"]):
                projected = None
            value = projected and projected["value"]
            row["duration"] = dict(adjacent=adjacent, row_ordinal=projected and projected["last_row_ordinal"],
                                   value=value, max_equal=value == row["state"]["max_initial"] if projected else None,
                                   expiry_equal=value == row["state"]["latest_expiry_initial"] if projected else None)


def _read(rows, build, scopes, registries, actors, refresh=()):
    from .blind_assets import resolve

    writes, decoders, histories = [], {}, {}
    for kind, run in _runs(rows):
        i, parent = run[-1]
        scope = parent.get("checkpoint_index")
        update = dict(kind=kind, checkpoint_index=scope, first_row_ordinal=run[0][0], last_row_ordinal=i,
                      windows=[window(*r) for r in run], **{k: parent[k] for k in GROUP_COORDINATES})
        writes.append(update)
        try:
            if scope not in decoders:
                if not all(scope in source for source in (scopes, registries, actors)):
                    raise WireError("blind_scope")
                decoders[scope] = Decoder(build, scopes[scope], registries[scope], actors[scope], scope)
                histories[scope] = History()
            if kind == "array":
                delta = update["delta"] = decoders[scope].array(run)
                issue = shape_issue(delta["size"], delta["writes"], delta["extra_zero"], build=build)
                update["array_shape"] = issue or "measured"
                if issue:
                    raise WireError(issue)
                update["state"] = histories[scope].apply(i, parent, delta, scope is None and build == CURRENT and i in refresh)
            else:
                update["value"] = decoders[scope].duration(parent)
            update.update(status="decoded", raw_bits_hex=parent["raw_bits"].hex())
        except WireError as exc:
            update["status"] = str(exc)
            if kind == "array" and scope in histories:
                for _, row in run:
                    histories[scope].reject(i, row)
    _duration(writes)
    entries = []
    for scope, history in histories.items():
        for item in history.entries:
            try:
                rule = resolve(registries[scope], item["values"]["BlindConfig"])
                item.update(status="decoded", config_path=rule.config[0], config_package=rule.config[1])
            except WireError as exc:
                item.update(status=str(exc), config_path=None, config_package=None)
            entries.append(item)
    return Population(writes, entries)


def population(source, roster, *, checkpoint=False, rows=None):
    if rows is None:
        rows = source.fields([LONGEST], prefixes=[ARRAY], groups=[GROUP], checkpoint=checkpoint)
    if checkpoint:
        rows = list(rows)
        if not rows:
            return Population([], [])
        scope = snapshot_evidence(source.root, source.info, {GROUP}, rows)
        return _read(rows, source.build, *scope)
    scope = {None: Declarations(roster.declared, {})}, {None: roster.registry}, {None: roster.actors}
    if source.build != CURRENT:
        return _read(rows, source.build, *scope)
    selected = list(rows)
    original = _read(selected, source.build, *scope)
    proposals = {r["last_row_ordinal"] for r in original.writes if r["status"] == "blind_partial_new"}
    if not proposals:
        return original
    from .blind_effects import confirmed_refreshes
    revised = _read(selected, source.build, *scope, refresh=proposals)
    confirmed = confirmed_refreshes(source, roster, revised)
    if not confirmed:
        return original
    return revised if confirmed == proposals else _read(selected, source.build, *scope, refresh=confirmed)
