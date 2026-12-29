"""Publish the last submove of each character in each packet in original order."""
from __future__ import annotations

from ..parquet import arrow_json
from ..parquet._io import check_cancel
from ..parquet.bundle_packets import packed_key, packet_order, packet_windows, required_column
from ..parquet.reader import projected_file
from ..wire import InputError
from .valplay_events import ENCODE, f32_shortest

BATCH_ROWS = 65536
BLOCK_ROWS = 4096
COLUMNS = ("time_ms", "packet_id", "character_net_guid", "pos_x", "pos_y", "pos_z",
           "vel_x", "vel_y", "vel_z", "yaw", "pitch")
FRAGMENTS = ('{"time_ms":', ',"shooter_character_net_guid":', ',"position":{"x":', ',"y":', ',"z":',
             '},"velocity":{"x":', ',"y":', ',"z":', '},"yaw":', ',"pitch":', '}\n')


def scalar_tokens(array, *, shorten=False, grid=None):
    import numpy as np
    import pyarrow as pa

    if array.dtype.kind != "f" or array.dtype.itemsize not in (4, 8):
        raise InputError("movement values must be float32 or float64")
    if len(array) > np.iinfo(np.int32).max:
        raise InputError("movement window exceeds the index range")
    if array.dtype.itemsize == 8:
        if not shorten:
            return arrow_json.float64_tokens(pa.array(array), ENCODE)
        with np.errstate(invalid="ignore", over="ignore"):
            narrowed = array.astype(np.float32)
        if (np.isfinite(array) & ~np.isfinite(narrowed)).any():
            raise InputError("movement coordinate outside the float32 range")
        array = narrowed
    return arrow_json.float32_tokens(pa.array(array), ENCODE, grid=grid, shorten=f32_shortest if shorten else None)


def write_window(table, output, template):
    import numpy as np
    import pyarrow as pa

    def values(name):
        return required_column(table, name, "movement").to_numpy(zero_copy_only=False)

    body = values("character_net_guid")
    keys = packed_key(values("packet_id"), body)
    _, backward = np.unique(keys[::-1], return_index=True)
    keep = np.sort(len(keys) - 1 - backward)
    del keys, backward
    stamps = [pa.array(v[keep]) for v in (values("time_ms"), body)]
    invalid = np.zeros(len(keep), bool)
    arrays = []
    for name in COLUMNS[3:]:
        column = values(name)[keep]
        invalid |= ~np.isfinite(column)
        arrays.append(scalar_tokens(column, shorten=name not in ("yaw", "pitch"),
                                    grid=arrow_json.MOVEMENT_GRIDS.get(name)))
    for start in range(0, len(keep), BLOCK_ROWS):
        check_cancel()
        parts = [item.slice(start, BLOCK_ROWS).cast(pa.string()) for item in stamps]
        parts.extend(words.take(index.slice(start, BLOCK_ROWS)) for words, index in arrays)
        template.write(output, parts)
    return len(keep), int(invalid.sum())


def write(source, folder):
    import pyarrow as pa

    published, non_finite = 0, 0
    with projected_file(source.table("movement"), COLUMNS) as reader, (folder / "movement.ndjson").open("xb") as output:
        ordered, _ = packet_order(reader, batch_size=BATCH_ROWS)
        count = reader.metadata.num_rows
        template = arrow_json.LineTemplate(FRAGMENTS, min(count, BLOCK_ROWS))
        for batches, _ in packet_windows(reader, COLUMNS, BATCH_ROWS, ordered):
            table = pa.Table.from_batches(batches, schema=pa.schema([reader.schema_arrow.field(key) for key in COLUMNS]))
            if len(table):
                n, invalid = write_window(table, output, template)
                published += n
                non_finite += invalid
            del table
    return count, published, non_finite
