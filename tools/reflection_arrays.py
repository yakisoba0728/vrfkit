"""Verified sparse property and parameter arrays for all measured releases.

Use array(row, build, declarations, saved=...) with replication_schema.Declarations
from the same stream. A parameter row is one argument, never a whole RPC.
Indices and handles are zero-based. Clear, resize and omission stay distinct.
"""
from __future__ import annotations

from collections import defaultdict
from functools import cache
from typing import NamedTuple

from checksum_model import compatible_checksum, repeated_array_element
from continuous_values import check_values
from export_scan import is_u32
from reflection_enums import (
    INLINE_COMPATIBILITY, INLINE_SLOT, TEAM_OUTCOME, WINNING_TEAM_MODE, particle_time_dilation,
    particle_variant,
)
from reflection_schema import Binding, bindings, measured, resolve, rows, spelling as _spelling
from reflection_values import Delta, Field, Name, delta
from wire_bits import WireError

_PATHS = {1988749543: "current", 2339181609: "rewind", 4144369403: "initial",
          895303746: "trajectory", 2929458498: "player_trajectory",
          3532098156: "patch_locations", 2052180909: "world_location"}
_RULES = {2281685007: "game_rule", 1274837508: "feature",
          4227353041: "vote_class", 1282071439: "bomb_reward_stack"}
_EFFECTS = frozenset({2603685570, 1776347100, 303434240})


class Point(NamedTuple):
    index: int
    coordinates: tuple[float, float, float] | None


def _writes(edit):
    return {m.field.checksum: m.value for m in edit.members}


def _project(delta, row, keys):
    if delta is None:
        return None
    out = []
    for edit in delta.edits:
        values = _writes(edit)
        out.append(row(edit.index, *(values.get(k) for k in keys)))
    return tuple(out)


class AffectedTarget(NamedTuple):
    index: int
    player: int | None
    value: float | None


class CastEffect(NamedTuple):
    index: int
    statistic: int | None
    localized: dict | None
    value: float | None
    time: float | None
    target_changes: Delta | None

    def targets(self):
        return _project(self.target_changes, AffectedTarget, (1155505403, 1449763166))

    def statistic_key(self):
        """A code, table and key transmitted together. No label is inferred."""
        text = self.localized
        if (self.statistic is None or text is None or text["kind"] != "string_table"
                or text["flags"] or text["table"]["number"]):
            return None
        name, key = text["table"]["name"], text["key"]
        if any(not s or not s.isascii() or "\0" in s for s in (name, key)):
            return None
        return self.statistic, name, key


class CastWrite(NamedTuple):
    """One sparse cast edit. Omitted arrays are None, clears have zero capacity."""
    index: int
    player_supplied: bool
    slot: int | None
    round: int | None
    phase: int | None
    time: float | None
    location: tuple | None
    destroyed_count: int | None
    location_changes: Delta | None
    effect_changes: Delta | None

    def locations(self):
        return _project(self.location_changes, Point, (157437919,))

    def effects(self):
        if self.effect_changes is None:
            return None
        out = []
        for edit in self.effect_changes.edits:
            v = _writes(edit)
            out.append(CastEffect(edit.index, v.get(1046360960, v.get(2902927578)),
                                  v.get(1501442154), v.get(1381242086), v.get(3277153980),
                                  v.get(1657992962)))
        return tuple(out)


class EffectWrite(NamedTuple):
    index: int
    tag_index: int | None
    value: float | int | tuple | None


class SpottedCharacter(NamedTuple):
    index: int
    character: int | None
    position: tuple | None


class SlowTime(NamedTuple):
    index: int
    goal: float | None
    remaining: float | None
    speed: float | None
    requestor: int | None


class TeamWrite(NamedTuple):
    index: int
    name: Name | None
    number: int | None
    role: int | None
    outcome: int | None


class RoundWrite(NamedTuple):
    index: int
    winning_team: Name | None
    winning_team_role: int | None
    winning_team_mode: int | None
    round_result: int | None
    team_changes: Delta | None
    eliminated_changes: Delta | None

    def teams(self):
        """The element index and TeamNumber are independent."""
        return _project(self.team_changes, TeamWrite, (1611505282, 2649477442, 2303278884, 188413519))

    def eliminated_teams(self):
        """Supplied (index, component) pairs. The list has no winner semantics."""
        if self.eliminated_changes is None:
            return None
        return tuple((e.index, m.value) for e in self.eliminated_changes.edits
                     for m in e.members if m.field.checksum == 2200299280 and m.kind == "ref")


class RoundBalance(NamedTuple):
    index: int
    round: int | None
    start_money: int | None
    start_loadout: int | None
    end_money: int | None
    end_loadout: int | None


class LevelStatus(NamedTuple):
    index: int
    package: Name | None
    lod_index: int | None
    loaded: bool | None
    visible: bool | None
    block_on_load: bool | None
    block_on_unload: bool | None


class ProjectilePoint(NamedTuple):
    index: int
    timestamp: float | None
    location: tuple | None
    velocity: tuple | None


class Levitation(NamedTuple):
    index: int
    player: int | None
    start: tuple | None
    floor: tuple | None


class SlotModifierWrite(NamedTuple):
    index: int
    component: int | None
    target_slot: int | None
    added_compatibility: int | None


class Particle(NamedTuple):
    """One sparse finisher edit. A soft reference establishes no playback lifetime."""
    index: int
    asset: str | None
    equippable_attachment: bool | None
    attachment_slot: str | None
    attach_point: Name | None
    location_offset: tuple | None
    rotation_offset: tuple | None
    mirroring_ignore_type: int | None
    first_person: bool | None
    sort_priority: int | None
    attach_to_camera: bool | None
    hide_on_fire: bool | None
    hide_on_equip: bool | None
    hide_on_reload: bool | None
    hide_on_idle: bool | None
    hide_on_ads: bool | None
    hide_on_inspect: bool | None
    hide_time_after_fire: float | None
    variant: int | None
    time_dilation: int | None


_PARTICLE_TYPES = {
    1: "TSoftObjectPtr<UParticleSystem>", 2: "bool", 3: "FString", 4: "FName", 5: "FVector",
    6: "FRotator", 7: None, 8: "bool", 9: "int32", 10: "bool", 19: "bool", 20: "bool",
    21: "bool", 22: "bool", 23: "bool", 24: "bool", 25: "float", 26: None, 27: None,
}


def _particle_member(root, rel, label, crc):
    sig = particle_time_dilation(root)
    if sig is None:
        return True
    if rel == 26:
        return particle_variant(root).classify(label, crc) == "accepted"
    if rel == 27:
        return sig.classify(label, crc) == "accepted"
    if rel not in _PARTICLE_TYPES:
        return False
    cpp = _PARTICLE_TYPES[rel]
    return cpp is None or compatible_checksum(label, cpp, parent=sig.parent) == crc


class ArrayUpdate(NamedTuple):
    binding: Binding
    delta: Delta

    def casts(self):
        """Only the supplied cast slots. The player subject has been discarded."""
        if self.binding.checksum != 576266545:
            return None
        out = []
        for edit in self.delta.edits:
            v = _writes(edit)
            out.append(CastWrite(edit.index, 1654862958 in v, v.get(4228208913),
                                 v.get(2136933654), v.get(2267879547), v.get(3411988874),
                                 v.get(2086392256), v.get(3570241064), v.get(4177120669),
                                 v.get(4212215710)))
        return tuple(out)

    def particles(self):
        """Begin, duration, end, ground-end or damage array in wire order."""
        if particle_time_dilation(self.binding.checksum) is None:
            return None
        out = []
        for edit in self.delta.edits:
            values = {m.field.handle - self.binding.field_handle: m.value for m in edit.members}
            out.append(Particle(edit.index, *(values.get(h) for h in _PARTICLE_TYPES)))
        return tuple(out)

    def effect_floats(self):
        return self._project(1776347100, EffectWrite, (2145146086, 3654548506))

    def effect_vectors(self):
        return self._project(303434240, EffectWrite, (359220249, 364538706))

    def effect_objects(self):
        return self._project(2603685570, EffectWrite, (1012937640, 2873024973))

    def spotted_characters(self):
        return self._project(3592556648, SpottedCharacter, (2283422916, 18986202))

    def scalar_writes(self):
        for edit in self.delta.edits:
            for member in edit.members:
                if member.kind not in ("empty", "opaque", "array", "resize"):
                    yield edit.index, member.field, member.value

    def references(self):
        for edit in self.delta.edits:
            for member in edit.members:
                if member.kind == "ref":
                    yield edit.index, member.field, member.value

    def path(self):
        return _PATHS.get(self.binding.checksum)

    def points(self):
        """A non-finite patch location keeps its index with coordinates=None."""
        if self.path() is None:
            return None
        return tuple(Point(e.index, e.members[0].value) for e in self.delta.edits)

    def match_rules(self):
        """Outer index, storage family and value. A game rule code is a whole byte."""
        rule = _RULES.get(self.binding.checksum)
        if rule is None:
            return None
        return tuple((i, rule, v) for i, _, v in self.scalar_writes())

    def _project(self, root, row, keys):
        if self.binding.checksum != root:
            return None
        return _project(self.delta, row, keys)

    def slot_modifiers(self):
        """Legacy component references or inline edits. Omission remains None."""
        return self._project(94312920, SlotModifierWrite, (92768346, 117149320, 615017706))

    def slow_time(self):
        return self._project(3189510968, SlowTime, (3168352887, 1517627611, 479789190, 2571548191))

    def round_balances(self):
        return self._project(2783881932, RoundBalance,
                             (3206196468, 2663644575, 645144304, 37311277, 1601533977))

    def level_statuses(self):
        return self._project(3290863829, LevelStatus,
                             (2765405952, 1275334329, 1191662026, 1083477668, 2750693661, 611696420))

    def round_results(self):
        """Sparse round writes. Omitted team edits remain distinct from an empty list."""
        return self._project(1690573007, RoundWrite,
                             (1483079871, 1956960439, 3386225255, 933158172, 2407415955, 2026293610))

    def projectile_path(self):
        return self._project(2930105559, ProjectilePoint, (428236735, 3297288707, 3164680651))

    def levitations(self):
        return self._project(2706379034, Levitation, (1627709180, 1653133176, 824292044))


@cache
def _edges():
    result = defaultdict(list)
    for root, parent, rel, crc, name, spelling, kind, cpp, width, mask in rows("members"):
        key = int(root), int(parent), int(rel), int(crc)
        result[key].append((name, None if spelling == "-" else int(spelling), kind,
                            cpp, None if width == "-" else int(width), mask))
    return result


@cache
def _resizes():
    return {int(crc): mask for crc, mask in rows("resizes")}


def _resize(crc, build, saved):
    mask = _resizes().get(crc)
    return mask is not None and measured(mask, build, saved)


def array_bindings(build, checksum, *, saved):
    return bindings("arrays", build, checksum, saved=saved)


def _member(fields, root, build, saved, parent, handle):
    actual = fields.get(handle)
    if actual is None:
        return None
    label, crc = actual
    if not is_u32(crc):
        return None
    key = root, parent.checksum, handle - parent.handle, crc
    for name, spelling, kind, cpp, width, mask in _edges().get(key, ()):
        if not measured(mask, build, saved) or not _spelling(label, name, spelling):
            continue
        if cpp != "-" and (handle != parent.handle + 1 or
                           repeated_array_element(fields, parent.handle, cpp, width) is None):
            return None
        if not _particle_member(parent.checksum, handle - parent.handle, label, crc):
            return None
        if parent.checksum == 94312920 and crc != 92768346:
            sig = INLINE_SLOT if handle == parent.handle + 1 else INLINE_COMPATIBILITY
            if sig.classify(label, crc) != "accepted":
                return None
        if crc in (WINNING_TEAM_MODE.checksum, TEAM_OUTCOME.checksum):
            sig = WINNING_TEAM_MODE if crc == WINNING_TEAM_MODE.checksum else TEAM_OUTCOME
            if sig.classify(label, crc) != "accepted":
                return None
        if kind == "array" and _resize(crc, build, saved):
            kind = "resize"
        return crc, kind
    return None


def _projection(row, root, tree):
    if any(row.get(k) is not None for k in ("value_bool", "value_i64", "value_f64")):
        raise WireError("array_projection")
    text = row.get("value_str")
    if text is None:
        return
    if (root not in _EFFECTS or tree.capacity != len(tree.edits)
            or any(len(e.members) != 2 for e in tree.edits)):
        raise WireError("array_projection")
    check_values(text, [(e.members[0].value, e.members[1].value) for e in tree.edits], "array_projection")


def array(row, build, declarations, *, saved):
    """Return an ArrayUpdate, None for unrelated checksums, or raise WireError."""
    binding = resolve("arrays", row, build, declarations, saved=saved)
    if binding is None:
        return None
    root = Field(binding.field_handle, binding.checksum)
    fields = declarations.members[binding.field_group]

    def child(parent, handle):
        return _member(fields, root.checksum, build, saved, parent, handle)

    tree = delta(row["raw_bits"], row["bit_count"], root, child,
                 resize=_resize(root.checksum, build, saved))
    _projection(row, root.checksum, tree)
    return ArrayUpdate(binding, tree)


def arrays(records, build, declarations, *, saved):
    """Yield physical ordinals and updates. The first rejected source raises WireError."""
    for ordinal, row in enumerate(records):
        update = array(row, build, declarations, saved=saved)
        if update is not None:
            yield ordinal, update
