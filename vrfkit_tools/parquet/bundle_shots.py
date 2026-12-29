"""Read the three effect arrays and preserve partial-shot diagnostics in valplay."""
from __future__ import annotations

import base64
import math
import struct
import sys
from dataclasses import dataclass, field
from typing import NamedTuple

from ..wire import Bits, InputError, WireError, finite_vector_text, require_u32_keys, valid_window
from .equippable_table import EQUIPPABLE_BY_PATH
from .reader import Export

ALTERNATE_FIRE_MARKERS = ("altfire", "zoomedfire", "zoomedfiring", "firingstateburst", "burstfiringstate", "burstmode")
ALLIANCE_MAP = {i: "alliance_" + word for i, word in enumerate(("ally", "enemy", "neutral", "any", "count", "max"))}
ATTACK = "FiringState.AttackVector."
VECTORS = tuple(ATTACK + str(i) for i in range(1, 16))
ROTATION = ("pitch", "yaw", "roll")
XYZ = ("x", "y", "z")
MAX_OUTER_DEPTH = 16


class EffectBlob(NamedTuple):
    data: bytes
    bit_count: int


class EffectBlobs(NamedTuple):
    floats: EffectBlob | None = None
    objects: EffectBlob | None = None
    vectors: EffectBlob | None = None


@dataclass(frozen=True, slots=True)
class ShotContext:
    tag_table: dict
    guid_outer: dict = field(default_factory=dict)
    guid_path: dict = field(default_factory=dict)
    guid_class: dict = field(default_factory=dict)


def bump(tally, key, n=1):
    if tally is not None and n:
        tally.bump(key, n)


def f32_shortest(value):
    """Choose the fewest significant digits that reproduce the same float32."""
    if value is None:
        return None
    packed = struct.pack("<f", value)
    number, = struct.unpack("<f", packed)
    if not math.isfinite(number):
        return number
    if number == 0:
        return 0
    for precision in range(1, 10):
        rounded = float(format(number, f".{precision}g"))
        try:
            if struct.pack("<f", rounded) == packed:
                return int(rounded) if rounded.is_integer() else rounded
        except OverflowError:
            pass
    return number


def _xyz(coords):
    return {key: int(v) if float(v).is_integer() else v for key, v in zip(XYZ, coords, strict=True)}


def _axes(item, keys):
    return isinstance(item, dict) and item.keys() == set(keys) and all(
        type(v) in (int, float) and abs(v) <= sys.float_info.max for v in item.values())


def parse_vector_or_none(value):
    if _axes(value, XYZ):
        return value
    coords = finite_vector_text(value)
    return _xyz(coords) if coords else None


def _geometry(params, key, tally):
    value = params.get(key)
    vector = key == "248"
    if isinstance(value, dict) and value.keys() & {"Data", "BitCount"}:
        try:
            raw = base64.b64decode(value.get("Data"), validate=True)
            n = value.get("BitCount")
            if vector:
                value = _xyz(struct.unpack("<3d", raw)) if valid_window(raw, n, 192) else None
            else:
                reader = Bits(raw, n)
                angles = {axis: reader.read(16) * (360 / 65536) if reader.read(1) else 0.0 for axis in ROTATION}
                value = None if reader.remaining() else angles
        except (TypeError, ValueError):
            value = None
    if vector:
        point = parse_vector_or_none(value)
        if point is not None:
            return point
        bump(tally, "fabricated_shot_locations")
        return dict.fromkeys(XYZ, 0)
    if _axes(value, ROTATION):
        return value
    if isinstance(value, str) and (angles := finite_vector_text(value.removeprefix("rot"))):
        try:
            values = struct.unpack("<3f", struct.pack("<3f", *angles))
            if all(map(math.isfinite, values)):
                return dict(zip(ROTATION, values))
        except OverflowError:
            pass
    bump(tally, "fabricated_shot_rotations")
    return dict.fromkeys(ROTATION, 0)


def load_net_guids(source):
    if not isinstance(source, Export):
        source = Export.open(source, optional=True)
    outer, paths, count = {}, {}, 0
    for i, row in source.records("net_guids", ("net_guid", "path", "outer_net_guid"), text=("path",)):
        require_u32_keys(i, row, "net_guids", "net_guid")
        key = row["net_guid"]
        if row["outer_net_guid"] is not None:
            require_u32_keys(i, row, "net_guids", "outer_net_guid")
            outer[key] = row["outer_net_guid"]
        else:
            outer.pop(key, None)
        if row["path"]:
            paths[key] = row["path"]
        else:
            paths.pop(key, None)
        count += 1
    return outer, paths, count


def _chain(start, outer):
    guid = start
    for _ in range(MAX_OUTER_DEPTH):
        if not guid:
            return
        yield guid
        parent = outer.get(guid)
        if parent == guid:
            return
        guid = parent


def _alternate(value):
    return isinstance(value, str) and any(label in value.lower() for label in ALTERNATE_FIRE_MARKERS)


def _resolve_fire_mode(guid, source_id, guid_outer, guid_path):
    if _alternate(source_id):
        return "alternate", "source:" + source_id
    names = [name for k in _chain(guid, guid_outer) if (name := guid_path.get(k)) and name.strip()]
    if not names:
        return "unknown", None
    return ("alternate" if any(map(_alternate, names)) else "primary"), "firing-state:" + " -> ".join(names)


def _resolve_equippable(guid, guid_outer, guid_path, guid_class):
    for key in _chain(guid, guid_outer):
        for lookup in (guid_class, guid_path):
            if hit := EQUIPPABLE_BY_PATH.get(lookup.get(key)):
                return (key, *hit)
    return None


class EffectSpec(NamedTuple):
    tag: int
    value: int
    layout: str


_EFFECT_FLOATS = EffectSpec(7, 8, "f")
_EFFECT_VECTORS = EffectSpec(11, 12, "3d")
_EFFECT_OBJECTS = EffectSpec(15, 16, "")


def _member(cursor: Bits, layout: str):
    if layout:
        coords = struct.unpack("<" + layout, cursor.take_bytes(8 * struct.calcsize("<" + layout)))
        if not all(map(math.isfinite, coords)):
            raise WireError("invalid effect number")
        result = coords[0] if layout == "f" else coords
    else:
        result = cursor.packed()
    if cursor.remaining():
        raise WireError("effect member width")
    return result


def _pair(cursor: Bits, spec):
    pair = {}
    repeated = bad = False
    while cursor.remaining():
        try:
            slot = cursor.packed() - 1
            if slot < 0:
                break
            if slot in pair:
                repeated = True
            width = cursor.packed()
            value = cursor.take(width)
        except WireError:
            bad = True
            break
        if repeated:
            continue
        if slot not in (spec.tag, spec.value):
            bad = True
            continue
        pair[slot] = None
        try:
            pair[slot] = _member(value, spec.layout if slot == spec.value else "")
        except WireError:
            bad = True
    else:
        bad = True
    if repeated:
        return (None, None), True
    return (pair.get(spec.tag), pair.get(spec.value)), bad


def _decode_effect_elements(data, bit_count, spec, tally=None):
    """Preserve independent known slots and report every incomplete pair and trailer."""
    cursor = Bits(data[:(bit_count + 7) // 8], bit_count)
    try:
        count = cursor.packed()
    except WireError:
        count = 257
    bad = count > 256
    slots = [] if bad else [(None, None)] * count
    previous, terminated = -1, count == 0
    if not bad:
        while cursor.remaining():
            try:
                index = cursor.packed() - 1
                if index < 0:
                    terminated = True
                    if cursor.remaining() == 8 and cursor.packed():
                        bad = True
                    break
            except WireError:
                bad = True
                break
            if index >= count:
                bad = True
                break
            slots[index], malformed = _pair(cursor, spec)
            bad |= malformed or index <= previous
            previous = index
    if bad or not terminated or cursor.remaining():
        bump(tally, "effect_framing_deviations")
    bump(tally, "effect_half_read_pairs", sum(1 for tag, data in slots if tag is None or data is None))
    if cursor.remaining():
        bump(tally, "effect_array_residual_bits")
    return slots


def _decode_effect_blob(blob, spec, tag_table, tally=None):
    values = {}
    if blob is not None:
        for index, item in _decode_effect_elements(*blob, spec, tally):
            if index is None or item is None:
                continue
            tag = tag_table.get(index, str(index))
            if tag in values:
                bump(tally, "effect_duplicate_tags")
            values[tag] = item
    return values


def _scalar_fields(params, tally):
    def flag(key, missing):
        value = params.get(key)
        if isinstance(value, dict):
            bump(tally, "untyped_shot_booleans")
        if value is None:
            return missing
        return bool(value) if isinstance(value, int) else value

    alliance = params.get("AllianceFilter")
    if type(alliance) is int:
        alliance = ALLIANCE_MAP.get(alliance, f"alliance_unknown_{alliance}")
    start = params.get("StartMovementTime")
    return dict(effect_id=params.get("EffectID"), start_movement_time=f32_shortest(start) if isinstance(start, float) else start,
                source_id=params.get("SourceID"), is_local_effect=flag("bLocalEffect", False),
                is_transient=flag("bTransient", True), wait_on_replication_actor=params.get("WaitOnReplicationActor") or 0,
                alliance_filter=alliance, location=_geometry(params, "248", tally), rotation=_geometry(params, "249", tally))


def _effects(ctx, blobs, tally):
    floats, objects, vectors = (_decode_effect_blob(blob, spec, ctx.tag_table, tally)
                                for blob, spec in zip(blobs, (_EFFECT_FLOATS, _EFFECT_OBJECTS, _EFFECT_VECTORS), strict=True))

    def count(key):
        value = floats.get("FiringState." + key)
        if value is None:
            return None
        if value != int(value):
            raise InputError("fractional shot count")
        return int(value)

    attack = [dict(zip(XYZ, vectors[key])) for key in VECTORS if key in vectors]
    bump(tally, "shot_attack_vectors_unpublished", sum(k.startswith(ATTACK) and k not in VECTORS for k in vectors))
    option = floats.get("FiringState.TracerOption")
    if option is not None and option == int(option):
        option = int(option)
    return dict(ammo_remaining=count("AmmoRemaining"), num_projectiles=count("NumProjectiles"),
                random_seed=f32_shortest(floats.get("FiringState.RandomSeed")), tracer_option=option,
                burst_shot_number=floats.get("FiringState.BurstShotNumber"), yaw_switch=floats.get("FiringState.YawSwitch"),
                firing_player_state=objects.get("FiringState.FiringPlayerState"), firing_state=objects.get("FiringState.FiringState"),
                attack_vectors=attack)


def build_shot_event(ctx: ShotContext, time_ms, packet_id, actor_net_guid, object_net_guid,
                     channel_index, scalar_params, blobs: EffectBlobs, tally=None):
    shot = _scalar_fields(scalar_params, tally)
    shot.update(_effects(ctx, blobs, tally))
    state = shot["firing_state"]
    mode, evidence = _resolve_fire_mode(state, shot["source_id"], ctx.guid_outer, ctx.guid_path)
    gear = _resolve_equippable(state, ctx.guid_outer, ctx.guid_path, ctx.guid_class)
    shot.update(effect_equippable=None,
                equippable=dict(zip(("net_guid", "name", "category", "class_path"), gear)) if gear else None,
                fire_mode=mode, fire_mode_evidence=evidence)
    return dict(type="valorant_shot_received", time_ms=time_ms, packet_id=packet_id, actor_net_guid=actor_net_guid,
                object_net_guid=object_net_guid, channel=channel_index, shot=shot)
