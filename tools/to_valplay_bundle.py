"""Convert a vrfkit Parquet export into a valplay-compatible NDJSON bundle.

Writes the events.ndjson, movement.ndjson and manifest.json that valplay's
compute_metrics.py consumes; only the serialization is bridged, no metric is
reimplemented. Replicated properties group by (packet_id, actor, object,
group_path) into export_group_received events; RPCs (group_path contains
'_ClassNetCache') use the same identity plus handle, time and channel. Repeated
parameter declarations or a restart at a known first parameter split calls.
A shot RPC also becomes a valorant_shot_received event: its effect blobs are
decoded with the manifest's gameplay-tag table, and the gun is the
FiringState subobject's outer (net_guids.parquet) named from its class path
(actors.parquet, equippable_table.py).

Usage:
    python tools/to_valplay_bundle.py <vrfkit_export_dir> [-o <output_dir>]
"""

from __future__ import annotations

import argparse
import array
import base64
import gc
import hashlib
import json
import math
import os
import re
import struct as _struct
import sys
import tempfile
import time
from collections import Counter, deque
from functools import lru_cache
from pathlib import Path, PureWindowsPath
from typing import NamedTuple

try:
    import pyarrow as pa
    import pyarrow.compute as pc
    import pyarrow.parquet as pq
    import numpy
except ImportError:
    sys.exit("pyarrow and numpy are required: pip install pyarrow numpy")

sys.path.insert(0, str(Path(__file__).parent))
import arrow_json  # noqa: E402
from equippable_table import EQUIPPABLE_BY_PATH  # noqa: E402
from atomic_io import (best_effort_stderr, console, display_text, file_stamp, is_dir, is_file, is_link,  # noqa: E402
                       load_manifest, path_exists, path_lexists, remove_tree, require_descendant,
                       strict_json_loads)
from export_scan import declaration_groups, is_u32  # noqa: E402
from wire_bits import (MAX_ELEMENTS, Bits, WireError, column_rows, column_values, finite_vector_text,  # noqa: E402
                       read_net_guids, read_parquet, require_projection, require_text_columns,
                       uint32_column, valid_window)


# ---------------------------------------------------------------------------
# Constants and lookup tables
# ---------------------------------------------------------------------------

# Outer-chain hop cap (real chains are one hop): a cycle cannot hang a walk.
MAX_OUTER_DEPTH = 16

# vrf-export's reserved field name for a whole unresolved ClassNetCache block:
# preservation data, excluded before grouping (its path need not carry the suffix).
UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME = (
    "__vrfkit_unresolved_class_net_cache_payload__"
)

# Separates an RPC group from a property group. Both constants are pinned by
# crates/vrfkit/tests/adapter_contract.rs: a drift reclassifies every RPC.
CLASS_NET_CACHE_SUFFIX = "_ClassNetCache"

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

# Array fields whose consumer bit-decodes the blob itself (valplay's
# collect_round_infos skips a non-dict), mapped to the TypeName the reference
# labels it with; the general rule keeps the decoded elements instead
# (CombatReport's `Rounds` needs them). The raw-blob rule, here and in
# `_RAW_SOURCED_RPC_PARAMS`: built from raw_bits whenever the row has them,
# typed or not (`_get_value` reports raw only when every typed column is null).
RAW_BLOB_PREFERRED = {
    "RoundInfos": "TArray<FAresPlayerRoundInfo>",
}

# The two damage RPCs by function name.
DAMAGE_RPC_NAMES = frozenset({
    "MulticastNotifyDamage_Point",
    "MulticastNotifyDamage_Base",
})

# Damage RPC parameters the reference bundle emits as labelled blobs, and
# rpc_received keeps as blobs, although the parser types them (ObjectNetGuid).
DEATH_MONTAGE_BLOB_PARAMS = frozenset({
    "DeathMontageEffectOverride",
    "DeathMontageEffectOverrideContext",
})

# RPC parameters built from raw_bits by the raw-blob rule, so typing one
# upstream cannot swap its blob for a value its consumer cannot read: the shot
# effect arrays (`_decode_effect_elements` needs the exact window), a damage
# RPC's LifeChangeEvents (valplay's `_decode_remaining_hp` reads only bits)
# and the death-montage pair. valplay reads either shape of its other
# RETAINED_RAW_BLOB_KEYS.
_RAW_SOURCED_RPC_PARAMS = {
    "ReplayPlayContinuousEffectAtLocation":
        frozenset({"FloatValues", "ObjectValues", "VectorValues"}),
    **dict.fromkeys(DAMAGE_RPC_NAMES,
                    DEATH_MONTAGE_BLOB_PARAMS | {"LifeChangeEvents"}),
}


# Replicated properties whose "(x,y,z)" value_str the reference emits as
# {x, y, z}. Listed by name, never sniffed: a value
# that merely looks like a vector is not evidence that it is one.
VECTOR_PROPERTIES = frozenset({
    "ReplicatedGravityDirection",
})


# Replicated properties the parser writes as a JSON object in value_str
# (FRepMovement fits no single column), listed by name: the overlay's only
# RepMovement name. Passed through untouched; `location` is in world units,
# and an export carrying location/100 is regenerated, never rescaled.
JSON_OBJECT_PROPERTIES = frozenset({
    "ReplicatedMovement",
})


# Damage RPC parameters carrying an FVector_NetQuantize* payload: DamageOrigin
# on the shared damage base, the four impact fields on point damage only.
DAMAGE_VECTOR_PARAMS = frozenset({
    "DamageOrigin",
    "DamageImpactLocation",
    "DamageImpactBoneRelativeLocation",
    "DamageDirection",
    "DamageImpactNormal",
})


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

# EAresRegionalDamage: the four observed strings match the reference; the
# three sentinels follow their rule ("_" before each capital, lowercase).
REGIONAL_DAMAGE_MAP = {
    0: "regional_damage__normal",
    1: "regional_damage__headshot",
    2: "regional_damage__legshot",
    3: "regional_damage__region_count",     # derived
    4: "regional_damage__invalid__radial",  # derived
    5: "regional_damage__invalid",
    6: "regional_damage__count_plus_one",   # derived
}


# Nested path parser: "Rounds[0].Reports[1].Interactions[2].DamageDealt"
# -> [("Rounds", 0), ("Reports", 1), ("Interactions", 2), ("DamageDealt", None)]
_PATH_RE = re.compile(r'([A-Za-z_][A-Za-z0-9_]*)(?:\[(\d+)\])?')


# ---------------------------------------------------------------------------
# Loss accounting
# ---------------------------------------------------------------------------
class _Tally(dict):
    """Every row this conversion dropped and every value it invented: counted,
    not raised (property key collisions are structural, tens of thousands per
    replay), because an uncounted drop here is invisible to every upstream
    check. The key set is fixed: `bump` on an unknown name raises KeyError.
    """

    #: counter -> the wording its summary line uses.
    REASONS = {
        "unnamed_property_rows":
            "property rows with no field name (value dropped)",
        "empty_property_rows":
            "named property rows with neither a value nor raw bits",
        "empty_rpc_parameters":
            "named RPC parameters with neither a value nor raw bits",
        "untyped_shot_booleans":
            "shot flags still represented by a raw blob",
        "effect_framing_deviations":
            "shot effect arrays with invalid framing or unreadable declared members",
        "unnamed_rpc_rows":
            "RPC rows with no field name (parameter dropped)",
        "unnamed_rpc_invocations":
            "RPC invocations dropped whole (no row supplied a name)",
        "rpc_param_collisions":
            "RPC parameters overwritten inside one invocation group",
        "property_key_collisions":
            "property values overwritten by a same-named row in one event",
        "unparsable_path_segments":
            "field-path segments kept as literal object keys",
        "payload_shape_conflicts":
            "payload values destroyed by a row of an incompatible shape",
        "multi_typed_rows":
            "rows with more than one typed column set (extras discarded)",
        "fabricated_shot_locations":
            "shot locations fabricated as the world origin",
        "fabricated_shot_rotations":
            "shot rotations fabricated as (0,0,0), indistinguishable from a "
            "real aim of world +X",
        "effect_half_read_pairs":
            "shot effect (tag, value) pairs with one half unreadable "
            "(pair dropped, e.g. a missing FiringState.AttackVector.N)",
        "effect_array_residual_bits":
            "shot effect blobs with bits left over after decoding "
            "(framing did not end where this parse expected)",
        "empty_gameplay_tag_table":
            "shots decoded with no gameplay-tag table (fields keyed by index)",
        "events_time_ms_regressions":
            "events whose time_ms is lower than the line before (tie-break unsound)",
        "upstream_row_count_disagreement":
            "row counts the export declared that its own tables contradict",
        "unknown_actor_lifecycle_events":
            "actors.event values this adapter has no event type for "
            "(published as actor_lifecycle_unknown)",
        "non_finite_movement_rows":
            "movement rows written with a non-finite value (spelled "
            "Infinity/NaN; strict JSON parsers reject the line)",
        "raw_blobs_unavailable":
            "wire blobs a consumer decodes itself (RoundInfos, RPC array "
            "parameters, shot effect arrays) that could not be built: the row "
            "had no raw bits, or only its decoded members arrived",
        "damaged_bone_undecoded":
            "DamagedBone values the parser could not decode (published as "
            "null, never guessed from the raw bytes)",
        "non_finite_event_values":
            "NaN/Infinity numbers written to events.ndjson (strict JSON "
            "parsers reject their lines)",
        "effect_duplicate_tags":
            "shot effect values replaced by a later value of the same tag",
        "shot_attack_vectors_unpublished":
            "shot attack vectors numbered outside 1 to 15 (not published)",
    }

    def __init__(self):
        super().__init__((name, 0) for name in self.REASONS)

    def bump(self, name: str, n: int = 1) -> None:
        self[name] = self[name] + n

    @property
    def total(self) -> int:
        return sum(self.values())

    def lines(self) -> list[str]:
        """One line per counter, zeros included: a line printed only when
        non-zero cannot tell "nothing was lost" from "this stopped running"."""
        return [f"  {name}: {self[name]:,} -- {reason}"
                for name, reason in self.REASONS.items()]


def _bump(tally, name: str, n: int = 1) -> None:
    """Increment a counter; a `None` tally is a no-op, so leaf helpers stay
    callable alone."""
    if tally is not None:
        tally.bump(name, n)


# ---------------------------------------------------------------------------
# Scalar and vector formatting: three load-bearing precision policies, each
# named by its function.
# ---------------------------------------------------------------------------
def _f32_shortest(value):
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


#: One reused encoder: `json.dumps` with kwargs builds one per call (1.8 s).
_JSON = json.JSONEncoder(separators=(',', ':'), ensure_ascii=True)
#: `_JSON` that raises ValueError on NaN and Infinity: detecting them costs nothing.
_FINITE_JSON = json.JSONEncoder(separators=(',', ':'), ensure_ascii=True, allow_nan=False)


def _event_json(value, tally: "_Tally") -> str:
    """`_JSON.encode(value)` for events.ndjson, counting its non-finite numbers
    one by one; the same letters inside a string do not count."""
    try:
        return _FINITE_JSON.encode(value)
    except ValueError:
        text = _JSON.encode(value)
        found = []
        json.loads(text, parse_constant=found.append)
        tally.bump("non_finite_event_values", len(found))
        return text


#: The movement record as `_JSON.encode` wrote its dict, one `%s` per slot:
#: time_ms, character_net_guid, then `_MOVEMENT_COLUMNS[3:]` in order.
_MOVEMENT_LINE = (
    '{"time_ms":%s,"shooter_character_net_guid":%s,'
    '"position":{"x":%s,"y":%s,"z":%s},'
    '"velocity":{"x":%s,"y":%s,"z":%s},'
    '"yaw":%s,"pitch":%s}\n'
)

#: Complete packets may extend the input window. Text joins stay bounded
#: even on a giant packet or a file with shuffled packet ids.
_MOVEMENT_BATCH_ROWS = 1 << 16
_MOVEMENT_BLOCK_ROWS = 1 << 12


def _json_scalar_column(arr, *, shorten=False):
    """The JSON text of a 1-D numpy float array, once per distinct value.

    Returns ``(texts, inverse)``: a pa.string() array of each distinct value's
    text and a pa.int32() array mapping every row to it, so
    `texts.take(inverse)` is the column's text with no Python object per row.
    The columns are quantized: few distinct values per column.

    The contract is per value (`MovementTextRuleTests`): `_JSON.encode(
    _f32_shortest(v))` with `shorten=True`, else `_JSON.encode(v)`,
    `Infinity`/`NaN` included. Unique over bit patterns, so -0.0 keeps its
    sign. The export's float32 columns share the Arrow formatter with the
    JSONL writer. Positions and velocities always use float32 precision,
    even in a foreign table with double-precision columns.
    """
    if arr.dtype.kind != "f" or arr.dtype.itemsize not in (4, 8):
        # The bit-pattern view needs a same-width unsigned type.
        raise TypeError(f"_json_scalar_column wants float32/float64, got {arr.dtype}")
    if arr.shape[0] > numpy.iinfo(numpy.int32).max:
        # The int32 inverse would wrap and point rows at wrong texts.
        raise ValueError(f"{arr.shape[0]:,} rows is more than an int32 index can address")
    if shorten and arr.dtype.itemsize == 8:
        # Narrow once, before choosing positional or exponential spelling.
        # An overflowing finite input would otherwise evade the loss tally.
        with numpy.errstate(over="ignore", invalid="ignore"):
            narrowed = arr.astype(numpy.float32)
        if (numpy.isfinite(arr) & ~numpy.isfinite(narrowed)).any():
            raise ValueError("movement coordinate outside the float32 range")
        arr = narrowed
    if arr.dtype.itemsize == 4:
        return arrow_json.float32_tokens(
            pa.array(arr), _JSON.encode, shorten=_f32_shortest if shorten else None)

    return arrow_json.float64_tokens(pa.array(arr), _JSON.encode)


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


def _parse_vector_or_none(val):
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
    parsed = _parse_vector_or_none(val)
    if parsed is None:
        _bump(tally, "fabricated_shot_locations")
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
    _bump(tally, "fabricated_shot_rotations")
    return {"pitch": 0, "yaw": 0, "roll": 0}


# ---------------------------------------------------------------------------
# NetGUID outer-chain resolution (weapon identity and fire mode)
# ---------------------------------------------------------------------------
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


def _load_net_guids(export_dir):
    """Read net_guids.parquet into (guid -> outer, guid -> path, row count);
    the count is the table's height, since both dicts drop rows, and a repeated
    GUID keeps its last row instead of failing the conversion."""
    guids, (paths, outers) = read_net_guids(export_dir, "path", "outer_net_guid")
    # Filter after selecting the last row, so a cleared outer can never
    # attach the current subobject to its old weapon.
    guid_outer = {g: o for g, o in dict(zip(guids, outers)).items() if o is not None}
    guid_path = {g: p for g, p in dict(zip(guids, paths)).items() if p}
    return guid_outer, guid_path, len(guids)


# ---------------------------------------------------------------------------
# Effect blob decoder (Python port of the Rust vrf-decode/src/effect.rs logic)
# ---------------------------------------------------------------------------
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

    ``spec.read_value`` must raise on a short read, not return a sentinel:
    a failed read leaves the earlier value untouched. Each leaf reader must
    end at its declared payload boundary. Keep usable pairs on malformed
    input. Count the affected blob once, independently of incomplete pairs
    and residual bits.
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
        fields = 0
        element_end = False
        while r.pos < r.end:
            try:
                enc_h = r.read_int_packed()
            except (EOFError, ValueError):
                break
            if enc_h == 0:
                element_end = True
                break
            fields += 1
            if fields > 8:  # vrf-decode MAX_FIELDS_PER_ELEMENT
                deviation = True
            handle = enc_h - 1
            try:
                payload_bits = r.read_int_packed()
            except (EOFError, ValueError):
                break
            if payload_bits > r.end - r.pos:
                break
            payload = r.take(payload_bits)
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
        elements[idx] = (tag, val)
    if deviation or not array_end or r.pos < r.end:
        _bump(tally, "effect_framing_deviations")
    # A declared slot missing either half, never visited or lost mid-read, is
    # a pair `_decode_effect_blob` drops.
    half_read = sum(1 for tag, val in elements if tag is None or val is None)
    if half_read:
        _bump(tally, "effect_half_read_pairs", half_read)
    # Any bit left is Rust's `ResidualBits`: bit_count is exact, not padded.
    if r.pos < r.end:
        _bump(tally, "effect_array_residual_bits")
    return elements


def _decode_effect_blob(blob: _EffectBlob | None, spec: _EffectArraySpec,
                        tag_table: dict, tally=None) -> dict:
    """Decode one effect blob into {tag_name: value}; an absent blob is {}.

    Half-read pairs are dropped, counted by `_decode_effect_elements`: a
    missing `FiringState.AttackVector.N` is how `_build_shot_event` notices.
    """
    if blob is None:
        return {}
    decoded = {}
    for tag_idx, val in _decode_effect_elements(blob.data, blob.bit_count, spec,
                                                tally):
        if tag_idx is not None and val is not None:
            tag = tag_table.get(tag_idx, str(tag_idx))
            if tag in decoded:
                _bump(tally, "effect_duplicate_tags")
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


# ---------------------------------------------------------------------------
# Shot events
# ---------------------------------------------------------------------------
class _EffectBlob(NamedTuple):
    """One undecoded value array and the bit length the parser declared:
    len(data) * 8 would decode up to 7 padding bits as data."""

    data: bytes
    bit_count: int


class _EffectBlobs(NamedTuple):
    """The three undecoded value arrays a shot RPC may carry. Any may be absent."""

    floats: _EffectBlob | None = None
    objects: _EffectBlob | None = None
    vectors: _EffectBlob | None = None


class _ShotContext(NamedTuple):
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
        _bump(tally, "untyped_shot_booleans")
    return bool(value) if isinstance(value, int) else value


def _shot_call_values(params: dict, tally) -> dict:
    """The shot members taken from the RPC's own parameters, in output order."""
    start_time = params.get("StartMovementTime")
    alliance = params.get("AllianceFilter")
    # Only an int is an enum ordinal; anything else (the {BitCount, Data} blob
    # of an untyped field) passes through unchanged, like every shot param.
    if isinstance(alliance, int):
        alliance = ALLIANCE_MAP.get(alliance, f"alliance_unknown_{alliance}")
    return {
        "effect_id": params.get("EffectID"),
        # Float32 (as is random_seed): the reference prints the shortest
        # round-trip (12.780108), not the widened value.
        "start_movement_time": _f32_shortest(start_time)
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
        return None if value is None else int(value)

    attack = [{"x": x, "y": y, "z": z} for x, y, z in
              (vectors[key] for key in _ATTACK_KEYS if key in vectors)]
    if len(vectors) > len(attack):
        _bump(tally, "shot_attack_vectors_unpublished", sum(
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
        "random_seed": _f32_shortest(random_seed)
        if isinstance(random_seed, float) else random_seed,
        "tracer_option": tracer_opt,
        "burst_shot_number": floats.get("FiringState.BurstShotNumber"),
        "yaw_switch": floats.get("FiringState.YawSwitch"),
        "firing_player_state": objects.get("FiringState.FiringPlayerState"),
        "firing_state": objects.get("FiringState.FiringState"),
        "attack_vectors": attack,
    }


def _shot_equippable(ctx: _ShotContext, firing_state) -> dict | None:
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


def _build_shot_event(
    ctx: _ShotContext,
    time_ms, packet_id, actor_net_guid, object_net_guid, channel_index,
    scalar_params: dict, blobs: _EffectBlobs, tally=None,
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


# ---------------------------------------------------------------------------
# Combat report leaf labels
#
# The parser labels each flattened array leaf with the name the replay
# declares, wrong for this bundle twice over: compute_metrics.py reads the
# reference's names (the wire spells six differently, e.g. bDidKill and
# Riot's DamageRecieved), and declared names repeat within one element
# (HUDConfig at eight positions: keyed by name, 3,405 of 02d4d478's 20,298
# payload paths would merge). Resolve handles through this replay's declarations
# to the reference's member names; unknown members remain `_h{handle}`.
# ---------------------------------------------------------------------------
COMBAT_REPORT_GROUP = "CombatReportComponent"
TAG_GROUP = "NetworkGameplayTagNodeIndex"

# Legacy handle -> the member name the reference format uses. Leaf handles only: the
# containers (4 Reports, 10 Interactions, 26 DealtInteractions,
# 61 ReceivedInteractions, 44/79 Regions) keep the parser's schema names.
COMBAT_REPORT_REFERENCE_NAMES = {
    3: "RoundNumber",              # wire: RoundNum
    5: "RoundNumber",
    11: "Subject",                 # wire: ParticipantSubject
    12: "Team",                    # wire: ParticipantTeamName
    13: "CharacterIcon",           # wire: ParticipantCharacterIcon
    18: "DamageDealt",
    19: "HitsDealt",
    20: "DamageReceived",          # wire: DamageRecieved (Riot's typo)
    21: "HitsReceived",            # wire: HitsRecieved (Riot's typo)
    22: "DidKill",                 # wire: bDidKill
    23: "AssistType",
    24: "KillerPlayerState",       # wire: ParticipantsKillerState
    25: "WasKiller",               # wire: bWasKiller
    45: "Region",
    46: "Hits",
    47: "Damage",
    48: "IsWallPen",               # wire: bIsWallPen
    49: "IsKill",                  # wire: bIsKill
    50: "DestroyedArmor",
    80: "Region",
    81: "Hits",
    82: "Damage",
    83: "IsWallPen",               # wire: bIsWallPen
    84: "IsKill",                  # wire: bIsKill
    85: "DestroyedArmor",
    96: "CombatReportIndex",
    98: "ResurrectorPlayerState",
    103: "Died",                   # wire: bDied
}


# Sub-array container handles: such a row already carries the walker's schema
# name, the reference's spelling, and is left alone.
COMBAT_REPORT_CONTAINER_HANDLES = frozenset({4, 10, 26, 44, 61, 79})


COMBAT_REPORT_WIRE_NAMES = {name: name for name in COMBAT_REPORT_REFERENCE_NAMES.values()}
COMBAT_REPORT_WIRE_NAMES.update({
    "DamageIcon": "DamageIcon",
    "RoundNum": "RoundNumber", "ParticipantSubject": "Subject",
    "ParticipantTeamName": "Team", "ParticipantCharacterIcon": "CharacterIcon",
    "DamageRecieved": "DamageReceived", "HitsRecieved": "HitsReceived",
    "bDidKill": "DidKill", "ParticipantsKillerState": "KillerPlayerState",
    "bWasKiller": "WasKiller", "bIsWallPen": "IsWallPen", "bIsKill": "IsKill",
    "bDied": "Died",
})
COMBAT_REPORT_CONTAINER_NAMES = frozenset({
    "Reports", "Interactions", "DealtInteractions", "ReceivedInteractions", "Regions",
})


def _declared_names(manifest: dict, *, include_tags=False) -> dict[str, dict[int, str]]:
    """Resolve the handles used by combat reports and optionally gameplay tags.

    Legacy exports can omit declarations. An ambiguous declaration cannot
    safely use the legacy table since adding a member shifts later handles.
    """
    names = {}
    if manifest.get("net_field_export_groups") is None:
        return names
    for path, fields in declaration_groups(manifest, allow_missing_fields=True):
        if COMBAT_REPORT_GROUP not in path and not (include_tags and path == TAG_GROUP):
            continue
        if path in names:
            raise ValueError(f"duplicate declaration for {path}")
        table = names[path] = {}
        for field in fields:
            handle, name = field.get("handle"), field.get("name")
            if type(handle) is not int or not 0 <= handle < 1 << 32 or handle in table:
                raise ValueError(f"invalid or repeated handle in {path}")
            if not isinstance(name, str) and (name is not None or path == TAG_GROUP):
                raise ValueError(f"invalid name in {path}")
            table[handle] = (name if path == TAG_GROUP else
                             COMBAT_REPORT_WIRE_NAMES.get(name, f"_h{handle}"))
    return names


def _combat_report_leaf_name(group_path: str, field_name: str, handle,
                             declared_names=None) -> str:
    """Normalize regional containers and resolve the leaf's reference name.

    Synthesized raw tails and depth-limit container rows keep their leaf label.
    """
    if not group_path or COMBAT_REPORT_GROUP not in group_path:
        return field_name
    if not field_name.startswith("Rounds["):
        return field_name
    # The schema may use the wire's container spelling; the bundle has always
    # called both regional arrays Regions, independently of their handles.
    regional_layout = ".RegionalDamageInteractions[" in field_name
    field_name = field_name.replace(".RegionalDamageInteractions[", ".Regions[")
    if field_name.endswith(".RegionalDamageInteractions"):
        field_name = field_name[:-len("RegionalDamageInteractions")] + "Regions"
    head, dot, leaf = field_name.rpartition(".")
    if not dot:
        return field_name
    if leaf == "_raw" or leaf in COMBAT_REPORT_CONTAINER_NAMES:
        return field_name
    if declared_names is not None and group_path in declared_names:
        name = declared_names[group_path].get(handle, f"_h{handle}")
    elif regional_layout:
        # These rows name a newer regional layout even when the manifest lacks
        # descriptors. Never assign an old handle's meaning to its shifted leaf.
        name = COMBAT_REPORT_WIRE_NAMES.get(leaf, f"_h{handle}")
    else:
        if handle in COMBAT_REPORT_CONTAINER_HANDLES:
            return field_name
        name = COMBAT_REPORT_REFERENCE_NAMES.get(handle, f"_h{handle}")
    return head + dot + name


# ---------------------------------------------------------------------------
# Field rows -> nested payloads
# ---------------------------------------------------------------------------
def _bool_property_name(field_name: str) -> str:
    """Strip the 'b' of a boolean property name ('bUltimateActive' ->
    'UltimateActive'), as the reference format does and compute_metrics.py expects."""
    if field_name.startswith('b') and len(field_name) > 1 and field_name[1].isupper():
        return field_name[1:]
    return field_name


@lru_cache(maxsize=4096)
def _parse_field_path_cached(path: str):
    """Parse one path: `(parts, unparsable_segment_count)`, memoised (a
    replay's ~520k parses cover a few thousand distinct paths). The caller
    bumps the tally on every call, so cache hits cannot under-count."""
    parts = []
    unparsable = 0
    for seg in path.split('.'):
        m = _PATH_RE.fullmatch(seg)
        if m:
            name = m.group(1)
            idx = int(m.group(2)) if m.group(2) is not None else None
            if idx is not None and idx >= MAX_ELEMENTS:
                raise ValueError("fields.parquet array index exceeds the wire limit")
            parts.append((name, idx))
        else:
            # Bare handle numbers ("248") and Blueprint names with spaces are
            # literal keys; a bracket means unread subscripts, and is counted.
            if '[' in seg or ']' in seg:
                unparsable += 1
            parts.append((seg, None))
    return tuple(parts), unparsable


@lru_cache(maxsize=4096)
def _container_names(path: str) -> tuple:
    """Every prefix of `path` ending at a '[': the containers its row implies."""
    return tuple(path[:i] for i, c in enumerate(path) if c == '[')


def _parse_field_path(path: str, tally=None):
    """Parse a dot-separated field path with optional array indices."""
    parts, unparsable = _parse_field_path_cached(path)
    if unparsable:
        _bump(tally, "unparsable_path_segments", unparsable)
    return list(parts)


class _InjectedIndex(int):
    """A synthetic array label, distinct from a real Index of the same value."""


class _Node(dict):
    """A dict `_set_nested` built to hold rows' members. The type tells it
    from a row's own dict value (a raw blob, a vector): a row replacing
    members restructures the key, one replacing a value overwrites it."""

    __slots__ = ()


def _count_overwrite(tally, previous) -> None:
    """Count a row's value replacing `previous`, something already present,
    under the one reason that describes it: members `_set_nested` built (a
    `_Node` or an array) are a shape conflict, any row's own value, typed or
    a raw blob, a same-named overwrite. An empty `_Node` is an array filler
    and holds nothing."""
    if isinstance(previous, (_Node, list)):
        if previous:
            _bump(tally, "payload_shape_conflicts")
    else:
        _bump(tally, "property_key_collisions")


def _set_nested(root: dict, parts: list, value, tally=None):
    """Set `value` at `parts` (a parsed flat path such as
    'Rounds[0].Reports[0].DamageDealt') in a nested dict/list payload.

    Arrays grow with None/_Node fillers, and each element gets an 'Index'
    equal to its subscript, as in the reference (compute_metrics dedups on
    it). A replacement counts once: rows disagreeing about a key's shape
    ('Foo' scalar, 'Foo.Bar' nested) are `payload_shape_conflicts`, a value
    landing on another row's value (a raw blob included)
    `property_key_collisions`. A deeper row reaching a row's own dict value,
    or a real `Index` row replacing the injected one, loses nothing.
    """
    obj = root
    last = len(parts) - 1
    for i, (name, idx) in enumerate(parts):
        is_last = i == last
        if idx is not None:
            arr = obj.setdefault(name, [])
            if not isinstance(arr, list):
                _bump(tally, "payload_shape_conflicts")
                arr = obj[name] = []
            while len(arr) <= idx:
                arr.append(None if is_last else _Node())
            if is_last:
                if arr[idx] is not None:
                    _count_overwrite(tally, arr[idx])
                arr[idx] = value
            else:
                if not isinstance(arr[idx], dict):
                    if arr[idx] is not None:
                        _bump(tally, "payload_shape_conflicts")
                    arr[idx] = _Node()
                if "Index" not in arr[idx]:
                    arr[idx]["Index"] = _InjectedIndex(idx)
                obj = arr[idx]
        elif is_last:
            if name in obj and not isinstance(obj[name], _InjectedIndex):
                _count_overwrite(tally, obj[name])
            obj[name] = value
        else:
            nxt = obj.setdefault(name, _Node())
            if not isinstance(nxt, dict):
                _bump(tally, "payload_shape_conflicts")
                nxt = obj[name] = _Node()
            obj = nxt


def _drop_padding_elements(node):
    """Remove the empty `_Node` fillers `_set_nested` appends to reach a
    sparse index: compute_metrics sorts `{t["Index"]: t for t in teams}`,
    which a filler's None key breaks. A genuine element carries at least its
    `Index`; `None` fillers in scalar arrays stay (the position IS the index).
    """
    if isinstance(node, dict):
        for value in node.values():
            _drop_padding_elements(value)
    elif isinstance(node, list):
        node[:] = [e for e in node if e or not isinstance(e, _Node)]
        for value in node:
            _drop_padding_elements(value)
    return node


def _get_value(typed, multiple, row_raw, row_bits, tally=None):
    """Count conflicting columns only on rows the consumer actually visits."""
    if multiple:
        _bump(tally, "multi_typed_rows")
    if typed is not None:
        return typed, False
    if row_raw is not None:
        return _raw_blob(row_raw, row_bits), True
    return None, False


def _raw_blob(row_raw, row_bits) -> dict:
    """The {BitCount, Data} blob of one row's raw bits, as the reference format
    has it. The one builder, so the key order (part of the bytes) has one source;
    a caller that labels the blob adds `TypeName` after these two."""
    if not isinstance(row_raw, (bytes, bytearray, memoryview)):
        raise ValueError("fields.parquet column 'raw_bits' must contain binary values")
    if row_bits is None:
        raise ValueError("fields.parquet column 'bit_count' is null for a raw blob")
    return {"BitCount": row_bits,
            "Data": base64.b64encode(row_raw).decode('ascii')}


def _count_unbuilt_blobs(blob_state, tally) -> None:
    """Count the raw-sourced fields one event needed and did not get.

    `blob_state` maps each raw-sourced field the event touched (container row
    or decoded member) to whether its blob was built. Counted per event and
    field, so members arriving without their blob count once.
    """
    if not blob_state:
        return
    unbuilt = sum(1 for built in blob_state.values() if not built)
    if unbuilt:
        tally.bump("raw_blobs_unavailable", unbuilt)


def _to_package_path(class_path: str) -> str:
    """Drop the `.ClassName_C` suffix, leaving the package path the
    reference's replication_class_path has: valplay's ability_usage and
    ability_detail key on `path.split("/")[-1]`."""
    slash = class_path.rfind("/")
    tail = class_path[slash + 1:]
    if "." not in tail:
        return class_path
    return class_path[: slash + 1] + tail.split(".", 1)[0]


# ---------------------------------------------------------------------------
# RPC parameter normalization
# ---------------------------------------------------------------------------
#: Damage RPC booleans the reference format spells without vrfkit's 'b' prefix.
_DAMAGE_PARAM_RENAMES = {
    "bDamageKilledTarget": "DamageKilledTarget",
    "bAliveAfterDamage": "AliveAfterDamage",
    "bIsWallPenetration": "IsWallPenetration",
    "bEquippableUsedZoomed": "EquippableUsedZoomed",
    "bEquippableUsedInFocusMode": "EquippableUsedInFocusMode",
}


def _rpc_param_pair(rpc_name: str, param: str, value, is_raw: bool,
                    tally=None) -> tuple | None:
    """Rename/reshape one RPC parameter to the reference format as
    ``(name, value)``; None drops it.

    Decoded array-child rows (`Name[...]`) are dropped for every RPC: the
    parent parameter's blob carries them, and a child arriving without its blob
    is counted by `_rpc_events`. Only the damage RPCs are reshaped.
    """
    if "[" in param:
        return None
    if rpc_name not in DAMAGE_RPC_NAMES:
        return param, value

    out_name = _DAMAGE_PARAM_RENAMES.get(param, param)
    if param == "RegionalDamage" and not is_raw:
        value = REGIONAL_DAMAGE_MAP.get(value, f"regional_damage__unknown_{value}")
    elif param in DAMAGE_VECTOR_PARAMS:
        # Quantized vectors as "(x,y,z)"; the reference emits {x, y, z}. An
        # unparseable one stays as it came: visibly absent beats a zero vector.
        parsed = _parse_vector_or_none(value)
        if parsed is not None:
            value = parsed
    elif param == "EquippableUsed":
        # The reference's ValorantEquippable shape, Name/ClassPath null (a
        # weapon instance has no NetGuidCache path; valplay resolves it from
        # actor_spawned); an undecoded value passes its bits through.
        if isinstance(value, int) and not is_raw:
            value = {
                "NetGuid": value,
                "Name": None,
                "ClassPath": None,
                "Category": "unknown",
            }
    elif param == "LifeChangeEvents" or param in DEATH_MONTAGE_BLOB_PARAMS:
        # The reference's labelled blob; the RPC loop builds it from raw_bits
        # typed or not, so `is_raw` means "the blob exists". Exact names: a
        # prefix match would also catch the 1-bit ...IsQueued bool.
        if is_raw and isinstance(value, dict):
            value["TypeName"] = param
    elif param == "DamagedBone" and is_raw:
        # Typed on every measured _Point row. A raw one is null and counted,
        # never rendered from the bytes: valplay's
        # `_bone_region` files None under "other" but raises on a dict.
        _bump(tally, "damaged_bone_undecoded")
        value = None
    return out_name, value


# ---------------------------------------------------------------------------
# Conversion phases
#
# A window ends only between packets. Its stable sort keeps events tying on
# (packet_id, time_ms) in phase order (actors, properties, RPCs, server
# timeline) and in the original append order inside each phase.
# ---------------------------------------------------------------------------
#: The bundle manifest's shape version. valplay's gate is an equality check
#: (scripts/parse_replays.py ADAPTER_SCHEMA_VERSION), so a bump refuses every
#: existing bundle until valplay re-pins VRFKIT_REF: bump only when a consumer
#: that ignores the change would MISREAD a bundle. A new event type or key is
#: not that (valplay matches exact types and ignores unknown keys), nor is a
#: removed `losses` key (valplay forwards `losses` without reading its keys).
BUNDLE_SCHEMA_VERSION = 2
BUNDLE_CONVERTER = "vrfkit/tools/to_valplay_bundle.py"
BUNDLE_FILES = ("manifest.json", "events.ndjson", "movement.ndjson")


def _upstream_row_check(declared, observed) -> dict:
    """One declared-vs-observed row count. `agrees` is `None`, not `True`,
    when nothing was declared: a manifest without accounting must not
    certify itself."""
    return {
        "declared": declared,
        "observed": observed,
        "agrees": None if declared is None else type(declared) is int and declared == observed,
    }


def _public_level_names(value):
    """The level roots (the map URL) through a two-field allowlist: the
    neighbouring ``game_specific_data`` header can hold account subjects and
    loadouts, so nothing else of the header crosses."""
    if not isinstance(value, list):
        return None
    levels = []
    for row in value:
        if not isinstance(row, dict):
            continue
        name = row.get("name")
        time_ms = row.get("time_ms")
        if not isinstance(name, str) or not name:
            continue
        if isinstance(time_ms, bool) or not isinstance(time_ms, int):
            continue
        if not 0 <= time_ms <= 0xFFFF_FFFF:
            continue
        levels.append({"name": name, "time_ms": time_ms})
    return levels


def _write_manifest(manifest: dict, output_dir: Path, adapter: dict):
    """Write the bundle manifest (docs/USAGE.md, "What the bundle manifest
    carries"): `quality` and `net_field_export_groups` VERBATIM and null when
    absent, never a plausible zero; the public `level_names_and_times`; and
    `adapter`, this process's own measurements, kept apart from upstream ones.
    """
    quality = manifest.get("quality")
    groups = manifest.get("net_field_export_groups")
    levels = _public_level_names(manifest.get("level_names_and_times"))
    out_manifest = {
        "replay_version": manifest.get("replay_version", "unknown"),
        # No default: compute_metrics.py reads it without one, so a 0 would
        # pass for a real match length.
        "duration_ms": manifest.get("duration_ms"),
        "replay_build": manifest.get("replay_build", ""),
        "replay_changelist": manifest.get("replay_changelist", 0),
        "source_file": manifest.get("source_file", ""),
        "source_size_bytes": manifest.get("source_size_bytes"),
        "converter": BUNDLE_CONVERTER,
        "bundle_schema_version": BUNDLE_SCHEMA_VERSION,
        "quality": quality if isinstance(quality, dict) else None,
        "net_field_export_groups": groups if isinstance(groups, list) else None,
        "level_names_and_times": levels,
        "adapter": adapter,
    }
    # LF on every platform, as the extractors' receipts are.
    (output_dir / "manifest.json").write_text(
        json.dumps(out_manifest, indent=2), encoding='utf-8', newline='\n'
    )


class _FieldColumns(NamedTuple):
    """fields.parquet as one sequence per column (row iteration is slow).

    Keep unsigned export columns at four bytes per row. Indexing the arrays
    returns Python ints. Object IDs use signed 64-bit storage for the null
    sentinel -1. Group IDs index the shared group_names list.
    `raw_bits` holds bytes only on the rows whose blob a consumer can build
    and None elsewhere. `typed` holds the first populated value. `multiple`
    and `has_bool` preserve the original diagnostics and boolean name rule.
    `class_net_cache` is 1 on a row whose group_path contains `_ClassNetCache`."""

    n_rows: int
    time_ms: object
    packet_id: object
    actor: object
    obj: object
    channel: object
    group_id: object
    group_names: list
    handle: object
    field_name: list
    rpc_keys: dict
    checksums: object
    bit_count: object
    raw_bits: list
    typed: list
    has_bool: bytearray
    multiple: bytearray
    class_net_cache: bytearray
    unresolved: bytearray
    named: bytearray
    flat_number: bytearray


#: Required projection. Compatible checksums disambiguate repeated parameter
#: names on current exports. Legacy tables can omit the column.
_FIELD_COLUMNS = (
    "time_ms", "packet_id", "channel_index", "actor_net_guid", "object_net_guid",
    "group_path", "handle", "field_name", "bit_count", "raw_bits",
    "value_i64", "value_f64", "value_bool", "value_str")

#: Rows per Parquet batch read: the unit the per-batch tables are built over.
_FIELD_BATCH_ROWS = 65536


def _field_name_flags(column, rpc_keys):
    """Classify once per dictionary name in this batch. A bare numeric
    property cannot hide a container, request a blob or need path parsing.
    Both brackets matter even if the path is malformed."""
    def classify(name):
        if not name:
            return False, False, False, False
        blob = name in RAW_BLOB_PREFERRED
        function, dot, param = name.partition(".")
        sourced = _RAW_SOURCED_RPC_PARAMS.get(function)
        if sourced is None and "[" not in param:
            rpc_keys[name] = (function, param if dot else function)
        raw = blob or (sourced is not None and param in sourced)
        bare = not blob and not dot and "[" not in name and "]" not in name
        return name == UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME, True, raw, bare

    if pa.types.is_dictionary(column.type):
        flags = [classify(name) for name in column.dictionary.to_pylist()]
        flags.append(classify(None))
        indices = column.indices
        if indices.null_count:
            indices = pc.fill_null(pc.cast(indices, pa.int64()), -1)
        ids = indices.to_numpy()
        return tuple(flag[ids] for flag in numpy.asarray(flags, dtype=bool).T)
    return numpy.asarray([classify(v) for v in column.to_pylist()], dtype=bool).reshape(-1, 4).T


def _group_path_ids(column, group_index, flags) -> bytes:
    """A batch's group_path as int64 ids into `group_index` (path -> id, grown
    in place) and, appended to `flags`, a byte per row: 1 when the path holds
    `_ClassNetCache`. Both are decided once per distinct path of the batch."""
    # Dictionary indices are local to a chunk. Unification fails for null
    # words and for a combined dictionary larger than the local index type.
    if isinstance(column, pa.ChunkedArray):
        return b"".join(_group_path_ids(chunk, group_index, flags) for chunk in column.chunks)
    arr = column
    if pa.types.is_dictionary(arr.type) and arr.dictionary.null_count:
        # Only referenced values matter. Normalize null dictionary values to
        # null indices before assigning a group id or inspecting the path.
        arr = arr.dictionary_decode()
    if not pa.types.is_dictionary(arr.type):
        arr = pc.dictionary_encode(arr)
    if arr.null_count or arr.indices.null_count:
        raise ValueError("fields.parquet column 'group_path' carries nulls; "
                         "the export declares it non-null")
    paths = arr.dictionary.to_pylist()
    ids = numpy.array([group_index.setdefault(path, len(group_index)) for path in paths],
                      dtype=numpy.int64)
    rpc = numpy.array([CLASS_NET_CACHE_SUFFIX in path for path in paths], dtype=numpy.uint8)
    indices = arr.indices.to_numpy(zero_copy_only=False)
    flags += rpc[indices].tobytes()
    return ids[indices].astype("<i8", copy=False).tobytes()


class _TypedValues(NamedTuple):
    values: list
    multiple: numpy.ndarray
    boolean: numpy.ndarray
    numeric: numpy.ndarray
    missing: numpy.ndarray


def _typed_values(batch, intern):
    """Collapse four sparse columns in priority order, last assignment wins.
    Scatter non-null values as objects so an int64 beside a float never loses
    precision. A conflicting bool still controls the property's name."""
    values = numpy.full(batch.num_rows, None, dtype=object)
    count = numpy.zeros(batch.num_rows, dtype=numpy.uint8)
    missing = numpy.ones(batch.num_rows, dtype=bool)
    masks = {}
    for name in ("value_str", "value_bool", "value_f64", "value_i64"):
        column = batch.column(name)
        valid = column.is_valid().to_numpy(zero_copy_only=False)
        # The raw-blob selection follows Arrow validity. A valid dictionary
        # index can still name a null, absent from the decoded values.
        missing &= ~valid
        if pa.types.is_dictionary(column.type) and column.dictionary.null_count:
            column = column.dictionary_decode()
            valid = column.is_valid().to_numpy(zero_copy_only=False)
        masks[name] = valid
        if len(column) != column.null_count:
            dense = column.drop_null()
            if name == "value_str" or dense.type == pa.float32():
                # Foreign float32 columns can carry signaling NaNs. Use
                # tolist's widening before assigning into the object array.
                values[valid] = column_values(dense, intern)
            else:
                values[valid] = dense.to_numpy(zero_copy_only=False)
            count += valid
    numeric = (masks["value_f64"] | masks["value_i64"]) & (count == 1)
    return _TypedValues(values.tolist(), count > 1, masks["value_bool"], numeric, missing)


def _column_bytes(column) -> memoryview:
    """Expose contiguous integers to array.frombytes without an intermediate copy."""
    return memoryview(column.to_numpy()).cast("B")


def _load_field_columns(batches, group_index) -> _FieldColumns:
    """Materialize only the current complete packets, sharing path ids across windows."""
    ints = {name: array.array("I") for name in
            ("time_ms", "packet_id", "channel_index", "actor_net_guid", "handle")}
    obj = array.array("q")
    checksums = array.array("q")
    group_ids = array.array("q")
    bit_count = array.array("I")
    bit_count_nulls = None
    lists = {name: [] for name in ("field_name", "raw_bits", "typed")}
    bool_flags, multiple = bytearray(), bytearray()
    flags = bytearray()
    unresolved_flags = bytearray()
    named_flags = bytearray()
    flat_numbers = bytearray()
    rpc_keys = {}
    intern = {}
    n_rows = 0
    for batch in batches:
        n_rows += batch.num_rows
        for name, values in ints.items():
            values.frombytes(_column_bytes(_required_column(batch, name, "fields")))
        bits = uint32_column(batch.column("bit_count"), "bit_count", "fields")
        if bits.null_count == 0 and bit_count_nulls is None:
            bit_count.frombytes(_column_bytes(bits))
        else:
            if bit_count_nulls is None:
                bit_count_nulls = list(bit_count)
            bit_count_nulls.extend(column_values(bits))
        typed = _typed_values(batch, intern)
        lists["typed"] += typed.values
        bool_flags += typed.boolean.tobytes()
        multiple += typed.multiple.tobytes()
        names = batch.column("field_name")
        if pa.types.is_string(names.type) or pa.types.is_large_string(names.type):
            names = pc.dictionary_encode(names)
        lists["field_name"] += column_values(names, intern)
        unresolved, named, raw_name, bare = _field_name_flags(names, rpc_keys)
        unresolved_flags += unresolved.tobytes()
        named_flags += named.tobytes()
        flat_numbers += (bare & typed.numeric).tobytes()
        guids = pc.cast(uint32_column(batch.column("object_net_guid"), "object_net_guid", "fields"), pa.int64())
        if guids.null_count:
            guids = pc.fill_null(guids, -1)
        obj.frombytes(_column_bytes(guids))
        if "compatible_checksum" in batch.schema.names:
            crc = uint32_column(batch.column("compatible_checksum"), "compatible_checksum", "fields")
            checksums.frombytes(_column_bytes(pc.fill_null(pc.cast(crc, pa.int64()), -1)))
        group_ids.frombytes(_group_path_ids(batch.column("group_path"), group_index, flags))
        raw = batch.column("raw_bits")
        # A fallback blob for an untyped field, or a name that requests
        # wire evidence even beside a value.
        wanted = typed.missing | raw_name
        if wanted.all():
            lists["raw_bits"] += raw.to_pylist()
        elif wanted.any():
            # Avoid visiting an Arrow null scalar for every typed row.
            blobs = numpy.full(batch.num_rows, None, dtype=object)
            blobs[wanted] = raw.filter(pa.array(wanted)).to_pylist()
            lists["raw_bits"] += blobs.tolist()
        else:
            lists["raw_bits"] += [None] * batch.num_rows

    return _FieldColumns(
        n_rows=n_rows,
        time_ms=ints["time_ms"], packet_id=ints["packet_id"],
        actor=ints["actor_net_guid"],
        # Null for actor blocks, where the reference repeats the actor guid.
        obj=obj,
        channel=ints["channel_index"],
        group_id=group_ids, group_names=list(group_index), handle=ints["handle"],
        field_name=lists["field_name"], rpc_keys=rpc_keys, checksums=checksums,
        bit_count=bit_count_nulls if bit_count_nulls is not None else bit_count,
        raw_bits=lists["raw_bits"],
        typed=lists["typed"], has_bool=bool_flags, multiple=multiple,
        class_net_cache=flags, unresolved=unresolved_flags, named=named_flags, flat_number=flat_numbers,
    )


def _rpc_first_parameters(manifest):
    """Keys known only at parameter handle zero, even across inherited calls."""
    first, other = set(), set()
    if manifest.get("net_field_export_groups") is None:
        return first
    for path, fields in declaration_groups(manifest, allow_missing_fields=True):
        _, colon, function = path.rpartition(":")
        if not colon or not function:
            continue
        for field in fields:
            name, crc = field.get("name"), field.get("compatible_checksum")
            handle = field.get("handle")
            if isinstance(name, str) and is_u32(crc):
                key = (function + "." + name, crc)
                (first if is_u32(handle) and handle == 0 else other).add(key)
    return first - other


def _split_rpc_rows(cols, rows, change, first_parameters):
    """Mark observable call boundaries within each packet/object/function.

    The export has no invocation number. Distinct declarations can share a
    name, but a repeated declaration begins a new call. A parameter's array
    children precede it, and a truncated call can end in a bare raw row.
    """
    starts = numpy.flatnonzero(change)
    ends = numpy.append(starts[1:], len(rows))
    multi = ends - starts > 1
    indices = memoryview(rows)
    names, checksums = cols.field_name, cols.checksums
    for begin, end in zip(starts[multi].tolist(), ends[multi].tolist()):
        seen = set()
        children = None
        for pos in range(begin, end):
            i = indices[pos]
            name = names[i]
            if not name:
                children = None
                continue
            if "[" in name:
                parent = name.split("[", 1)[0]
                if children is None or children[0] != parent:
                    children = (parent, pos)
                continue
            key = (name, checksums[i] if checksums else -1)
            if key in seen or (seen and key in first_parameters):
                change[children[1] if children and children[0] == name else pos] = True
                seen.clear()
            seen.add(key)
            children = None


class _RowGroups:
    """Row indices grouped by key, numbered in the order of each group's first
    row (the order the dict this replaces iterated in), each group's rows
    ascending. Held as sorted index arrays, not a list per group (270 MB on
    the reference replay)."""

    __slots__ = ("rows", "starts", "order", "_ordered_starts", "_ordered_ends", "_view")

    def __init__(self, rows, keys, *, rpc=None, first_parameters=()):
        # lexsort is stable, so a group's rows stay ascending and its first
        # element is its first row; the last key is the primary one.
        sorted_at = numpy.lexsort(keys[::-1]) if len(rows) else numpy.empty(0, dtype=numpy.intp)
        self.rows = rows[sorted_at]
        change = numpy.zeros(len(rows), dtype=bool)
        if len(rows):
            change[0] = True
            for key in keys:
                key = key[sorted_at]
                change[1:] |= key[1:] != key[:-1]
        if rpc is not None and len(rows):
            _split_rpc_rows(rpc, self.rows, change, first_parameters)
        self.starts = numpy.flatnonzero(change)
        ends = numpy.append(self.starts[1:], len(rows)).astype(numpy.int64)
        self.order = numpy.argsort(self.rows[self.starts], kind="stable")
        # At write time the plan visits one group at a time. Index the
        # bounds as Python integers and slice the same row buffer directly.
        self._ordered_starts = memoryview(self.starts[self.order])
        self._ordered_ends = memoryview(ends[self.order])
        self._view = memoryview(self.rows)

    def __len__(self) -> int:
        return len(self.order)

    def rows_of(self, slot: int) -> list:
        """The ascending row indices of the `slot`'th group in iteration order."""
        return self._view[self._ordered_starts[slot]:self._ordered_ends[slot]].tolist()

    def first_rows(self) -> numpy.ndarray:
        """Each group's first row, in iteration order (so ascending)."""
        return self.rows[self._ordered_starts]

    def sizes(self) -> numpy.ndarray:
        return numpy.subtract(self._ordered_ends, self._ordered_starts)

    def any_row(self, mask) -> numpy.ndarray:
        """Per group in iteration order: does `mask` (per row) hold on any row."""
        if not len(self.starts):
            return numpy.zeros(0, dtype=bool)
        return numpy.logical_or.reduceat(mask[self.rows], self.starts)[self.order]


def _packed_key(high, low) -> numpy.ndarray:
    """Pack two validated uint32 columns into a single sortable key."""
    return (high.astype(numpy.uint64) << numpy.uint64(32)) | low.astype(numpy.uint64)


def _group_rows(cols: _FieldColumns, first_parameters=()):
    """Group field rows into property and RPC (group_path contains
    '_ClassNetCache') groups of row indices, in one pass: the groups' first-row
    order decides how events tying on (packet_id, time_ms) are written."""
    # Counted, to compare with quality.net.unresolved_rpc_payloads_preserved.
    unresolved = numpy.frombuffer(cols.unresolved, dtype=bool)
    rpc = numpy.frombuffer(cols.class_net_cache, dtype=bool)
    packet = numpy.asarray(cols.packet_id)
    actor = numpy.asarray(cols.actor)
    obj = numpy.asarray(cols.obj)
    group = numpy.asarray(cols.group_id)
    handle = numpy.asarray(cols.handle)
    if len(group) and group.max() >= 1 << 24:
        raise ValueError("fields.parquet holds 2**24 distinct group paths")
    # Keyed by subobject too: a character's ItemSlot subobjects would
    # otherwise merge into one slot. A null object is -1, so +1 keeps it apart.
    groups = []
    for rows, with_handle in ((numpy.flatnonzero(~unresolved & ~rpc), False),
                              (numpy.flatnonzero(~unresolved & rpc), True)):
        keys = [_packed_key(packet[rows], actor[rows]),
                ((obj[rows] + 1).astype(numpy.uint64) << numpy.uint64(24))
                | group[rows].astype(numpy.uint64)]
        if with_handle:
            keys.append(handle[rows].astype(numpy.uint64))
            keys.append(_packed_key(numpy.asarray(cols.time_ms)[rows],
                                    numpy.asarray(cols.channel)[rows]))
        groups.append(_RowGroups(rows, keys, rpc=cols if with_handle else None,
                                 first_parameters=first_parameters))
    return groups[0], groups[1], int(numpy.count_nonzero(unresolved))


class _EventPlan:
    """One window of sort keys and sources, registered in phase order.

    A source is `build(slot) -> [encoded line, ...]`. The two large sources
    (properties and RPCs) build events only as the sorted lines are written.
    """

    __slots__ = ("packets", "times", "kinds", "slots", "sources")

    def __init__(self):
        self.packets = array.array("q")
        self.times = array.array("q")
        self.kinds = bytearray()  # At most four sources per window.
        self.slots = array.array("q")
        self.sources = []

    def add_source(self, build, packets, times) -> None:
        """Register `build` and one event slot per (packet, time) pair, slot
        numbers 0.. in the given order."""
        kind = len(self.sources)
        self.sources.append(build)
        self.packets.frombytes(numpy.ascontiguousarray(packets, dtype=numpy.int64).view(numpy.uint8))
        self.times.frombytes(numpy.ascontiguousarray(times, dtype=numpy.int64).view(numpy.uint8))
        self.kinds += bytes([kind]) * len(packets)
        self.slots.frombytes(numpy.arange(len(packets), dtype=numpy.int64).view(numpy.uint8))

    def add_encoded(self, entries, through, counts=None) -> None:
        """Drain the packet-ordered actor or timeline entries through this window;
        with `counts`, each line written adds to `timeline_written`."""
        packets, times, lines = [], [], []
        while entries and (through is None or entries[0][0] <= through):
            packet, time_ms, line = entries.popleft()
            packets.append(packet)
            times.append(time_ms)
            lines.append(line)
        if not lines:
            return

        def build(slot):
            if counts is not None:
                counts.timeline_written += 1
            return [lines[slot]]

        self.add_source(build, packets, times)

#: `actors.event` -> the bundle event type (`open` is actor_spawned). `dormant`
#: suspends replication of a live actor, NOT a despawn: valplay pairs
#: spawn/close into a lifetime, so a settled wall published as a close would
#: read as destroyed. An unmapped value becomes `actor_lifecycle_unknown`.
_ACTOR_EVENT_TYPES = {
    "close": "actor_closed",
    "dormant": "actor_dormant",
}


# Event-chunk payload words per group. Mirrors vrf-container KNOWN_EVENT_GROUPS;
# adapter_contract.rs pins all three dicts. An unknown group crosses wordless.
_SERVER_TIMELINE_WORD_COUNTS = {
    "characterDeath": 2,
    "characterUltimateUsed": 1,
    "roundStarted": 1,
    "switchTeams": 1,
    "spikePlanted": 0,
    "spikeDefused": 0,
    "spikeExploded": 0,
}

# Public enum constants rechecked before `payload_name` may cross: tag, name
# and seconds cross only as a whole agreeing tuple.
_SERVER_TIMELINE_PAYLOAD_TAGS = {
    "characterDeath": 8,
    "characterUltimateUsed": 11,
    "roundStarted": 2,
    "switchTeams": 3,
    "spikePlanted": 4,
    "spikeDefused": 5,
    "spikeExploded": 6,
}
_SERVER_TIMELINE_PAYLOAD_NAMES = {
    "characterDeath": "EReplayEventGroup::CharacterDeath",
    "characterUltimateUsed": "EReplayEventGroup::CharacterUltimateUsed",
    "roundStarted": "EReplayEventGroup::RoundStart",
    "switchTeams": "EReplayEventGroup::SwitchTeams",
    "spikePlanted": "EReplayEventGroup::SpikePlanted",
    "spikeDefused": "EReplayEventGroup::SpikeDefused",
    "spikeExploded": "EReplayEventGroup::SpikeExploded",
}
EVENT_PAYLOAD_TIME_TOLERANCE_MS = 1.001


def _packet_batches(source, columns, batch_size):
    """Both the ordering and data passes must read every declared row."""
    rows = 0
    for batch in source.iter_batches(batch_size=batch_size, columns=list(columns), use_threads=False):
        rows += batch.num_rows
        yield batch
    if rows != source.metadata.num_rows:
        table = "movement" if "character_net_guid" in source.schema_arrow.names else "fields"
        raise ValueError(f"{table}.parquet row count differs from the metadata")


def _packet_windows(source, columns, batch_size, ordered):
    """Yield batches covering whole packets, preserving the input order.

    A packet can span any number of batches. Keep the last packet until we
    see a different one. For shuffled inputs a later row can still join any
    earlier group, so use a single window and the same grouping algorithm.
    """
    batches = _packet_batches(source, columns, batch_size)
    if not ordered:
        yield batches, None
        return
    pending = []
    for batch in batches:
        if not batch.num_rows:
            continue
        ids = batch.column("packet_id").to_numpy(zero_copy_only=False)
        split = int(numpy.searchsorted(ids, ids[-1]))
        if split:
            pending.append(batch.slice(0, split))
            yield pending, int(ids[split - 1])
            pending = []
            batch = batch.slice(split)
        elif pending and pending[-1].column("packet_id")[-1].as_py() != ids[-1]:
            yield pending, pending[-1].column("packet_id")[-1].as_py()
            pending = []
        pending.append(batch)
    # None drains remaining actor and timeline events, even with no fields.
    yield pending, None


def _required_column(table, name, source):
    # A null would widen integers to float64 or drop a whole joined line.
    column = table.column(name)
    if source != "movement" or name in ("time_ms", "packet_id", "character_net_guid"):
        column = uint32_column(column, name, source)
    if column.null_count:
        raise ValueError(f"{source}.parquet column {name!r} carries "
                         f"{column.null_count:,} nulls; the export declares it non-null")
    return column


def _packet_order(source, *, batch_size, times=None):
    """Check order before releasing any packet, visiting only the sort keys.

    For fields, also place each packet-less server event at the greatest
    packet id at or before its time. A late packet can have a regressing
    timestamp. File each row under the first query at or after it, then take
    a prefix maximum across queries. Only this small array survives a batch.
    """
    movement = times is None
    columns = ["packet_id"] if movement else ["packet_id", "time_ms"]
    times = [] if movement else times
    queries = numpy.asarray(times, dtype=numpy.int64)
    order = numpy.argsort(queries, kind="stable")
    ordered = queries[order]
    none = numpy.iinfo(numpy.int64).min
    best = numpy.full(len(ordered) + 1, none, dtype=numpy.int64)
    previous = None
    monotone = True
    for batch in _packet_batches(source, columns, batch_size):
        if not batch.num_rows:
            continue
        table = "movement" if movement else "fields"
        packets = _required_column(batch, "packet_id", table).to_numpy()
        if ((previous is not None and previous > packets[0])
                or numpy.any(packets[1:] < packets[:-1])):
            monotone = False
        previous = packets[-1]
        if len(queries):
            row_times = _required_column(batch, "time_ms", table).to_numpy()
            slots = numpy.searchsorted(ordered, row_times, side="left")
            numpy.maximum.at(best, slots, packets)
    running = numpy.maximum.accumulate(best[:len(ordered)])
    result = numpy.empty(len(ordered), dtype=numpy.int64)
    result[order] = numpy.where(running == none, 0, running)
    return monotone, result.tolist()


def _event_word(name, value):
    if not is_u32(value):
        raise ValueError(f"events.parquet column {name!r} must contain uint32 values")
    return value


def _build_server_timeline_events(export_dir: Path, fields, verbose: bool):
    """Publish the Event-chunk timeline through a privacy-safe allowlist.

    events.parquet also holds a replay-scoped id, free-form metadata and raw
    payload bytes, any of which may identify an account or match, so none
    crosses. The payload FString crosses only when it equals the group's
    public enum constant and the tag/time tuple matches the measured layout.
    Returns one entry per input row, in stable packet order.
    """
    table = read_parquet(export_dir / "events.parquet", columns=[
        "group", "time1", "time2", "word0", "word1", "payload_tag", "payload_name",
        "payload_seconds"])
    groups, time1, time2, word0, word1, payload_tag, payload_name, payload_seconds = (
        column_values(column) for column in table.columns)
    del table
    # Validate the clock before NumPy can coerce it to an integer sort key.
    for value in time1:
        _event_word("time1", value)
    ordered, packet_keys = _packet_order(fields, batch_size=_FIELD_BATCH_ROWS, times=time1)
    entries = []

    for (group, first_time, second_time, first_word, second_word, tag,
         payload_enum_name, seconds, packet_key) in zip(
        groups, time1, time2, word0, word1, payload_tag, payload_name,
        payload_seconds, packet_keys
    ):
        if not isinstance(group, str):
            raise ValueError("events.parquet column 'group' must contain strings")
        event = {
            "type": "server_timeline_event",
            "time_ms": first_time,
            "time2_ms": _event_word("time2", second_time),
            "event_group": group,
        }
        word_count = _SERVER_TIMELINE_WORD_COUNTS.get(group, 0)
        if word_count >= 1 and first_word is not None:
            event["word0"] = _event_word("word0", first_word)
        if word_count >= 2 and second_word is not None:
            event["word1"] = _event_word("word1", second_word)
        expected_tag = _SERVER_TIMELINE_PAYLOAD_TAGS.get(group)
        expected_name = _SERVER_TIMELINE_PAYLOAD_NAMES.get(group)
        seconds_matches = (
            type(seconds) is float
            and math.isfinite(seconds)
            and abs(seconds * 1000.0 - first_time)
            <= EVENT_PAYLOAD_TIME_TOLERANCE_MS
        )
        if (
            expected_tag is not None
            and type(tag) is int
            and tag == expected_tag
            and payload_enum_name == expected_name
            and seconds_matches
        ):
            event["payload_tag"] = tag
            event["payload_name"] = payload_enum_name
            event["payload_seconds"] = _f32_shortest(seconds)
        entries.append((packet_key, first_time, _JSON.encode(event)))
    if verbose:
        print(f"  {len(entries):,} server timeline events from events.parquet")
    entries.sort(key=lambda entry: entry[0])
    return ordered, deque(entries)


def _spawn_axes(values, axes):
    """Float32 spawn values written shortest; null when all are null (a
    static actor, which {0,0,0} would merge with real origin spawns)."""
    if all(value is None for value in values):
        return None
    return {axis: None if value is None else _f32_shortest(value)
            for axis, value in zip(axes, values)}


def _build_actor_events(export_dir: Path, verbose: bool, tally: "_Tally"):
    """Actor GUID -> spawn class path for shots, and lifecycle events in packet order."""
    guid_class = {}
    entries = []
    counts = Counter(dict.fromkeys(_ACTOR_EVENT_TYPES.values(), 0))
    table = read_parquet(
        export_dir / "actors.parquet",
        columns=["time_ms", "packet_id", "channel_index", "actor_net_guid", "event",
                 "class_path", "archetype_path", "spawn_x", "spawn_y", "spawn_z",
                 "spawn_pitch", "spawn_yaw", "spawn_roll"],
    )
    for key in ("time_ms", "packet_id", "channel_index", "actor_net_guid"):
        _required_column(table, key, "actors")
    require_text_columns(table.schema, "event", "class_path", "archetype_path")
    for (time_ms, packet, channel, actor, raw_event, class_path, archetype,
         x, y, z, pitch, yaw, roll) in column_rows(table):
        event_type = ("actor_spawned" if raw_event == "open"
                      else _ACTOR_EVENT_TYPES.get(raw_event))
        if event_type is None:
            # A visible unknown carrying the raw value, never a plausible close.
            tally.bump("unknown_actor_lifecycle_events")
            event_type = "actor_lifecycle_unknown"
        event = {"type": event_type, "time_ms": time_ms, "actor_net_guid": actor, "channel": channel}
        if raw_event != "open":
            counts[event_type] += 1
            event["actor_event"] = raw_event  # the wire's value, to audit the mapping
        else:
            if class_path:
                # First open wins: a reused GUID keeps its first life's class.
                guid_class.setdefault(actor, class_path)
            # The event carries the reference's package path, guid_class the
            # object path the weapon lookup matches.
            event["replication_class_path"] = (
                _to_package_path(class_path) if class_path else None)
            event["archetype_path"] = archetype
            event["location"] = _spawn_axes((x, y, z), ("x", "y", "z"))
            event["rotation"] = _spawn_axes((pitch, yaw, roll), ("pitch", "yaw", "roll"))
        entries.append((packet, time_ms, _event_json(event, tally)))
    if verbose:
        print(f"  {len(entries):,} actor lifecycle events from actors.parquet")
        for name, count in sorted(counts.items()):
            print(f"    {name}: {count:,}")
    entries.sort(key=lambda entry: entry[0])
    return guid_class, deque(entries)


def _number_text(value, tally):
    # JSON uses repr for finite floats and has distinct non-finite tokens.
    if type(value) is int or type(value) is float and math.isfinite(value):
        return repr(value)
    return _event_json(value, tally)


def _flat_payload_text(cols, row_indices, tally, quote):
    """Bare names and exactly one numeric column per row. Reuse quoted names."""
    names, values = cols.field_name, cols.typed
    if len(row_indices) == 1:
        i = row_indices[0]
        return '{' + quote(names[i]) + ':' + _number_text(values[i], tally) + '}'
    # A repeated key keeps its first position and its last value.
    payload = {names[i]: values[i] for i in row_indices}
    if len(payload) != len(row_indices):
        tally.bump("property_key_collisions", len(row_indices) - len(payload))
    # The C encoder is faster for larger objects.
    if len(payload) > 6:
        return _event_json(payload, tally)
    return '{' + ','.join([quote(k) + ':' + _number_text(v, tally) for k, v in payload.items()]) + '}'


def _indexed_containers(names, row_indices) -> set | None:
    """Container rows' names: a row ("Rounds", "Sel[1].Att") arrives beside its
    decoded elements, before or after them; every prefix ending at a '[' names
    one, and the payload pass skips it at any depth."""
    found = None
    for ri in row_indices:
        fn = names[ri]
        if fn and '[' in fn:
            if found is None:
                found = set()
            found.update(_container_names(fn))
    return found


def _publish_preferred_blob(payload, blob_state, name, value, is_raw, raw, bits, tally):
    """One RAW_BLOB_PREFERRED row: publish its blob, or stand in for it."""
    # A second row of this name replaces the first one's blob or
    # stand-in below, or is dropped behind its blob.
    if name in payload:
        tally.bump("property_key_collisions")
    if raw is not None:
        blob = value if is_raw else _raw_blob(raw, bits)
        blob["TypeName"] = RAW_BLOB_PREFERRED[name]
        payload[name] = blob
        blob_state[name] = True
    else:
        # Counted when the event is complete; a typed value goes
        # in the blob's place (skipped visibly) unless one was built.
        blob_state.setdefault(name, False)
        if value is not None and not blob_state[name]:
            payload[name] = value


def _property_payload(cols, row_indices, tally, gp, combat_report_names):
    """Build a non-flat property payload, including all collision and blob accounting."""
    report = COMBAT_REPORT_GROUP in gp
    col_fn = cols.field_name
    col_handle = cols.handle
    col_bits = cols.bit_count
    col_raw = cols.raw_bits
    typed, multiple = cols.typed, cols.multiple

    indexed_names = _indexed_containers(col_fn, row_indices)
    needs_padding_check = False
    payload = {}
    blob_state = {}  # {RAW_BLOB_PREFERRED name: blob built?}
    for ri in row_indices:
        fn = col_fn[ri]
        if not fn:
            tally.bump("unnamed_property_rows")
            continue
        value, is_raw = _get_value(
            typed[ri], multiple[ri], col_raw[ri], col_bits[ri], tally
        )
        if fn in RAW_BLOB_PREFERRED:
            _publish_preferred_blob(payload, blob_state, fn, value, is_raw,
                                    col_raw[ri], col_bits[ri], tally)
            continue
        # A container is skipped raw or typed: its elements carry the data.
        if indexed_names is not None and fn in indexed_names:
            continue
        if value is None and not is_raw:
            tally.bump("empty_property_rows")
            continue

        # See "Combat report leaf labels".
        if report:
            fn = _combat_report_leaf_name(gp, fn, col_handle[ri], combat_report_names)

        if cols.has_bool[ri]:
            fn = _bool_property_name(fn)

        if fn in VECTOR_PROPERTIES and isinstance(value, str):
            parsed_vec = _parse_vector_or_none(value)
            if parsed_vec is not None:
                value = parsed_vec
        elif fn in JSON_OBJECT_PROPERTIES and isinstance(value, str):
            # A value that will not parse is a parser bug: it stops the run.
            value = strict_json_loads(value)
            if not isinstance(value, dict):
                raise ValueError(f"expected a JSON object for {fn}")
            needs_padding_check = True

        # Either bracket can signal an unread subscript, even on a literal key.
        parts = _parse_field_path(fn, tally) if "." in fn or "[" in fn or "]" in fn else None
        if parts is None or (len(parts) == 1 and parts[0][1] is None):
            bare_name = fn if parts is None else parts[0][0]
            # Struct members and static-array elements share a name only
            # `handle` tells apart, so a repeat is a different property
            # (most collisions); keyed by name anyway,
            # as valplay consumes names.
            if bare_name in payload:
                _count_overwrite(tally, payload[bare_name])
            payload[bare_name] = value
        elif parts[0][0] in RAW_BLOB_PREFERRED:
            # A decoded member of a raw-blob field is not published (the
            # blob carries it), so one whose event built no blob is a loss.
            blob_state.setdefault(parts[0][0], False)
        else:
            needs_padding_check = True
            _set_nested(payload, parts, value, tally)

    _count_unbuilt_blobs(blob_state, tally)
    # Only a nested assignment or a decoded JSON value can introduce a list.
    if needs_padding_check:
        _drop_padding_elements(payload)

    return payload


def _property_event(cols, row_indices, tally, quote, flat_number, combat_report_names):
    """Emit even an empty property group as an existence signal."""
    first = row_indices[0]
    ms = cols.time_ms[first]
    actor, obj = cols.actor[first], cols.obj[first]
    gp = cols.group_names[cols.group_id[first]]

    if flat_number and COMBAT_REPORT_GROUP not in gp:
        payload_text = _flat_payload_text(cols, row_indices, tally, quote)
    else:
        payload_text = _event_json(_property_payload(cols, row_indices, tally, gp, combat_report_names), tally)
    return ('{"type":"export_group_received","time_ms":%d,"export_group_path":%s,'
            '"actor_net_guid":%d,"object_net_guid":%d,"payload":%s}'
            % (ms, quote(gp), actor, obj if obj >= 0 else actor, payload_text))


def _expected_blobs(names, row_indices) -> dict:
    """{parent parameter: False} for every decoded array child, pre-scanned so a
    parent row before or after its children marks the same state."""
    expected = {}
    for ri in row_indices:
        fn = names[ri]
        if fn is not None and "[" in fn:
            _, dot, param = fn.partition(".")
            if dot and "[" in param:
                expected.setdefault(param.split("[", 1)[0], False)
    return expected


def _source_blob(cols, ri, name, sourced, param, value, is_raw, effect_blobs, blob_state):
    """The RAW_BLOB_PREFERRED rule for `_RAW_SOURCED_RPC_PARAMS`: (value,
    is_raw), noting in `blob_state` which blobs were built."""
    if param in sourced:
        raw = cols.raw_bits[ri]
        if raw is None:
            # Counted when the invocation is complete.
            blob_state.setdefault(param, False)
        else:
            bits = cols.bit_count[ri]
            if not is_raw:
                value = _raw_blob(raw, bits)
            if name == "ReplayPlayContinuousEffectAtLocation":
                effect_blobs[param] = _EffectBlob(bytes(raw), bits)
            is_raw = True
            blob_state[param] = True
    elif "[" in param:
        member_of = param.split("[", 1)[0]
        if member_of in sourced:
            # A decoded member, dropped by `_rpc_param_pair`
            # because the blob carries it: the blob is expected.
            blob_state.setdefault(member_of, False)
    return value, is_raw


def _rpc_events(cols: _FieldColumns, row_indices: list, shot_ctx: _ShotContext,
                tally: _Tally) -> tuple:
    """Return (shot event or None, RPC name, payload).

    A group of only unnamed rows cannot name its function, so it is dropped
    whole. Within a call, count collisions after parameter name normalization.
    """
    col_fn = cols.field_name
    col_bits = cols.bit_count
    col_raw = cols.raw_bits
    typed, multiple = cols.typed, cols.multiple

    rpc_name = None
    payload = {}
    effect_blobs = {}  # shot array parameter -> _EffectBlob
    blob_state = _expected_blobs(col_fn, row_indices)  # {raw-sourced parameter: blob built?}
    for ri in row_indices:
        fn = col_fn[ri]
        if not fn:
            tally.bump("unnamed_rpc_rows")
            continue
        name, dot, param = fn.partition(".")
        if not dot:
            param = None
        if rpc_name is None:
            rpc_name = name
        value, is_raw = _get_value(
            typed[ri], multiple[ri], col_raw[ri], col_bits[ri], tally
        )
        if param is None:
            # The function row itself: a zero-parameter RPC, or the whole
            # unbound parameter block as bits, kept
            # under the function's name (vrfkit-only), so "payload: null"
            # means only "no parameters".
            if value is not None:
                if name in payload:
                    tally.bump("rpc_param_collisions")
                payload[name] = value
            continue
        # `_get_value` ran above, so multi_typed_rows still sees the row.
        sourced = _RAW_SOURCED_RPC_PARAMS.get(name)
        if sourced is not None:
            value, is_raw = _source_blob(cols, ri, name, sourced, param, value, is_raw,
                                         effect_blobs, blob_state)
        if param in blob_state and is_raw and isinstance(value, dict):
            blob_state[param] = True
        if value is None and not is_raw:
            if param not in blob_state:
                tally.bump("empty_rpc_parameters")
            continue
        if rpc_name in DAMAGE_RPC_NAMES:
            param_out = _rpc_param_pair(rpc_name, param, value, is_raw, tally)
        else:
            param_out = None if "[" in param else (param, value)
        if param_out is not None:
            k, v = param_out
            if k in payload:
                tally.bump("rpc_param_collisions")
            payload[k] = v

    _count_unbuilt_blobs(blob_state, tally)

    if rpc_name is None:
        tally.bump("unnamed_rpc_invocations")
        return None, None, None

    shot = None
    if rpc_name == "ReplayPlayContinuousEffectAtLocation":
        # No blob guard: an effect with only scalar params is still a shot,
        # as in the reference.
        first = row_indices[0]
        obj = cols.obj[first]
        shot = _build_shot_event(
            shot_ctx, cols.time_ms[first], cols.packet_id[first], cols.actor[first],
            None if obj < 0 else obj, cols.channel[first], payload,
            _EffectBlobs(*map(effect_blobs.get, (
                "FloatValues", "ObjectValues", "VectorValues"))),
            tally=tally,
        )

    return shot, rpc_name, payload or None


class _EventCounts:
    """What writing events.ndjson measured, for the manifest and the summary."""

    __slots__ = ("field_rows", "unresolved_cnc_rows", "net_guid_rows_read",
                 "events_written", "time_ms_regressions",
                 "timeline_rows_read", "timeline_written", "shots", "resolved_weapons")

    def __init__(self):
        for name in self.__slots__:
            setattr(self, name, 0)


def _plan_property_events(cols: _FieldColumns, prop_groups: "_RowGroups",
                          tally: _Tally, plan: _EventPlan, combat_report_names=None):
    """Register one export_group_received event per replicated-property group:
    its key is the packet and time of its first row, and it is built, counted
    and encoded when `plan` is written."""
    first = prop_groups.first_rows()
    numeric = numpy.frombuffer(cols.flat_number, dtype=bool)
    flat = (~prop_groups.any_row(~numeric)).tolist()
    # Keep quoted names local to this window. A replay may carry many
    # paths that other windows never reference.
    quote = lru_cache(maxsize=4096)(_JSON.encode)
    plan.add_source(
        lambda slot: [_property_event(
            cols, prop_groups.rows_of(slot), tally, quote, flat[slot], combat_report_names)],
        numpy.asarray(cols.packet_id)[first],
        numpy.asarray(cols.time_ms)[first])


def _plan_rpc_events(cols: _FieldColumns, rpc_groups: "_RowGroups",
                     shot_ctx: _ShotContext, tally: _Tally, plan: _EventPlan, counts: _EventCounts):
    """Register the rpc_received events (and a shot's valorant_shot_received)
    of the RPC invocation groups, as `_plan_property_events` does. A group no
    row names is dropped here, counted as its rows and its invocation; the
    counts are complete once the final plan is written."""
    first = rpc_groups.first_rows()
    sizes = rpc_groups.sizes()
    named = numpy.frombuffer(cols.named, dtype=bool)
    # Whether any row of a group is named, per group in iteration order.
    group_named = rpc_groups.any_row(named)
    dropped = ~group_named
    tally.bump("unnamed_rpc_rows", int(sizes[dropped].sum()))
    tally.bump("unnamed_rpc_invocations", int(dropped.sum()))
    keep = numpy.flatnonzero(group_named)
    single = numpy.where(sizes[keep] == 1, first[keep], -1).tolist()
    quote = lru_cache(maxsize=4096)(_JSON.encode)

    keys, names, typed, multiple = cols.rpc_keys, cols.field_name, cols.typed, cols.multiple
    raw, widths = cols.raw_bits, cols.bit_count

    def invocation(rows):
        # Ordinary parameters, including bare function rows, already have
        # their exact output key. Defer counters until every row qualifies.
        payload = {}
        count = len(rows)
        empty = 0
        for i in rows:
            parts = keys.get(names[i])
            if parts is None or multiple[i]:
                return _rpc_events(cols, rows, shot_ctx, tally)
            value = typed[i]
            if value is None:
                if raw[i] is None:
                    count -= 1
                    empty += "." in names[i]
                    continue
                value = _raw_blob(raw[i], widths[i])
            payload[parts[1]] = value
        if empty:
            tally.bump("empty_rpc_parameters", empty)
        if count != len(payload):
            tally.bump("rpc_param_collisions", count - len(payload))
        return None, keys[names[rows[0]]][0], payload or None

    def build(slot):
        # The common movement marker is just a named call with no parameters.
        # Calls with data share the ordinary parameter path and its fallback.
        row = single[slot]
        if row >= 0:
            name = names[row]
            if ("." not in name and name != "ReplayPlayContinuousEffectAtLocation"
                    and raw[row] is None and typed[row] is None):
                shot, payload = None, None
            else:
                shot, name, payload = invocation([row])
        else:
            rows = rpc_groups.rows_of(keep[slot])
            row = rows[0]
            shot, name, payload = invocation(rows)
        if name is None:
            return []
        obj = cols.obj[row]
        rpc = ('{"type":"rpc_received","time_ms":%d,"function_name":%s,'
               '"actor_net_guid":%d,"object_net_guid":%s,"payload":%s}'
               % (cols.time_ms[row], quote(name), cols.actor[row],
                  "null" if obj < 0 else obj,
                  "null" if payload is None else _event_json(payload, tally)))
        if shot is None:
            return [rpc]
        counts.shots += 1
        if shot["shot"]["equippable"] is not None:
            counts.resolved_weapons += 1
        return [_event_json(shot, tally), rpc]

    plan.add_source(
        build,
        numpy.asarray(cols.packet_id)[first[keep]],
        numpy.asarray(cols.time_ms)[first[keep]])


#: Events built and written per block of events.ndjson.
_EVENT_WRITE_BLOCK = 4096


def _write_events(plan: _EventPlan, handle, previous_time):
    """Write one packet window with stable ties and count time regressions.

    packet_id is the wire's only total order. Ties keep phase order. A bad
    frame can give time 0 even at a window boundary, so carry the previous
    written time across empty windows.
    """
    packets = numpy.frombuffer(plan.packets, dtype=numpy.int64)
    times = numpy.frombuffer(plan.times, dtype=numpy.int64)
    kinds = numpy.frombuffer(plan.kinds, dtype=numpy.uint8)
    slots = numpy.frombuffer(plan.slots, dtype=numpy.int64)
    # lexsort is stable and its last key is the primary one. A shot's two
    # events share their group's key and come out of one slot, shot first, as
    # they were appended; the line count differs from the slot count by them.
    order = numpy.lexsort((times, packets))
    ordered_times = times[order]
    regressions = int(numpy.count_nonzero(ordered_times[1:] < ordered_times[:-1]))
    if len(ordered_times):
        regressions += int(previous_time is not None and ordered_times[0] < previous_time)
        previous_time = ordered_times[-1]
    events_written = 0
    sources = plan.sources
    for start in range(0, len(order), _EVENT_WRITE_BLOCK):
        chosen = order[start:start + _EVENT_WRITE_BLOCK]
        lines = []
        for kind, slot in zip(kinds[chosen].tolist(), slots[chosen].tolist()):
            lines += sources[kind](slot)
        if lines:
            handle.write("\n".join(lines))
            handle.write("\n")
        events_written += len(lines)
    return events_written, regressions, previous_time


#: Every movement.parquet column `_write_movement` reads. The export declares
#: all of them non-null (vrf-export/src/tables/movement.rs).
_MOVEMENT_COLUMNS = ("time_ms", "packet_id", "character_net_guid",
                     "pos_x", "pos_y", "pos_z", "vel_x", "vel_y", "vel_z",
                     "yaw", "pitch")


def _write_movement_window(handle, table, template):
    """Collapse and encode a sequence of complete packets in source order."""
    n_mv = table.num_rows

    def load(name):
        return _required_column(table, name, "movement").to_numpy(zero_copy_only=False)

    # The last sub-move per (packet, character), as the reference keeps: a
    # packet's move chain shares one time_ms, and valplay's posture.py counts
    # a dt=0 leg short (distance_m 3.1-5.2 m low). Keyed on the PACKET, never
    # the millisecond, which also merges two packets landing in one ms. The
    # first index of each (packet << 32 | char) key in the reversed array is
    # its last in the original; both are uint32, so the pack cannot collide.
    character = load("character_net_guid")
    key64 = _packed_key(load("packet_id"), character)
    first_in_rev = numpy.unique(key64[::-1], return_index=True)[1]
    keep = numpy.sort((n_mv - 1) - first_in_rev)
    del key64, first_in_rev

    # Positions and velocities are float32 written shortest (349.99, not
    # 349.989990234375); yaw and pitch widened, as the reference writes them.
    # Nearly all distinct, so the integers are not deduplicated; Arrow's cast
    # writes the digits the JSON encoder would.
    int_slots = (pa.array(load("time_ms")[keep]), pa.array(character[keep]))
    del character
    non_finite = numpy.zeros(len(keep), dtype=bool)
    float_texts = []
    for name in _MOVEMENT_COLUMNS[3:]:
        kept = load(name)[keep]
        non_finite |= ~numpy.isfinite(kept)
        float_texts.append(_json_scalar_column(kept, shorten=name[:4] in ("pos_", "vel_")))
        del kept
    non_finite_rows = int(numpy.count_nonzero(non_finite))
    movement_written = len(keep)
    del keep, non_finite

    # Assembled in Arrow one block at a time, byte for byte the per-row join
    # (MovementLineAssemblyTests), in binary mode with os.linesep endings.
    for start in range(0, movement_written, _MOVEMENT_BLOCK_ROWS):
        length = min(_MOVEMENT_BLOCK_ROWS, movement_written - start)
        slots = [pc.cast(values.slice(start, length), pa.string())
                 for values in int_slots]
        slots += [texts.take(inverse.slice(start, length))
                  for texts, inverse in float_texts]
        template.write(handle, slots)

    return movement_written, non_finite_rows


def _write_movement(movement_path: Path, output_dir: Path, verbose: bool) -> tuple:
    """Write movement.ndjson, keeping the last sub-move per (packet, character):
    ``(rows_read, rows_written, non_finite_rows)``.

    Only rows_read compares with the export's declared count. non_finite_rows
    counts WRITTEN rows spelling Infinity/NaN: a strict parser (valplay's
    orjson) rejects the line and recounts fewer rows than were written.
    """
    t0 = time.time()
    if verbose:
        print("Converting movement.parquet...")
    movement_written = non_finite_rows = 0
    with (pq.ParquetFile(movement_path, pre_buffer=False) as source,
          open(output_dir / "movement.ndjson", "wb") as handle):
        require_projection(source, _MOVEMENT_COLUMNS)
        n_mv = source.metadata.num_rows
        fragments = _MOVEMENT_LINE.replace("\n", os.linesep).split("%s")
        template = arrow_json.LineTemplate(fragments, min(n_mv, _MOVEMENT_BLOCK_ROWS))
        # Check ordering before writing anything. Even a regression in the
        # final batch can change which move survives from the first packet.
        ordered, _ = _packet_order(source, batch_size=_MOVEMENT_BATCH_ROWS)
        for batches, _ in _packet_windows(source, _MOVEMENT_COLUMNS, _MOVEMENT_BATCH_ROWS, ordered):
            if not batches:
                continue
            written, non_finite = _write_movement_window(handle, pa.Table.from_batches(batches), template)
            del batches
            movement_written += written
            non_finite_rows += non_finite
    movement_collapsed = n_mv - movement_written
    if verbose and movement_collapsed:
        print(f"  {movement_collapsed:,} intra-packet sub-moves collapsed "
              f"(kept in movement.parquet)")

    if verbose:
        print(f"  {movement_written:,} movement rows written in {time.time()-t0:.1f}s")
    return n_mv, movement_written, non_finite_rows


# ---------------------------------------------------------------------------
# Main conversion
# ---------------------------------------------------------------------------
def _field_types(schema):
    require_text_columns(schema, "group_path", "field_name", "value_str")
    for name, predicate in (("value_i64", pa.types.is_integer),
                            ("value_f64", pa.types.is_floating), ("value_bool", pa.types.is_boolean)):
        kind = schema.field(name).type
        if pa.types.is_dictionary(kind):
            kind = kind.value_type
        if not pa.types.is_null(kind) and not predicate(kind):
            raise ValueError(f"fields.parquet column {name!r} has an incompatible type")


def _write_events_file(export_dir: Path, output_dir: Path, manifest: dict,
                       tally: _Tally, verbose: bool) -> _EventCounts:
    """Write events.ndjson; the lookup tables end with this call, before the
    movement conversion needs the memory."""
    counts = _EventCounts()
    t0 = time.time()
    guid_outer, guid_path, counts.net_guid_rows_read = _load_net_guids(export_dir)
    guid_class, actors = _build_actor_events(export_dir, verbose, tally)
    combat_report_names = _declared_names(manifest, include_tags=True)
    shot_ctx = _ShotContext(combat_report_names.pop(TAG_GROUP, {}), guid_outer, guid_path, guid_class)
    previous_time = None
    group_index = {}
    if verbose:
        print("Grouping fields and writing events.ndjson...")
    with (pq.ParquetFile(export_dir / "fields.parquet", pre_buffer=False) as source,
          open(output_dir / "events.ndjson", "w", encoding="utf-8", newline="\n") as handle):
        # Future frames can regress in time or in packet order. Read the two
        # sort keys first to place every server event and check whether it is
        # safe to release groups at packet boundaries.
        projection = _FIELD_COLUMNS
        if "compatible_checksum" in source.schema_arrow.names:
            projection += ("compatible_checksum",)
        require_projection(source, projection)
        _field_types(source.schema_arrow)
        first_parameters = _rpc_first_parameters(manifest)
        ordered, timeline = _build_server_timeline_events(export_dir, source, verbose)
        counts.timeline_rows_read = len(timeline)
        for batches, through in _packet_windows(source, projection, _FIELD_BATCH_ROWS, ordered):
            cols = _load_field_columns(batches, group_index)
            if ordered:
                # Release the completed slices held by the suspended window iterator.
                batches.clear()
            prop_groups, rpc_groups, unresolved = _group_rows(cols, first_parameters)
            counts.field_rows += cols.n_rows
            counts.unresolved_cnc_rows += unresolved
            # Every tied packet stays in one window, in conversion phase order.
            plan = _EventPlan()
            plan.add_encoded(actors, through)
            _plan_property_events(cols, prop_groups, tally, plan, combat_report_names)
            _plan_rpc_events(cols, rpc_groups, shot_ctx, tally, plan, counts)
            plan.add_encoded(timeline, through, counts)
            written, regressions, previous_time = _write_events(plan, handle, previous_time)
            counts.events_written += written
            counts.time_ms_regressions += regressions
            del plan, cols, prop_groups, rpc_groups, batches
    if verbose:
        print(f"  {counts.field_rows:,} field rows, {counts.events_written:,} events written in "
              f"{time.time()-t0:.1f}s")
    if counts.shots and not shot_ctx.tag_table:
        tally.bump("empty_gameplay_tag_table")
    if verbose:
        print(f"  {counts.shots:,} valorant_shot_received events")
        pct = 100 * counts.resolved_weapons / counts.shots if counts.shots else 0
        print(f"  {counts.resolved_weapons:,} with a resolved weapon ({pct:.2f}%)")
    # Not a loss (every event is written), but a time regression breaks the
    # consumer's (time_ms, line index) tie-break.
    tally.bump("events_time_ms_regressions", counts.time_ms_regressions)
    return counts


def _upstream_row_counts(upstream_quality: dict, observed: dict, tally: _Tally) -> dict:
    """Declared vs read back, only for exact table heights: `quality.net.fields`
    is not one (fields.parquet adds leaves), and a permanent false alarm is how a
    real one stops being read."""
    checks = {name: _upstream_row_check(upstream_quality.get(name), count)
              for name, count in observed.items()}
    # Which side is wrong is not knowable here: counted, never repaired.
    tally.bump("upstream_row_count_disagreement",
               sum(1 for check in checks.values() if check["agrees"] is False))
    return checks


def _convert_into(export_dir: Path, output_dir: Path, manifest: dict,
                  source_key: str, *, verbose: bool = False):
    """Read vrfkit Parquet export and write valplay-compatible bundle."""
    tally = _Tally()
    upstream_quality = manifest.get("quality")
    if not isinstance(upstream_quality, dict):
        # Published as `"quality": null` ("nobody counted"), never a zero.
        upstream_quality = {}

    counts = _write_events_file(export_dir, output_dir, manifest, tally, verbose)
    movement_rows_read, movement_written, non_finite_movement_rows = _write_movement(
        export_dir / "movement.parquet", output_dir, verbose
    )
    # Not a loss either, but a strict parser rejects the line.
    tally.bump("non_finite_movement_rows", non_finite_movement_rows)

    upstream_row_counts = _upstream_row_counts(upstream_quality, {
        "movement_rows": movement_rows_read,
        "net_guid_rows": counts.net_guid_rows_read,
        "event_rows": counts.timeline_rows_read,
    }, tally)

    adapter_accounting = {
        "schema_version": BUNDLE_SCHEMA_VERSION,
        "source_key": source_key,
        "events_written": counts.events_written,
        "events_time_ms_regressions": counts.time_ms_regressions,
        "movement_rows_read": movement_rows_read,
        "movement_rows_written": movement_written,
        "net_guid_rows_read": counts.net_guid_rows_read,
        "server_timeline_rows_read": counts.timeline_rows_read,
        "server_timeline_events_written": counts.timeline_written,
        "field_rows_read": counts.field_rows,
        "field_rows_unresolved_class_net_cache": counts.unresolved_cnc_rows,
        "upstream_row_counts": upstream_row_counts,
        # Every counter, zeros included.
        "losses": dict(tally),
    }
    _write_manifest(manifest, output_dir, adapter_accounting)

    return {
        "events_written": counts.events_written,
        "movement_written": movement_written,
        "tally": tally,
    }


def _print_summary(output_dir: Path, result: dict) -> None:
    """The console summary, from `convert` after the publish commit, so it
    names the final path; "complete" only when nothing was lost."""
    tally = result["tally"]
    if tally.total:
        console(f"\nConversion finished WITH LOSSES: {output_dir}")
    else:
        console(f"\nConversion complete: {output_dir}")
    print(f"  events.ndjson:   {result['events_written']:,} lines")
    print(f"  movement.ndjson: {result['movement_written']:,} lines")
    print("  manifest.json:   written")
    for line in tally.lines():
        print(line)


def _source_key(export_dir: Path, manifest: dict) -> str:
    """Stable across re-exports. Ignore run timings and adapter diagnostics."""
    identity = {key: manifest.get(key) for key in (
        "source_file", "source_size_bytes", "replay_build", "duration_ms",
        "timestamp_ticks", "guid",
    )}
    # Old/minimal exports can lack the replay identifiers. Scope those to
    # their export path without copying that path into the bundle.
    guid = identity["guid"]
    if guid is not None and (not isinstance(guid, list) or len(guid) != 4 or
                             any(type(n) is not int or not 0 <= n < 1 << 32 for n in guid)):
        raise ValueError("manifest guid must contain four unsigned 32-bit words")
    if identity["source_file"] is not None and not isinstance(identity["source_file"], str):
        raise ValueError("manifest source_file must be a string")
    if not identity["timestamp_ticks"] and not any(guid or ()):
        identity["export_dir"] = str(export_dir)
    return hashlib.sha256(json.dumps(identity, sort_keys=True).encode()).hexdigest()


def _default_output(export_dir: Path, manifest: dict) -> Path:
    key = _source_key(export_dir, manifest)
    source = manifest.get("source_file")
    stem = PureWindowsPath(source).stem if source else export_dir.name
    # A manifest can contain a drive-qualified leaf even after taking the
    # stem. Keep the generated name a single relative component on both OSes.
    stem = re.sub(r'[<>:"/\\|?*\x00-\x1f]', "_", stem).strip(". ")
    # Reserve space for the separator and digest within a 255-byte component.
    # The digest still identifies the full, untruncated source.
    stem = stem.encode("utf-8")[:255 - 13].decode("utf-8", errors="ignore")
    name = f"{stem or 'replay'}-{key[:12]}"
    return Path(__file__).resolve().parent.parent / "out" / "valplay_bundle" / name


def _reject_link(output_dir: Path) -> None:
    if is_link(output_dir):
        raise ValueError(f"refusing linked bundle directory: {output_dir}")


def _validate_separate_trees(export_dir: Path, output_dir: Path) -> tuple[Path, Path]:
    """Reject equal, nested, and aliased input/output trees before any write."""
    _reject_link(output_dir)
    source = export_dir.resolve()
    destination = output_dir.resolve()
    # is_relative_to holds for equal paths too.
    if source.is_relative_to(destination) or destination.is_relative_to(source):
        raise ValueError(
            f"export and output directories must not overlap: {source} / {destination}"
        )
    return source, destination


def _check_destination(output_dir: Path, source_key: str) -> None:
    """Allow an empty directory or exactly this adapter's same-source files."""
    _reject_link(output_dir)
    if not path_exists(output_dir):
        return
    error = f"refusing to replace unrelated or modified bundle: {output_dir}. Choose a new -o path"
    if not is_dir(output_dir):
        raise ValueError(error)
    names = set()
    for item in output_dir.iterdir():
        if item.name not in BUNDLE_FILES or is_link(item) or not is_file(item):
            raise ValueError(error)
        names.add(item.name)
    if not names:
        return
    if names != set(BUNDLE_FILES):
        raise ValueError(error)
    try:
        previous = load_manifest(output_dir)
    except ValueError as exc:
        raise ValueError(error) from exc
    if not (previous.get("converter") == BUNDLE_CONVERTER
            and type(previous.get("bundle_schema_version")) is int
            and previous.get("bundle_schema_version") == BUNDLE_SCHEMA_VERSION
            and isinstance(previous.get("adapter"), dict)
            and previous["adapter"].get("source_key") == source_key):
        raise ValueError(error)


def _remove_old_bundle(backup: Path) -> None:
    # Never recursively remove a formerly user-visible directory. Any late
    # additions survive and rmdir reports the leftover backup.
    for name in BUNDLE_FILES:
        (backup / name).unlink(missing_ok=True)
    backup.rmdir()


def _publish_bundle(transaction: Path, output_dir: Path, source_key: str) -> None:
    """Publish a verified staged bundle, rolling back an existing bundle."""
    parent = output_dir.parent.resolve()
    staging, backup = transaction / "new", transaction / "old"
    _reject_link(transaction)
    _reject_link(staging)
    _reject_link(output_dir)
    require_descendant(transaction, parent)
    require_descendant(output_dir, parent)
    if path_lexists(backup):
        raise ValueError(f"backup already exists: {backup}")
    replacing = path_exists(output_dir)
    try:
        if replacing:
            os.replace(output_dir, backup)
            # Conversion can take minutes. Recheck the exact tree moved
            # aside, rolling it back if its contents changed meanwhile.
            _check_destination(backup, source_key)
        os.replace(staging, output_dir)
    except BaseException:
        # An interrupt can arrive as soon as either rename completes.
        # The two paths reveal which move took effect.
        if replacing:
            try:
                if path_lexists(backup):
                    if path_lexists(output_dir):
                        best_effort_stderr(f"warning: previous bundle remains at {backup}")
                    else:
                        os.replace(backup, output_dir)
            except OSError as exc:
                raise OSError(f"could not restore previous bundle from {backup}: {exc}") from exc
        raise
    if replacing:
        try:
            _remove_old_bundle(backup)
        except OSError as exc:
            # Past the commit point, failure would be false and invite a retry
            # over the new bundle; the old one is left recoverable.
            best_effort_stderr(
                f"warning: published {output_dir}, but could not remove old "
                f"backup {backup}: {exc}"
            )


def _input_generation(export_dir: Path) -> dict:
    """Detect in-place changes and same-sized replacements between table reads."""
    files = {}
    for name in ("manifest.json", "fields.parquet", "actors.parquet",
                 "net_guids.parquet", "events.parquet", "movement.parquet"):
        path = export_dir / name
        if not is_file(path):
            raise FileNotFoundError(f"{name} not found in {export_dir}")
        files[name] = file_stamp(path)
    return files


def convert(export_dir: Path, output_dir: Path, *, verbose: bool = False):
    """Transactionally convert one export without modifying either old tree."""
    export_dir, output_dir = _validate_separate_trees(export_dir, output_dir)
    # `vrfkit export` writes all six in one transaction: an export missing one
    # is regenerated, never converted with stand-ins.
    before = _input_generation(export_dir)
    manifest = load_manifest(export_dir)
    source_key = _source_key(export_dir, manifest)
    _check_destination(output_dir, source_key)
    output_dir.parent.mkdir(parents=True, exist_ok=True)
    parent = output_dir.parent.resolve()
    require_descendant(output_dir, parent)
    transaction = Path(tempfile.mkdtemp(prefix=".bundle.", dir=parent))
    staging = transaction / "new"
    try:
        if transaction == output_dir:
            raise ValueError("temporary bundle directory collides with output")
        staging.mkdir()
        result = _convert_into(export_dir, staging, manifest, source_key, verbose=verbose)
        if _input_generation(export_dir) != before:
            raise ValueError("input changed during bundle conversion")
        _publish_bundle(transaction, output_dir, source_key)
    finally:
        # Remove only our own staging tree. A failed rollback or a late
        # addition to the previous bundle must leave the old tree intact.
        try:
            _reject_link(transaction)
            _reject_link(staging)
            if path_exists(staging):
                remove_tree(staging, transaction)
            if not path_lexists(transaction / "old"):
                transaction.rmdir()
        except (OSError, ValueError) as exc:
            best_effort_stderr(f"warning: could not clean up {transaction}: {exc}")
    _print_summary(output_dir, result)
    return result


# ---------------------------------------------------------------------------
# Entry point
# ---------------------------------------------------------------------------
def main():
    parser = argparse.ArgumentParser(
        description="Convert vrfkit Parquet export to valplay NDJSON bundle"
    )
    parser.add_argument("export_dir", type=Path,
                        help="vrfkit export directory")
    parser.add_argument("-o", "--output", type=Path, default=None,
                        help="Output directory (default: out/valplay_bundle/<stem>-<source key>)")
    parser.add_argument("-v", "--verbose", action="store_true",
                        help="Print progress messages")
    args = parser.parse_args()
    # The conversion creates many short-lived acyclic values per packet.
    collecting = gc.isenabled()
    gc.disable()
    try:
        export_dir = args.export_dir.resolve()
        output_dir = args.output
        if output_dir is None:
            manifest = load_manifest(export_dir)
            output_dir = _default_output(export_dir, manifest)
        convert(export_dir, output_dir, verbose=args.verbose)
    except (OSError, ValueError, LookupError, TypeError, OverflowError, RecursionError,
            pa.ArrowException) as exc:
        sys.exit(display_text(f"FAILED: {exc}", sys.stderr))
    finally:
        if collecting:
            gc.enable()


if __name__ == "__main__":
    main()
