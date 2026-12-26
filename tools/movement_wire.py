"""Verify the versioned movement_wire reader pipe against one main export.

Each private 116-byte record repeats all 14 movement columns. Pair the
remaining bytes by physical row ordinal only after the comparison succeeds.
"""
from __future__ import annotations

from pathlib import Path
import struct
import subprocess

import numpy as np
import pyarrow as pa
import pyarrow.parquet as pq

from atomic_io import sha256_file
from wire_bits import WireError

INTS = ("time_ms", "packet_id", "character_net_guid", "timestamp")
FLOATS = ("pos_x", "pos_y", "pos_z", "yaw", "pitch", "vel_x", "vel_y", "vel_z")
BYTES = ("movement_state", "move_type")
# The source actor and object own the RPC. The moving actor is a separate field.
SOURCE = ("initial_packet_id", "channel_index", "actor_net_guid", "object_net_guid")
CONTEXT = ("block_index", "rpc_index", "rpc_handle", "array_ordinal", "update_ordinal",
           "update_index", "component_ordinal", "move_index")
RAW = ("rotation_yaw_multiplier", "unused_byte", "optional_byte", "flags")
WORDS = ("input_x_word", "input_y_word", "input_z_word")
ROW = np.dtype([
    *((k, "<u4") for k in INTS), *((k, "<f4") for k in FLOATS),
    *((k, "u1") for k in BYTES + RAW), *((k, "<u2") for k in WORDS),
    *((k, "<u4") for k in SOURCE), ("bunch_index", "<u8"), *((k, "<u4") for k in CONTEXT),
])
COUNTERS = ("movement_rpc_errors", "movement_component_streams", "movement_component_complete",
            "movement_component_errors", "movement_component_empty", "movement_component_envelopes",
            "movement_component_payload_bytes", "movement_component_unused_bits",
            "movement_component_input_headers", "movement_component_discrepancy_headers",
            "movement_skipped_properties", "movement_skipped_property_bits", "movement_fast_forward_flags")
_FOOTER = struct.Struct(f"<{2 + len(COUNTERS)}Q")


def _take(stream, size):
    data = stream.read(size)
    if len(data) != size:
        raise WireError("truncated_movement_pipe")
    return data


def _compare(batch, rows):
    for names, expected in ((INTS, pa.uint32()), (FLOATS, pa.float32()), (BYTES, pa.uint8())):
        for name in names:
            col = batch.column(name)
            if col.null_count or col.type != expected:
                raise WireError("movement_column_type")
            values = col.to_numpy()
            actual = rows[name]
            if names == FLOATS:
                if not np.all(np.isfinite(values)):
                    raise WireError("nonfinite_movement")
                values, actual = values.view(np.uint32), actual.view("<u4")
            if not np.array_equal(values, actual):
                raise WireError("movement_mismatch_" + name)
    flags = np.ascontiguousarray(rows["flags"])
    move_type = np.ascontiguousarray(rows["move_type"])
    if (np.any(flags > 15) or np.any(move_type > 1)
            or np.any((move_type == 0) & ((flags & 2) != 0))
            or np.any(((flags & 4) == 0) & (rows["optional_byte"] != 0))
            or np.any(((flags & 8) == 0) & (rows["object_net_guid"] != 0))
            or np.any(rows["initial_packet_id"] > rows["packet_id"])):
        raise WireError("movement_pipe_shape")


def consume(stream, export, manifest, visit):
    """Call visit(start_ordinal, rows) in bounded batches. Results stay provisional."""
    if _take(stream, 8) != b"VRFMOV02":
        raise WireError("movement_pipe_version")
    length, = struct.unpack("<H", _take(stream, 2))
    build = manifest.get("replay_build") if isinstance(manifest, dict) else None
    if not length or not isinstance(build, str) or _take(stream, length) != build.encode("utf-8"):
        raise WireError("movement_pipe_build")
    count = 0
    with pq.ParquetFile(export / "movement.parquet", pre_buffer=False) as source:
        for batch in source.iter_batches(columns=[*INTS, *FLOATS, *BYTES], batch_size=65536, use_threads=False):
            rows = np.frombuffer(_take(stream, len(batch) * ROW.itemsize), ROW)
            _compare(batch, rows)
            visit(count, rows)
            del rows  # Release up to 7.25 MiB of pipe data before the next read.
            count += len(batch)
    if _take(stream, 8) != b"VRFEND02":
        raise WireError("movement_pipe_footer")
    try:
        quality = manifest["quality"]
        expected = [quality["movement_rows"], quality["content_blocks_lost"], *(quality["sink"][k] for k in COUNTERS)]
    except (KeyError, TypeError) as exc:
        raise WireError("movement_pipe_totals") from exc
    observed = list(_FOOTER.unpack(_take(stream, _FOOTER.size)))
    if (any(type(v) is not int for v in expected) or expected != observed
            or observed[0] != count or stream.read(1)):
        raise WireError("movement_pipe_totals")
    return count


def read(replay: Path, reader: Path, export: Path, manifest, visit):
    """Launch only the caller-specified local reader. No shell or intermediate trace."""
    reader, replay = reader.resolve(strict=True), replay.resolve(strict=True)
    before = {"reader": sha256_file(reader), "replay": sha256_file(replay)}
    with subprocess.Popen([reader, replay], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE) as process:
        try:
            count = consume(process.stdout, export, manifest, visit)
        except BaseException:
            process.terminate()
            raise
        if process.wait() != 0:
            raise WireError("movement_reader_exit")
    if before != {"reader": sha256_file(reader), "replay": sha256_file(replay)}:
        raise WireError("movement_source_changed")
    return count, before
