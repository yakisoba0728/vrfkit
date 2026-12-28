"""Decode and attribute the valplay shot accompanying an effect RPC."""

from __future__ import annotations

import base64
import math
import struct as _struct
import sys
from typing import NamedTuple

from equippable_table import EQUIPPABLE_BY_PATH
from wire_bits import Bits, WireError, finite_vector_text, read_net_guids, valid_window

# Outer-chain hop cap (real chains are one hop): a cycle cannot hang a walk.
MAX_OUTER_DEPTH = 16


# Matched case-insensitively on every path of the FiringState outer chain;
# valplay's spray_control drops alternate fire (ADS and burst recoil differ).
ALTERNATE_FIRE_MARKERS = (
    "altfire",
    "zoomedfire",
    "zoomedfiring",
    "firingstateburst",
    "burstfiringstate",
    "burstmode",
)


# EAresAlliance ordinal -> the reference's string; an unmapped ordinal becomes
# a loud alliance_unknown_{n}.
ALLIANCE_MAP = {
    0: "alliance_ally",
    1: "alliance_enemy",
    2: "alliance_neutral",
    3: "alliance_any",
    4: "alliance_count",
    5: "alliance_max",
}


def bump(tally, name: str, n: int = 1) -> None:
    """Increment a counter; a `None` tally is a no-op, so leaf helpers stay
    callable alone."""
    if tally is not None:
        tally.bump(name, n)


def f32_shortest(value):
    """Shortest decimal that round-trips through float32, as System.Text.Json
    writes a float: 2382.2f is "2382.2", not the widened 2382.199951171875."""
    if value is None:
        return None
    packed = _struct.unpack("f", _struct.pack("f", value))[0]
    for digits in range(1, 10):
        candidate = float(f"{packed:.{digits}g}")
        # A candidate rounded past FLT_MAX cannot round-trip: 3.12 packs it
        # as inf, 3.13 raises OverflowError.
        try:
            back = _struct.unpack("f", _struct.pack("f", candidate))[0]
        except OverflowError:
            continue
        if back == packed:
            return int(candidate) if candidate.is_integer() else candidate
    return int(packed) if float(packed).is_integer() else packed


def _vec3(x, y, z) -> dict:
    """Build an {x, y, z} dict with integral components as ints, as
    System.Text.Json writes a double (0.0 as `0`)."""
    return {
        axis: (int(n) if float(n).is_integer() else n)
        for axis, n in zip(("x", "y", "z"), (x, y, z))
    }


def _finite_coordinates(value, axes):
    return (value.keys() == axes
            and all(type(v) in (int, float) and abs(v) <= sys.float_info.max for v in value.values()))


def parse_vector_or_none(val):
    """A "(x,y,z)" vector at full precision (the reference's damage direction
    is 0.055482650227362894), integral components as ints; None, never a zero
    vector, if unparseable. A finite dict passes through."""
    if isinstance(val, dict):
        return val if _finite_coordinates(val, {"x", "y", "z"}) else None
    point = finite_vector_text(val)
    return _vec3(*point) if point is not None else None


def _parse_vector_or_zero(val, tally=None) -> dict:
    """A shot Location as {x, y, z} at full precision (shot_rays matches it
    only unrounded). An absent or unparseable one is the world origin, counted
    as `fabricated_shot_locations`: every effect RPC emits a shot, and an
    origin is indistinguishable from a real coordinate downstream."""
    parsed = parse_vector_or_none(val)
    if parsed is None:
        bump(tally, "fabricated_shot_locations")
        return {"x": 0, "y": 0, "z": 0}
    return parsed


def _parse_rotation(val, tally=None) -> dict:
    """A Rotation as {pitch, yaw, roll}; the (0,0,0) fallback is counted as
    `fabricated_shot_rotations`: spray_control reads it as the real aim."""
    if isinstance(val, dict) and _finite_coordinates(val, {"pitch", "yaw", "roll"}):
        return val
    if isinstance(val, str):
        # Both rot(pitch,yaw,roll) and a parenthesized triple are supported.
        angles = finite_vector_text(val.removeprefix("rot"))
        if angles is not None:
            try:
                # Rust writes shortest f32 decimals; widening each through f32
                # matches the raw-wire decoder and the reference exactly.
                components = _struct.unpack("<3f", _struct.pack("<3f", *angles))
                if all(map(math.isfinite, components)):
                    return dict(zip(("pitch", "yaw", "roll"), components))
            except OverflowError:
                pass
    bump(tally, "fabricated_shot_rotations")
    return {"pitch": 0, "yaw": 0, "roll": 0}


# NetGUID outer-chain resolution (weapon identity and fire mode)
def _has_alternate_marker(value) -> bool:
    if not isinstance(value, str) or not value:
        return False
    lowered = value.lower()
    return any(marker in lowered for marker in ALTERNATE_FIRE_MARKERS)


def _resolve_fire_mode(firing_state_guid, source_id, guid_outer, guid_path):
    """``(fire_mode, evidence)`` from the NAME of the firing-state subobject:
    "FiringState" is primary, "ZoomedFiringState", "FiringStateBurst", ...
    alternate, "unknown" when no path resolved. Not burst_shot_number, which
    only indexes shots within a spray."""
    if _has_alternate_marker(source_id):
        return "alternate", f"source:{source_id}"

    paths = []
    current = firing_state_guid
    for _ in range(MAX_OUTER_DEPTH):
        if not current:
            break
        path = guid_path.get(current)
        if path and path.strip():
            paths.append(path)
        nxt = guid_outer.get(current)
        if nxt is None or nxt == current:
            break
        current = nxt

    if not paths:
        return "unknown", None

    evidence = "firing-state:" + " -> ".join(paths)
    if any(_has_alternate_marker(p) for p in paths):
        return "alternate", evidence
    return "primary", evidence


def _resolve_equippable(net_guid, guid_outer, guid_path, guid_class):
    """Walk a GUID's outer chain to the equippable actor containing it:
    ``(owner_net_guid, name, category, class_path)`` or ``None``.

    Two lookups per hop: ``guid_class`` (actors.parquet: channel opens, with
    the spawn class path) and ``guid_path`` (net_guids.parquet: every
    registered GUID, subobjects included). A weapon appears in the first, its
    FiringState only in the second.
    """
    current = net_guid
    for _ in range(MAX_OUTER_DEPTH):
        if not current:
            return None
        for table in (guid_class, guid_path):
            path = table.get(current)
            if path:
                hit = EQUIPPABLE_BY_PATH.get(path)
                if hit:
                    name, category, canonical = hit
                    return current, name, category, canonical
        nxt = guid_outer.get(current)
        if nxt is None or nxt == current:
            return None
        current = nxt
    return None


def load_net_guids(export_dir):
    """Read net_guids.parquet into (guid -> outer, guid -> path, row count);
    the count is the table's height, since both dicts drop rows, and a repeated
    GUID keeps its last row instead of failing the conversion."""
    guids, (paths, outers) = read_net_guids(export_dir, "path", "outer_net_guid")
    # Filter after selecting the last row, so a cleared outer can never
    # attach the current subobject to its old weapon.
    guid_outer = {g: o for g, o in dict(zip(guids, outers)).items() if o is not None}
    guid_path = {g: p for g, p in dict(zip(guids, paths)).items() if p}
    return guid_outer, guid_path, len(guids)


# Effect blob decoder (Python port of the Rust vrf-decode/src/effect.rs logic)
class _BitReader(Bits):
    """`wire_bits.Bits` over a window this port reads permissively: the buffer
    need not be exactly the declared length (a payload shares its parent's bytes
    and absolute bit offsets), and a read past the end ends the reader with
    EOFError where `Bits.read` raises WireError."""

    __slots__ = ()

    def __init__(self, data: bytes, bit_len: int):
        self.raw, self.pos, self.end = data, 0, bit_len

    def tell(self) -> int:
        return self.pos

    def read_bits(self, n: int) -> int:
        """`n` bits LSB first. A short read leaves the position at the end
        and raises EOFError; a declared length past the buffer raises
        IndexError (aborting the conversion) where a slice would pad zeros."""
        start = self.pos
        stop = min(start + n, self.end)
        if stop > start and stop > len(self.raw) * 8:
            raise IndexError("index out of range")
        if start + n > self.end:
            self.pos = self.end
            raise EOFError
        return self._next(n)

    def read_int_packed(self) -> int:
        """Bound IntPacked to u32, retaining this port's short-read exception."""
        try:
            return self.packed()
        except WireError as exc:
            if exc.args[0] == self.TRUNCATED:
                raise EOFError from exc
            raise

    def read_f32(self) -> float:
        value = _struct.unpack('<f', _struct.pack('<I', self.read_bits(32)))[0]
        if not math.isfinite(value):
            raise ValueError("non-finite effect scalar")
        return value

    def read_f64(self) -> float:
        return _struct.unpack('<d', _struct.pack('<Q', self.read_bits(64)))[0]

    def skip_bits(self, n: int):
        self.pos = min(self.pos + n, self.end)


def _read_effect_vector(r: _BitReader):
    # Left to right: a short read on y or z stops where sequential reads would.
    vector = (r.read_f64(), r.read_f64(), r.read_f64())
    if not all(map(math.isfinite, vector)):
        raise ValueError("non-finite effect vector")
    return vector


class _EffectArraySpec(NamedTuple):
    """How to read one of the three effect value arrays: same wire shape,
    different tag/value handles (the containing struct's own, hence not
    contiguous) and value reader."""

    tag_handle: int
    value_handle: int
    read_value: object


_EFFECT_FLOATS = _EffectArraySpec(7, 8, _BitReader.read_f32)
_EFFECT_VECTORS = _EffectArraySpec(11, 12, _read_effect_vector)
_EFFECT_OBJECTS = _EffectArraySpec(15, 16, _BitReader.read_int_packed)


def _read_leaf(read, payload: _BitReader):
    """The value that exactly fills its declared window, else None: Rust rejects
    an under-read (a widened member) as it does an over-read."""
    try:
        value = read(payload)
    except (EOFError, ValueError):
        return None
    return value if payload.pos == payload.end else None


def _decode_effect_elements(data: bytes, bit_count: int, spec: _EffectArraySpec,
                            tally=None):
    """Decode one effect value array -> list of (tag_index, value) tuples.

    Read each known handle once. Repetition invalidates its slot, while
    independent slots can still contribute to the partial shot.
    """
    r = _BitReader(data, bit_count)
    try:
        count = r.read_int_packed()
    except (EOFError, ValueError):
        count = None
    # No count, or one past Rust's MAX_ARRAY_COUNT (256), still reaches the
    # residual check; count 0 enters the loop to consume Rust's terminator.
    framed = count is not None and count <= 256
    elements = [(None, None)] * count if framed else []
    deviation = not framed
    array_end = count == 0
    previous = -1
    while framed and r.pos < r.end:
        try:
            enc_idx = r.read_int_packed()
        except (EOFError, ValueError):
            deviation = True
            break
        if enc_idx == 0:
            array_end = True
            if r.end - r.pos == 8:
                try:
                    if r.read_int_packed() != 0:
                        deviation = True
                except (EOFError, ValueError):
                    deviation = True
            break
        idx = enc_idx - 1
        if idx >= count:
            deviation = True
            break
        if idx <= previous:
            deviation = True
        previous = idx
        tag = val = None
        seen = set()
        repeated = False
        element_end = False
        while r.pos < r.end:
            try:
                enc_h = r.read_int_packed()
            except (EOFError, ValueError):
                break
            if enc_h == 0:
                element_end = True
                break
            handle = enc_h - 1
            if handle in seen:
                repeated = deviation = True
            elif handle in (spec.tag_handle, spec.value_handle):
                seen.add(handle)
            else:
                deviation = True
            try:
                payload_bits = r.read_int_packed()
            except (EOFError, ValueError):
                break
            if payload_bits > r.end - r.pos:
                break
            payload = r.take(payload_bits)
            if repeated:
                continue
            if handle == spec.tag_handle:
                read = _read_leaf(_BitReader.read_int_packed, payload)
                if read is None:
                    deviation = True
                else:
                    tag = read
            elif handle == spec.value_handle:
                read = _read_leaf(spec.read_value, payload)
                if read is None:
                    deviation = True
                else:
                    val = read
        if not element_end:
            deviation = True
        elements[idx] = (None, None) if repeated else (tag, val)
    if deviation or not array_end or r.pos < r.end:
        bump(tally, "effect_framing_deviations")
    # A declared slot missing either half, never visited or lost mid-read, is
    # a pair `_decode_effect_blob` drops.
    half_read = sum(1 for tag, val in elements if tag is None or val is None)
    if half_read:
        bump(tally, "effect_half_read_pairs", half_read)
    # Any bit left is Rust's `ResidualBits`: bit_count is exact, not padded.
    if r.pos < r.end:
        bump(tally, "effect_array_residual_bits")
    return elements


def _decode_effect_blob(blob: EffectBlob | None, spec: _EffectArraySpec,
                        tag_table: dict, tally=None) -> dict:
    """Decode one effect blob into {tag_name: value}; an absent blob is {}.

    Half-read pairs are dropped, counted by `_decode_effect_elements`: a
    missing `FiringState.AttackVector.N` is how `build_shot_event` notices.
    """
    if blob is None:
        return {}
    decoded = {}
    for tag_idx, val in _decode_effect_elements(blob.data, blob.bit_count, spec,
                                                tally):
        if tag_idx is not None and val is not None:
            tag = tag_table.get(tag_idx, str(tag_idx))
            if tag in decoded:
                bump(tally, "effect_duplicate_tags")
            decoded[tag] = val
    return decoded


def _decode_rotation_short(data: bytes, bit_count: int):
    """Each axis has a presence bit followed by an optional 16-bit angle."""
    try:
        reader = Bits(data, bit_count)
        angles = {axis: reader.read(16) * 360.0 / 65536.0 if reader.read(1) else 0.0
                  for axis in ("pitch", "yaw", "roll")}
        return None if reader.remaining() else angles
    except WireError:
        return None


def _shot_geometry(params, handle):
    """Keep typed geometry or decode a whole untyped field without changing its RPC."""
    value = params.get(handle)
    if not isinstance(value, dict) or ("Data" not in value and "BitCount" not in value):
        return value
    try:
        raw = base64.b64decode(value.get("Data"), validate=True)
    except (TypeError, ValueError):
        return None
    bits = value.get("BitCount")
    if handle == "248":
        return _vec3(*_struct.unpack("<3d", raw)) if valid_window(raw, bits, 192) else None
    return _decode_rotation_short(raw, bits)


# Shot events
class EffectBlob(NamedTuple):
    """One undecoded value array and the bit length the parser declared:
    len(data) * 8 would decode up to 7 padding bits as data."""

    data: bytes
    bit_count: int


class EffectBlobs(NamedTuple):
    """The three undecoded value arrays a shot RPC may carry. Any may be absent."""

    floats: EffectBlob | None = None
    objects: EffectBlob | None = None
    vectors: EffectBlob | None = None


class ShotContext(NamedTuple):
    """Per-replay lookups every shot event needs; with empty GUID tables the
    equippable is null and fire_mode is "unknown" unless SourceID names
    alternate fire (a server-world effect's does not)."""

    tag_table: dict
    guid_outer: dict = {}
    guid_path: dict = {}
    guid_class: dict = {}


_ATTACK_PREFIX = "FiringState.AttackVector."
_ATTACK_KEYS = tuple(f"{_ATTACK_PREFIX}{i}" for i in range(1, 16))


def _wire_bool(value, absent: bool, tally):
    """A wire bool, `absent` when not sent; an untyped {BitCount, Data} blob
    passes through, since bool() of it would publish a zero bit as true."""
    if value is None:
        return absent
    if isinstance(value, dict):
        bump(tally, "untyped_shot_booleans")
    return bool(value) if isinstance(value, int) else value


def _shot_call_values(params: dict, tally) -> dict:
    """The shot members taken from the RPC's own parameters, in output order."""
    start_time = params.get("StartMovementTime")
    alliance = params.get("AllianceFilter")
    # Only an int is an enum ordinal; anything else (the {BitCount, Data} blob
    # of an untyped field) passes through unchanged, like every shot param.
    if type(alliance) is int:
        alliance = ALLIANCE_MAP.get(alliance, f"alliance_unknown_{alliance}")
    return {
        "effect_id": params.get("EffectID"),
        # Float32 (as is random_seed): the reference prints the shortest
        # round-trip (12.780108), not the widened value.
        "start_movement_time": f32_shortest(start_time)
        if isinstance(start_time, float) else start_time,
        "source_id": params.get("SourceID"),
        "is_local_effect": _wire_bool(params.get("bLocalEffect"), False, tally),
        "is_transient": _wire_bool(params.get("bTransient"), True, tally),
        "wait_on_replication_actor": params.get("WaitOnReplicationActor") or 0,
        # Null when absent, as in the reference: a default merges two states.
        "alliance_filter": alliance,
        "location": _parse_vector_or_zero(_shot_geometry(params, "248"), tally),
        "rotation": _parse_rotation(_shot_geometry(params, "249"), tally),
    }


def _shot_effect_values(floats: dict, objects: dict, vectors: dict, tally) -> dict:
    """The shot members decoded from the three effect blobs, in output order."""
    def integral(key):
        value = floats.get(key)
        if value is not None and value != int(value):
            raise ValueError(f"fractional shot count for {key}")
        return None if value is None else int(value)

    attack = [{"x": x, "y": y, "z": z} for x, y, z in
              (vectors[key] for key in _ATTACK_KEYS if key in vectors)]
    if len(vectors) > len(attack):
        bump(tally, "shot_attack_vectors_unpublished", sum(
            key.startswith(_ATTACK_PREFIX) and key not in _ATTACK_KEYS for key in vectors))
    random_seed = floats.get("FiringState.RandomSeed")
    tracer_opt = floats.get("FiringState.TracerOption")
    if tracer_opt is not None:
        tracer_opt = int(tracer_opt) if tracer_opt == int(tracer_opt) else tracer_opt
    return {
        "ammo_remaining": integral("FiringState.AmmoRemaining"),
        # Null when absent: a default of 1 would rewrite a genuine 0, and
        # compute_metrics.py reads it with no default of its own.
        "num_projectiles": integral("FiringState.NumProjectiles"),
        "random_seed": f32_shortest(random_seed)
        if isinstance(random_seed, float) else random_seed,
        "tracer_option": tracer_opt,
        "burst_shot_number": floats.get("FiringState.BurstShotNumber"),
        "yaw_switch": floats.get("FiringState.YawSwitch"),
        "firing_player_state": objects.get("FiringState.FiringPlayerState"),
        "firing_state": objects.get("FiringState.FiringState"),
        "attack_vectors": attack,
    }


def _shot_equippable(ctx: ShotContext, firing_state) -> dict | None:
    """FiringState's outer is the gun; null, never guessed, when the chain does
    not reach a known equippable."""
    if not firing_state:
        return None
    hit = _resolve_equippable(firing_state, ctx.guid_outer, ctx.guid_path,
                              ctx.guid_class)
    if hit is None:
        return None
    owner_guid, name, category, class_path = hit
    return {"net_guid": owner_guid, "name": name, "category": category,
            "class_path": class_path}


def build_shot_event(
    ctx: ShotContext,
    time_ms, packet_id, actor_net_guid, object_net_guid, channel_index,
    scalar_params: dict, blobs: EffectBlobs, tally=None,
) -> dict:
    """A valorant_shot_received event from one effect RPC's params, always: a
    server-world effect has no firing state and
    comes out with a null equippable and fire_mode "unknown", as the
    reference emits it; valplay's affected sections guard on
    firing_player_state or attack_vectors."""
    tag_table = ctx.tag_table
    floats = _decode_effect_blob(blobs.floats, _EFFECT_FLOATS, tag_table, tally)
    objects = _decode_effect_blob(blobs.objects, _EFFECT_OBJECTS, tag_table, tally)
    vectors = _decode_effect_blob(blobs.vectors, _EFFECT_VECTORS, tag_table, tally)

    call = _shot_call_values(scalar_params, tally)
    effect = _shot_effect_values(floats, objects, vectors, tally)
    firing_state = effect["firing_state"]
    fire_mode, fire_mode_evidence = _resolve_fire_mode(
        firing_state, call["source_id"], ctx.guid_outer, ctx.guid_path)

    shot = {
        **call,
        **effect,
        # An equippable GUID in the blob: never populated (0 of 2,647 shots).
        "effect_equippable": None,
        "equippable": _shot_equippable(ctx, firing_state),
        "fire_mode": fire_mode,
        "fire_mode_evidence": fire_mode_evidence,
    }

    return {
        "type": "valorant_shot_received",
        "time_ms": time_ms,
        "packet_id": packet_id,
        "actor_net_guid": actor_net_guid,
        # fields.parquet's values, as the reference has them.
        "object_net_guid": object_net_guid,
        "channel": channel_index,
        "shot": shot,
    }
