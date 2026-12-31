"""Sparse cast arrays for exports where complete raw initialization is optional.

Unlike the strict ability resource decoder, these records can carry partial
identities. Parent windows bound the state even when projections are absent.
"""
from __future__ import annotations

import math
import re
import struct
from collections import defaultdict
from dataclasses import dataclass, field
from functools import lru_cache

from ..wire import (PROPERTY_SUFFIX, VALUE_COLUMNS, InputError, check_typed_column, is_u32,
                    parse_array, require_field_keys, valid_array_index, vector_double)
from .ability_history import CAST, EFFECT, TARGET
from .ability_updates import ARRAY, DECLARED, GROUP, nested_window
from .field_projection import check_array
from .replication_schema import resolved_members

INITIAL = {3: 328, 4: 8, 5: 32, 6: 8, 7: 32, 8: 192, 12: 32}
COLUMNS = ("time_ms", "packet_id", "actor_net_guid", "object_net_guid", "group_path",
           "field_name", "bit_count", "raw_bits", *VALUE_COLUMNS)
SHORT = "++Ares-Core+release-13.01"
PATH = re.compile(ARRAY + r"\[(\d+)\]\.(?:Effects\[(\d+)\]\.(?:AffectedTargetsArray\[(\d+)\]\.)?)?"
                 r"([A-Za-z]+)_\d+_[A-F0-9]{32}(?:\[(\d+)\])?")
SLOTS = [{PROPERTY_SUFFIX.sub("", DECLARED[h][0]): name for h, name in fields.items()}
         for fields in (CAST, EFFECT, TARGET)]
TYPES = {**dict.fromkeys(("Player", "LocalizedStat", "CastLocation"), "value_str"),
         **dict.fromkeys(("Value", "CastTime", "Time"), "value_f64"),
         **dict.fromkeys(("Slot", "Round", "RoundPhase", "Statistic", "DestroyedCount",
                          "AffectedPlayer"), "value_i64"), "EffectLocations": None}
UNKNOWN = "unrecognised member rows"
BAD_POINTS = "EffectLocations windows that did not decode"
DISAGREE = "EffectLocations element rows that disagree with their window"


@dataclass(frozen=True, slots=True)
class Layout:
    locations: int
    vector: int
    effects: int | None
    targets: int | None
    reset: bool


def layout(source):
    names, pairs = resolved_members(source.root, source.info, GROUP)
    if not names:
        return None
    if "net_field_export_groups" not in source.info or any(crc is None for _, crc in pairs.values()):
        raise InputError("missing ability statistics declarations or checksums")
    canonical = {h: (PROPERTY_SUFFIX.sub("", label), crc) for h, (label, crc) in DECLARED.items()}
    if source.info.get("replay_build") == SHORT:
        for last in (12, 17):
            if pairs == {h: v for h, v in canonical.items() if h <= last}:
                return Layout(9, 10, 13 if last == 17 else None, None, False)
    index = defaultdict(list)
    for h in sorted(names):
        index[names[h]].append(h)
    if (len(index["EffectLocations"]), len(index["Effects"]), len(index["AffectedTargetsArray"])) != (2, 1, 1):
        raise InputError("ambiguous ability array declaration")
    reset = all(pairs.get(h) == v for h, v in canonical.items() if h <= 13)
    return Layout(*index["EffectLocations"], index["Effects"][0], index["AffectedTargetsArray"][0], reset)


@lru_cache(maxsize=512)
def _address(name):
    match = PATH.fullmatch(name)
    if match is None:
        return None
    *parts, member, end = match.groups()
    if any(x is not None and not valid_array_index(x) for x in (*parts, end)):
        raise InputError("invalid cast index")
    return tuple(int(x) for x in parts if x is not None), member, None if end is None else int(end)


def _ensure(items, i, factory):
    items.extend(factory() for _ in range(i + 1 - len(items)))
    return items[i]


def _write(effects, indices, key, value):
    effect = _ensure(effects, indices[0], lambda: {"targets": []})
    dest = _ensure(effect["targets"], indices[1], dict) if len(indices) > 1 else effect
    dest[key] = value


@dataclass(slots=True)
class Cast:
    header: dict = field(default_factory=dict)
    effects: list = field(default_factory=list)
    locations: list = field(default_factory=list)
    writers: dict = field(default_factory=dict)

    def snapshot(self) -> Cast:
        """Detach the mutable lists and maps from subsequent sparse writes."""
        effects = [dict(effect, targets=[target.copy() for target in effect["targets"]])
                   for effect in self.effects]
        # Coordinates and writer identifiers are immutable tuples.
        return Cast(self.header.copy(), effects, self.locations.copy(), self.writers.copy())


class Component:
    def __init__(self, shape: Layout, counts):
        self.shape, self.counts = shape, counts
        self.items: list[Cast] = []
        self.fresh = defaultdict(list)
        self.updates = {}
        self.children = 0

    def _locations(self, index, row):
        counts = self.counts
        counts["EffectLocations windows"] += 1
        raw, size = row["raw_bits"], row["bit_count"]
        writes = set()
        self.updates[index] = raw, size, writes
        try:
            window, extra = nested_window(raw, size, {self.shape.vector})
            if len(window.leaves) != window.elements:
                raise InputError("missing vector")
        except InputError:
            if index < len(self.items):
                self.items[index].locations.clear()
            counts[BAD_POINTS] += 1
            return
        counts["EffectLocations windows with a spared empty trailer"] += extra
        points = _ensure(self.items, index, Cast).locations
        del points[window.capacity:]
        points.extend([None] * (window.capacity - len(points)))
        decoded = {}
        for leaf in window.leaves:
            point = struct.unpack("<3d", leaf.payload) if leaf.width == 192 else None
            if point is None or not all(map(math.isfinite, point)):
                for changed in window.leaves:
                    points[changed.index] = None
                counts[BAD_POINTS] += 1
                return
            decoded[leaf.index] = point
        writes.update(decoded)
        for j, point in decoded.items():
            points[j] = point

    def _verify_vector(self, index, element, row):
        check_typed_column(row, "value_str", "cast member projection")
        self.counts["EffectLocations element rows"] += 1
        points = self.items[index].locations if index < len(self.items) else []
        raw = row["raw_bits"]
        agrees = (element < len(points) and points[element] is not None
                  and raw == struct.pack("<3d", *points[element])
                  and vector_double(row.get("value_str"), raw, row["bit_count"])[1] == "typed")
        self.counts[DISAGREE] += not agrees

    def member(self, row):
        name = row["field_name"]
        if self.shape.targets is None and (".AffectedTargetsArray" in name or
                                           (self.shape.effects is None and ".Effects" in name)):
            raise InputError("undeclared child in short statistics layout")
        address = _address(name)
        if not address:
            self.counts[UNKNOWN] += 1
            return
        path, label, element = address
        index = path[0]
        vector = label == "EffectLocations" and len(path) == 1
        if element is not None:
            if vector:
                self._verify_vector(index, element, row)
            else:
                self.counts[UNKNOWN] += 1
            return
        if vector:
            check_array(row, DECLARED, "cast member projection", parent=9)
        elif label in TYPES:
            check_typed_column(row, TYPES[label], "cast member projection")
        self.children += 1
        self.counts["child rows"] += 1
        if vector:
            self._locations(index, row)
            return
        cast = _ensure(self.items, index, Cast)
        key = SLOTS[len(path) - 1].get(label)
        if not key:
            self.counts[UNKNOWN] += 1
            return
        value = row.get(TYPES[label])
        if label == "CastLocation" and value is not None:
            value = vector_double(value, row["raw_bits"], row["bit_count"])[0]
        if isinstance(value, float) and not math.isfinite(value):
            value = None
        if len(path) == 1:
            cast.header[key] = value
        else:
            for dest in (cast.effects, self.fresh[index]):
                _write(dest, path[1:], key, value)

    def _resize(self, row, ordinal):
        shape = self.shape
        window = parse_array(row["raw_bits"], row["bit_count"], canonical=True)
        headers, effects, locations = defaultdict(dict), [], {}
        trailers = 0
        for i, h, width, data in window.leaves:
            if h in INITIAL:
                headers[i][h] = width
            elif h == shape.locations:
                locations[i] = data, width
            elif h == shape.effects:
                delta = parse_array(data, width, canonical=True)
                bounds = []
                for j, k, n, payload in delta.leaves:
                    if k == shape.targets:
                        child, spare = nested_window(payload, n)
                        trailers += spare
                        bounds.append((j, child.capacity))
                    elif shape.targets is None and k not in EFFECT:
                        raise InputError("unknown short-layout effect")
                effects.append((i, delta.capacity, bounds))
            elif shape.targets is None:
                raise InputError("unknown short-layout cast")
        if any(i in self.updates and self.updates[i][:2] != bits for i, bits in locations.items()):
            raise InputError("location window differs from parent")
        del self.items[window.capacity:]
        replacements = {i for i, header in headers.items()
                        if shape.reset and header == INITIAL and i < len(self.items)}
        effect_writes = {i for i, _, _ in effects}
        for i in replacements:
            cast = self.items[i]
            cast.effects = self.fresh[i] if i in effect_writes else []
            cast.writers.clear()
            if i not in locations or i not in self.updates:
                cast.locations.clear()
            else:
                touched = self.updates[i][2]
                cast.locations = [p if j in touched else None for j, p in enumerate(cast.locations)]
        for i, (_, _, written) in self.updates.items():
            if i < len(self.items):
                cast = self.items[i]
                cast.writers = {j: (ordinal, i) if j in written else cast.writers.get(j)
                                for j, point in enumerate(cast.locations) if point is not None}
        for i, limit, targets in effects:
            if i < len(self.items):
                nodes = self.items[i].effects
                del nodes[limit:]
                for j, length in targets:
                    if j < len(nodes):
                        del nodes[j]["targets"][length:]
        self.counts["AffectedTargetsArray windows with a zero trailer"] += trailers

    def close(self):
        self.fresh.clear()
        self.updates.clear()
        self.children = 0

    def parent(self, ordinal, row):
        check_array(row, DECLARED, "cast array projection")
        self.counts["array windows"] += 1
        if self.children == 0 and is_u32(row["bit_count"]) and row["bit_count"] > 16:
            self.counts["array windows with no child rows"] += 1
        try:
            self._resize(row, ordinal)
        except InputError:
            if self.shape.targets is None:
                raise InputError("cannot verify short statistics layout") from None
            self.items.clear()
            self.counts["array windows that did not parse"] += 1
            return False
        finally:
            self.close()
        return True


def replay(source, shape, counts, *, observations=False):
    """Yield borrowed states at each packet boundary, or every witnessed parent."""
    states, clocks = {}, {}
    pending = None
    for ordinal, row in source.fields(prefixes=(ARRAY,), columns=COLUMNS, required=("group_path", "field_name")):
        if row["group_path"] != GROUP:
            continue
        if shape is None:
            raise InputError("undeclared statistics component")
        require_field_keys(ordinal, row)
        actor, obj = row["actor_net_guid"], row.get("object_net_guid")
        ms, packet = row["time_ms"], row["packet_id"]
        previous, time, number = clocks.get(actor, (obj, 0, 0))
        if not actor or obj == 0 or previous != obj or ms < time or packet < number:
            raise InputError("invalid component identity or order")
        if pending and pending != (actor, packet):
            prior = states[pending[0]]
            if not observations:
                yield pending[0], clocks[pending[0]][1], prior.items, None
            elif prior.children:
                raise InputError("orphaned cast children")
            prior.close()
        pending = actor, packet
        clocks[actor] = obj, ms, packet
        if actor not in states:
            states[actor] = Component(shape, counts)
        current = states[actor]
        if row["field_name"] != ARRAY:
            current.member(row)
        elif current.parent(ordinal, row) and observations:
            yield actor, ms, current.items, dict(time_ms=ms, packet_id=packet, physical_row_ordinal=ordinal)
    if pending:
        actor = pending[0]
        if not observations:
            yield actor, clocks[actor][1], states[actor].items, None
        elif states[actor].children:
            raise InputError("orphaned cast children")
