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
import gc
import hashlib
import json
import math
import os
import re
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
from atomic_io import (best_effort_stderr, console, display_text, file_stamp, is_dir, is_file, is_link,  # noqa: E402
                       load_manifest, path_exists, path_lexists, remove_tree, require_descendant)
from bundle_packets import (EventPlan, FieldColumns, RowGroups, group_rows, packed_key, packet_order,  # noqa: E402
                            packet_windows, required_column, write_events)
from bundle_payloads import (COMBAT_REPORT_GROUP, RAW_BLOB_PREFERRED, RAW_SOURCED_RPC_PARAMS,  # noqa: E402
                             TAG_GROUP, declared_names, property_payload, raw_blob, rpc_events,
                             to_package_path)
from bundle_shots import ShotContext, f32_shortest, load_net_guids  # noqa: E402
from export_scan import declaration_groups, is_u32  # noqa: E402
from wire_bits import (column_rows, column_values, read_parquet, require_projection,  # noqa: E402
                       require_text_columns, uint32_column)


# vrf-export's reserved field name for a whole unresolved ClassNetCache block:
# preservation data, excluded before grouping (its path need not carry the suffix).
UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME = (
    "__vrfkit_unresolved_class_net_cache_payload__"
)

# Separates an RPC group from a property group. Both constants are pinned by
# crates/vrfkit/tests/adapter_contract.rs: a drift reclassifies every RPC.
CLASS_NET_CACHE_SUFFIX = "_ClassNetCache"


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


def _json_scalar_column(arr, *, shorten=False, grid=None):
    """The JSON text of a 1-D numpy float array, once per distinct value.

    Returns ``(texts, inverse)``: a pa.string() array of each distinct value's
    text and a pa.int32() array mapping every row to it, so
    `texts.take(inverse)` is the column's text with no Python object per row.
    The columns are quantized: few distinct values per column.

    The contract is per value (`MovementTextRuleTests`): `_JSON.encode(
    f32_shortest(v))` with `shorten=True`, else `_JSON.encode(v)`,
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
            pa.array(arr), _JSON.encode, shorten=f32_shortest if shorten else None, grid=grid)

    return arrow_json.float64_tokens(pa.array(arr), _JSON.encode)


# Conversion phases
#
# A window ends only between packets. Its stable sort keeps events tying on
# (packet_id, time_ms) in phase order (actors, properties, RPCs, server
# timeline) and in the original append order inside each phase.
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
        sourced = RAW_SOURCED_RPC_PARAMS.get(function)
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


def _load_field_columns(batches, group_index) -> FieldColumns:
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
            values.frombytes(_column_bytes(required_column(batch, name, "fields")))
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

    return FieldColumns(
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
    ordered, packet_keys = packet_order(fields, batch_size=_FIELD_BATCH_ROWS, times=time1)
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
            event["payload_seconds"] = f32_shortest(seconds)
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
    return {axis: None if value is None else f32_shortest(value)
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
        required_column(table, key, "actors")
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
                to_package_path(class_path) if class_path else None)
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
    # A repeated key keeps its first position and its last value.
    payload = {names[i]: values[i] for i in row_indices}
    if len(payload) != len(row_indices):
        tally.bump("property_key_collisions", len(row_indices) - len(payload))
    # The C encoder is faster for larger objects.
    if len(payload) > 6:
        return _event_json(payload, tally)
    return '{' + ','.join([quote(k) + ':' + _number_text(v, tally) for k, v in payload.items()]) + '}'


class _EventCounts:
    """What writing events.ndjson measured, for the manifest and the summary."""

    __slots__ = ("field_rows", "unresolved_cnc_rows", "net_guid_rows_read",
                 "events_written", "time_ms_regressions",
                 "timeline_rows_read", "timeline_written", "shots", "resolved_weapons")

    def __init__(self):
        for name in self.__slots__:
            setattr(self, name, 0)


def _plan_property_events(cols: FieldColumns, prop_groups: RowGroups,
                          tally: _Tally, plan: EventPlan, combat_report_names=None):
    """Register one export_group_received event per replicated-property group:
    its key is the packet and time of its first row, and it is built, counted
    and encoded when `plan` is written."""
    first = prop_groups.first_rows()
    numeric = numpy.frombuffer(cols.flat_number, dtype=bool)
    flat = ~prop_groups.any_row(~numeric)
    single = (flat & (prop_groups.sizes() == 1)).tolist()
    flat = flat.tolist()
    quote = lru_cache(maxsize=4096)(_JSON.encode)
    first_rows = first.tolist()
    names, values = cols.field_name, cols.typed

    def build(slot):
        row = first_rows[slot]
        ms = cols.time_ms[row]
        actor, obj = cols.actor[row], cols.obj[row]
        gp = cols.group_names[cols.group_id[row]]
        if flat[slot] and COMBAT_REPORT_GROUP not in gp:
            if single[slot]:
                payload = '{' + quote(names[row]) + ':' + _number_text(values[row], tally) + '}'
            else:
                payload = _flat_payload_text(cols, prop_groups.rows_of(slot), tally, quote)
        else:
            value = property_payload(cols, prop_groups.rows_of(slot), tally, gp, combat_report_names)
            payload = _event_json(value, tally)
        return (f'{{"type":"export_group_received","time_ms":{ms},"export_group_path":{quote(gp)},'
                f'"actor_net_guid":{actor},"object_net_guid":{obj if obj >= 0 else actor},"payload":{payload}}}')

    plan.add_source(build, numpy.asarray(cols.packet_id)[first], numpy.asarray(cols.time_ms)[first])


def _plan_rpc_events(cols: FieldColumns, rpc_groups: RowGroups,
                     shot_ctx: ShotContext, tally: _Tally, plan: EventPlan, counts: _EventCounts):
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

    kept = keep.tolist()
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
                return rpc_events(cols, rows, shot_ctx, tally)
            value = typed[i]
            if value is None:
                if raw[i] is None:
                    count -= 1
                    empty += "." in names[i]
                    continue
                value = raw_blob(raw[i], widths[i])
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
            rows = rpc_groups.rows_of(kept[slot])
            row = rows[0]
            shot, name, payload = invocation(rows)
        if name is None:
            raise ValueError("RPC lost its function after grouping")
        obj = cols.obj[row]
        obj_text = "null" if obj < 0 else obj
        body = "null" if payload is None else _event_json(payload, tally)
        rpc = (f'{{"type":"rpc_received","time_ms":{cols.time_ms[row]},"function_name":{quote(name)},'
               f'"actor_net_guid":{cols.actor[row]},"object_net_guid":{obj_text},"payload":{body}}}')
        if shot is None:
            return rpc
        counts.shots += 1
        counts.events_written += 1  # the extra line before this RPC
        if shot["shot"]["equippable"] is not None:
            counts.resolved_weapons += 1
        return _event_json(shot, tally) + "\n" + rpc

    plan.add_source(
        build,
        numpy.asarray(cols.packet_id)[first[keep]],
        numpy.asarray(cols.time_ms)[first[keep]])


#: Every movement.parquet column `_write_movement` reads. The export declares
#: all of them non-null (vrf-export/src/tables/movement.rs).
_MOVEMENT_COLUMNS = ("time_ms", "packet_id", "character_net_guid",
                     "pos_x", "pos_y", "pos_z", "vel_x", "vel_y", "vel_z",
                     "yaw", "pitch")


def _write_movement_window(handle, table, template):
    """Collapse and encode a sequence of complete packets in source order."""
    n_mv = table.num_rows

    def load(name):
        return required_column(table, name, "movement").to_numpy(zero_copy_only=False)

    # The last sub-move per (packet, character), as the reference keeps: a
    # packet's move chain shares one time_ms, and valplay's posture.py counts
    # a dt=0 leg short (distance_m 3.1-5.2 m low). Keyed on the PACKET, never
    # the millisecond, which also merges two packets landing in one ms. The
    # first index of each (packet << 32 | char) key in the reversed array is
    # its last in the original; both are uint32, so the pack cannot collide.
    character = load("character_net_guid")
    key64 = packed_key(load("packet_id"), character)
    first_in_rev = numpy.unique(key64[::-1], return_index=True)[1]
    keep = numpy.sort((n_mv - 1) - first_in_rev)
    del key64, first_in_rev

    # Positions and velocities are float32 written shortest (349.99, not
    # 349.989990234375); yaw and pitch widened, as the reference writes them.
    # Arrow's cast produces the exact JSON digits for the two u32 fields.
    int_slots = (pa.array(load("time_ms")[keep]), pa.array(character[keep]))
    del character
    non_finite = numpy.zeros(len(keep), dtype=bool)
    float_texts = []
    for name in _MOVEMENT_COLUMNS[3:]:
        kept = load(name)[keep]
        non_finite |= ~numpy.isfinite(kept)
        float_texts.append(_json_scalar_column(kept, shorten=name.startswith(("pos_", "vel_")),
                                               grid=arrow_json.MOVEMENT_GRIDS.get(name)))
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
        ordered, _ = packet_order(source, batch_size=_MOVEMENT_BATCH_ROWS)
        for batches, _ in packet_windows(source, _MOVEMENT_COLUMNS, _MOVEMENT_BATCH_ROWS, ordered):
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


# Main conversion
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
    guid_outer, guid_path, counts.net_guid_rows_read = load_net_guids(export_dir)
    guid_class, actors = _build_actor_events(export_dir, verbose, tally)
    combat_report_names = declared_names(manifest, include_tags=True)
    shot_ctx = ShotContext(combat_report_names.pop(TAG_GROUP, {}), guid_outer, guid_path, guid_class)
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
        for batches, through in packet_windows(source, projection, _FIELD_BATCH_ROWS, ordered):
            cols = _load_field_columns(batches, group_index)
            if ordered:
                # Release the completed slices held by the suspended window iterator.
                batches.clear()
            prop_groups, rpc_groups, unresolved = group_rows(cols, first_parameters)
            counts.field_rows += cols.n_rows
            counts.unresolved_cnc_rows += unresolved
            # Every tied packet stays in one window, in conversion phase order.
            plan = EventPlan()
            plan.add_encoded(actors, through)
            _plan_property_events(cols, prop_groups, tally, plan, combat_report_names)
            _plan_rpc_events(cols, rpc_groups, shot_ctx, tally, plan, counts)
            plan.add_encoded(timeline, through, counts)
            written, regressions, previous_time = write_events(plan, handle, previous_time)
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


# Entry point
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
