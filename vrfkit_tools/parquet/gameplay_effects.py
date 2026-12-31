"""Decode measured FastArray member windows and retain each continuous recipient generation."""
from __future__ import annotations

import math
import struct
from collections import Counter, defaultdict
from dataclasses import dataclass, replace
from typing import NamedTuple

from ..wire import MAX_ELEMENTS, ExactBits, InputError, WireError, check_typed_column, fastarray_header, is_u32
from .export_scan import SAMPLED_26, SAMPLED_29, character_asset, release_builds
from .field_projection import check_json
from .movement_evidence import Position
from .reader import Export
from .replication_schema import read_declarations
from .roster import Roster

COMPONENT = "/Script/ShooterGame.AresAbilitySystemComponent"
CACHE = COMPONENT + "_ClassNetCache"
ACTIVE = "ActiveGameplayEffects", 1607966964
BARE = "AbilitiesAndBuffsComponent"
SYSTEM = "AresAbilitySystem"
TRAP = "AbilitySystemComp"
TAIL = "__vrfkit_unparsed_rep_layout_tail__"
TRAP_CLASS = character_asset("Nox/S0/Ability_Q/GameObject_Nox_WallTrap")
TRAP_BUILDS = release_builds("11.07 11.09 12.01 12.04 12.08 13.01 13.02 13.04 13.05 13.10 13.11")
# Expected subobject, outer handle and releases witnessing each *main* window.
ROUTES = {
    (BARE, "_cnc_h1"): (BARE, 1, SAMPLED_26 | release_builds("13.00")),
    (COMPONENT, "__vrfkit_chained_cnc_h1__"): (BARE, 1, SAMPLED_29),
    (COMPONENT, TAIL): (SYSTEM, 0, SAMPLED_26),
    (CACHE, ACTIVE[0]): (SYSTEM, 1, SAMPLED_26),
    (TRAP, "__vrfkit_unresolved_class_net_cache_payload__"): (TRAP, 0xffffffff, TRAP_BUILDS),
    (TRAP, TAIL): (TRAP, 0, release_builds("13.05")),
}
CHANGE_NAMES = frozenset(name for _, name in ROUTES)
ATTRIBUTES = (28, 29, 30, 31)
MEMBERS = {
    26: ("Def", 570893483), 27: ("ModifiedAttributes", 3258848653), 28: ("AttributeName", 790947287),
    29: ("Attribute", 840314780), 30: ("AttributeOwner", 3584088066), 31: ("TotalMagnitude", 2062819912),
    33: ("Duration", 1438116795), 34: ("Period", 3375425322), 35: ("ChanceToApplyToTarget", 1101390352),
    36: ("DynamicGrantedTags", 1991420379), 37: ("DynamicAssetTags", 4037501619),
    38: ("Modifiers", 2195913871), 39: ("EvaluatedMagnitude", 3233976608), 41: ("StackCount", 4254687405),
    42: ("GrantedAbilitySpecs", 2733838550), 45: ("EffectContext", 176308257), 46: ("Level", 2278404425),
    47: ("PredictionKey", 547449980), 48: ("GrantedAbilityHandles", 3806340731),
    51: ("StartServerWorldTime", 3431521511),
}
ROOT = tuple(i for i in MEMBERS if i not in (*ATTRIBUTES, 39))


class Schema(NamedTuple):
    members: dict
    active: tuple | None
    slots: int | None

    @classmethod
    def read(cls, source):
        declarations = read_declarations(source.root, source.info, (COMPONENT, CACHE))
        slots = {scope.slots[CACHE] for i, scope in declarations.items()
                 if i is not None and CACHE in scope.slots and scope.slots.get(COMPONENT, 63) == 63}
        main = declarations[None].members
        if COMPONENT in main:
            return cls(main[COMPONENT], main.get(CACHE, {}).get(1), 37 if slots == {37} else None)
        return None


class Item(NamedTuple):
    rid: int
    definition: int
    source: int | None
    causer: int | None
    associated: int | None
    extra_word: int | None
    start: float
    duration: float
    period: float
    stacks: int
    attributes: list
    magnitudes: list
    chance: float
    level: float

    def _values(self, context, attributes, **paths):
        return dict(replication_id=self.rid, definition_net_guid=self.definition, **paths, context=context,
                    modified_attributes=attributes, evaluated_magnitudes=self.magnitudes, duration=self.duration,
                    chance_to_apply_to_target=self.chance, period=self.period, stack_count=self.stacks,
                    level=self.level, start_server_world_time=self.start)

    def projection(self):
        context = dict(source_net_guid=self.source, causer_net_guid=self.causer,
                       associated_net_guid=self.associated, extra_word=self.extra_word)
        return self._values(context, self.attributes)

    def document(self, registry, classes):
        context = dict(extra_word=self.extra_word)
        for role, guid in (("source", self.source), ("causer", self.causer), ("associated", self.associated)):
            context[role + "_net_guid"] = guid
            context[role + "_class"] = classes.get(guid) if guid else None
            if guid and guid % 2:
                context[role + "_path"] = registry.get(guid, (None,))[0]
        attributes = [dict(entry, owner_path=registry.get(entry["owner_net_guid"], (None,))[0])
                      for entry in self.attributes]
        return self._values(context, attributes, definition_path=registry.get(self.definition, (None,))[0])


class _Window(ExactBits):
    def constant(self, count, expected):
        if self.read(count) != expected:
            raise WireError("unmeasured_value")

    def number(self):
        value = struct.unpack("<f", self.take_bytes(32))[0]
        if not math.isfinite(value):
            raise WireError("nonfinite_float")
        return value

    def label(self):
        length = self.i32()
        if not 2 <= length <= 1024:
            raise WireError("attribute_name_length")
        raw = self.take_bytes(length * 8)
        if raw[-1] or 0 in raw[:-1]:
            raise WireError("attribute_name_terminator")
        try:
            return raw[:-1].decode("utf-8")
        except UnicodeError as exc:
            raise WireError("attribute_name_encoding") from exc

    def parts(self, schema, handles):
        result = {}
        for slot in handles:
            if self.packed() != slot + 1:
                raise WireError("member_order")
            if schema.members.get(slot) != MEMBERS[slot]:
                raise WireError(f"member_declaration_{slot}")
            result[slot] = self.take(self.packed())
        if self.packed() != 0:
            raise WireError("missing_member_terminator")
        return result

    def values(self, schema, handles):
        output = []
        length = self.packed()
        if length > MAX_ELEMENTS:
            raise WireError("array_count")
        for _ in self.array_indices(length, end_error="missing_array_terminator"):
            fields = self.parts(schema, handles)
            if handles == ATTRIBUTES:
                name, path = fields[28].label(), fields[29]
                if path.i32() != 1 or path.read(1) or path.label() != name or path.i32():
                    raise WireError("attribute_path")
                owner = fields[30].packed()
                if path.packed() != owner or owner % 2 == 0:
                    raise WireError("attribute_owner")
                output.append(dict(name=name, owner_net_guid=owner, total_magnitude=fields[31].number()))
            else:
                output.append(fields[39].number())
            for value in fields.values():
                value.finish()
        return output

    def context(self):
        self.constant(9, 3)
        flags = self.read(7)
        if flags & ~3:
            raise WireError("context_flags")
        source = self.packed() if flags & 1 else None
        causer = self.packed() if flags & 2 else None
        extra = self.read(2)
        word = self.read(32) if extra & 1 else None
        association = self.packed() if extra & 2 else None
        if extra and not source or 0 in (source, causer, association):
            raise WireError("context_reference")
        return source, causer, association, word

    def item(self, schema):
        rid = self.i32()
        parts = self.parts(schema, ROOT)
        for slot, width, constant in ((36, 1, 1), (37, 1, 1), (42, 16, 0), (47, 2, 0), (48, 16, 0)):
            parts[slot].constant(width, constant)
        definition = parts[26].packed()
        if not definition & 1:
            raise WireError("definition_reference")
        attributes = parts[27].values(schema, ATTRIBUTES)
        duration, period, chance = (parts[slot].number() for slot in (33, 34, 35))
        magnitudes = parts[38].values(schema, (39,))
        stacks, refs = parts[41].i32(), parts[45].context()
        level, start = parts[46].number(), parts[51].number()
        result = Item(rid, definition, *refs, start, duration, period, stacks, attributes, magnitudes, chance, level)
        for value in parts.values():
            value.finish()
        return result


def decode(row, route, roster, schema):
    expected, handle, builds = route
    check_typed_column(row, "value_str", "effect_projection")
    actor, obj = row["actor_net_guid"], row["object_net_guid"]
    if (any(not is_u32(row[k]) for k in ("actor_net_guid", "time_ms", "packet_id", "channel_index"))
            or obj is not None and not is_u32(obj)):
        raise WireError("window_coordinates")
    if not is_u32(row["handle"]):
        raise WireError("route_identity")
    if roster.build not in builds:
        raise WireError("unvalidated_build")
    if row["handle"] != handle or row["compatible_checksum"] is not None:
        raise WireError("route_identity")
    if expected == TRAP and (actor in roster.actors.conflicts or
                             roster.actors.opens.get(actor, {}).get("class_path") != TRAP_CLASS):
        raise WireError("trap_actor")
    if not actor or not obj or roster.registry.get(obj) != (expected, actor):
        raise WireError("component_identity")
    return payload(row, schema, wrapped=handle != 1)


def payload(row, schema, *, wrapped):
    check_typed_column(row, "value_str", "effect_projection")
    if schema is None:
        raise WireError("missing_or_conflicting_schema")
    if schema.active != ACTIVE:
        raise WireError("cnc_declaration")
    if schema.slots != 37:
        raise WireError("cnc_slots")
    bits = _Window(row["raw_bits"], row["bit_count"])
    bits.check_padding("effect_padding")
    if wrapped:
        if bits.serialize_int(schema.slots) != 1:
            raise WireError("cnc_handle")
        if bits.packed() != bits.remaining():
            raise WireError("cnc_width")
    payload_bits = bits.remaining()
    current, previous, removed, count = fastarray_header(bits, max_items=MAX_ELEMENTS)
    changes = [bits.item(schema) for _ in range(count)]
    bits.finish()
    if len(set(removed).union(change.rid for change in changes)) != len(removed) + count:
        raise WireError("duplicate_replication_id")
    if row.get("value_str") is not None:
        delta = dict(array_replication_key=current, base_replication_key=previous,
                     deleted_replication_ids=removed, changed_items=[change.projection() for change in changes])
        expected = dict(handle=1, payload_bits=payload_bits, delta=delta) if wrapped else delta
        check_json(row, expected, "effect_projection")
    return current, previous, removed, changes


@dataclass(frozen=True, slots=True)
class Change:
    lifetime: int
    at: Position
    source: int | None
    causer: int | None
    associated: int | None
    extra_word: int | None
    start_server_world_time: float
    duration: float
    period: float
    stack_count: int


@dataclass(frozen=True, slots=True)
class Effect:
    actor: int
    component: int
    replication_id: int
    definition: int
    definition_path: str | None
    first: Position
    last: Position
    observations: int = 1
    start_time_changes: int = 0
    end_reason: str = "stream_end"
    deletion: Position | None = None
    interruption: Position | None = None


@dataclass(frozen=True, slots=True)
class Effects:
    lifetimes: tuple[Effect, ...]
    changes: tuple[Change, ...]
    refused: tuple[tuple[int, str], ...]

    def for_recipient(self, actor):
        return ((i, life) for i, life in enumerate(self.lifetimes) if life.actor == actor)

    def deletions(self):
        return ((i, life.deletion) for i, life in enumerate(self.lifetimes) if life.deletion is not None)

    def latest_before(self, recipient, row):
        seen = set()
        for index in reversed(range(len(self.changes))):
            entry = self.changes[index]
            if entry.at.row < row and entry.at.actor == recipient and entry.lifetime not in seen:
                seen.add(entry.lifetime)
                life = self.lifetimes[entry.lifetime]
                boundary = life.deletion or life.interruption
                if boundary is None or row <= boundary.row:
                    yield index, entry


class History:
    """One transition model for typed consumers and materialized history rows."""

    def __init__(self, registry, *, report=False):
        self.registry = registry
        self.active = defaultdict(dict)
        self.keys, self.clocks = {}, {}
        self.lifetimes, self.changes, self.refused = [], [], []
        self.completed = [] if report else None
        self.last = {}
        self.counts = Counter()

    def _close(self, index, reason, at=None):
        life = self.lifetimes[index]
        deleted = at if reason == "deleted" else None
        self.lifetimes[index] = replace(life, end_reason=reason, deletion=deleted,
                                        interruption=at if not deleted else None)
        if self.completed is not None:
            last = self.last.pop(index)
            self.completed.append(dict(
                actor_net_guid=life.actor, object_net_guid=life.component, replication_id=life.replication_id,
                definition_net_guid=life.definition, definition_path=life.definition_path,
                first_time_ms=life.first.time_ms, first_row_ordinal=life.first.row, observations=life.observations,
                start_time_changes=life.start_time_changes, last_time_ms=life.last.time_ms, last_row_ordinal=life.last.row,
                last_start_server_world_time=last.start, last_duration=last.duration, last_stack_count=last.stacks,
                end_reason=reason, delete_time_ms=deleted.time_ms if deleted else None,
                delete_row_ordinal=deleted.row if deleted else None))
            metric = {"stream_end": "open_at_stream_end", "deleted": "deleted_histories"}.get(reason, "interrupted_histories")
            self.counts[metric] += 1

    def _interrupt(self, key, reason, at):
        for index, _ in self.active[key].values():
            self._close(index, reason, at)
        self.active[key].clear()
        self.keys.pop(key, None)

    def reject(self, at, reason):
        self._interrupt((at.actor, at.component), "rejected_window", at)
        self.refused.append((at.row, reason))

    def observe(self, at, delta):
        key = at.actor, at.component
        new, old, deleted, changed = delta
        if key in self.clocks and not at.follows(self.clocks[key]):
            raise InputError("gameplay effect updates out of order")
        self.clocks[key] = at
        entries = self.active[key]
        if old != self.keys.get(key, 0):
            self.counts["key_gaps"] += 1
            self._interrupt(key, "key_gap", at)
        self.keys[key] = new
        for rid in deleted:
            if rid not in entries:
                self.counts["orphan_deletions"] += 1
            else:
                self._close(entries.pop(rid)[0], "deleted", at)
        for item in changed:
            index, start = entries.get(item.rid, (None, None))
            if index is not None and self.lifetimes[index].definition != item.definition:
                self._close(index, "definition_conflict", at)
                self.counts["definition_conflicts"] += 1
                index = None
            if index is None:
                self.counts["first_observations"] += 1
                index = len(self.lifetimes)
                label = self.registry.get(item.definition, (None,))[0]
                self.lifetimes.append(Effect(at.actor, at.component, item.rid, item.definition, label, at, at))
            else:
                self.counts["repeated_updates"] += 1
                self.counts["start_time_changes"] += start != item.start
                life = self.lifetimes[index]
                self.lifetimes[index] = replace(life, last=at, observations=life.observations + 1,
                                                start_time_changes=life.start_time_changes + (start != item.start))
            entries[item.rid] = index, item.start
            if self.completed is not None:
                self.last[index] = item
            else:
                self.changes.append(Change(index, at, item.source, item.causer, item.associated, item.extra_word,
                                           item.start, item.duration, item.period, item.stacks))

    def finish(self):
        if self.completed is not None:
            for active in self.active.values():
                for index, _ in active.values():
                    self._close(index, "stream_end")
            return self.completed
        return Effects(tuple(self.lifetimes), tuple(self.changes), tuple(self.refused))


def effect_changes(export, *, roster=None, rows=None) -> Effects:
    source = export if isinstance(export, Export) else Export.open(export)
    roster = roster or Roster.read(source)
    schema = Schema.read(source)
    history = History(roster.registry)
    if rows is None:
        rows = source.fields(CHANGE_NAMES)
    for i, row in rows:
        route = ROUTES.get((row["group_path"], row["field_name"]))
        if route:
            at = Position.read(i, row)
            try:
                delta = decode(row, route, roster, schema)
            except WireError as exc:
                history.reject(at, str(exc))
            else:
                history.observe(at, delta)
    return history.finish()
