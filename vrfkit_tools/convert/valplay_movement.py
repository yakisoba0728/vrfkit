"""Publish the last submove of each character in each packet in original order."""
from __future__ import annotations

from ..parquet import arrow_json
from ..parquet._io import check_cancel
from ..parquet.bundle_packets import packed_key, packet_order, packet_windows, required_column
from ..parquet.reader import plain, projected_file
from ..wire import InputError
from .valplay_events import ENCODE, f32_shortest

BATCH_ROWS = 65536
BLOCK_ROWS = 4096
TOKEN_ROWS = 65536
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


def _write_tokens(output, stamps, coordinates):
    """Gather punctuation, dense stamps and dictionary entries in one take per block."""
    import numpy as np
    import pyarrow as pa

    size = len(stamps[0])
    fields = [pa.array(FRAGMENTS), *(pa.array(v).cast(pa.string()) for v in stamps)]
    fields.extend(words for words, _ in coordinates)
    tokens = pa.concat_arrays(fields)
    # TOKEN_ROWS bounds both the dictionaries and their dense indices. Token zero
    # is the leading punctuation, followed by the rest of the fixed fragments.
    bases = np.cumsum([len(column) for column in fields[:-1]], dtype=np.int32)
    indices = [index.to_numpy() for _, index in coordinates]
    gather = np.empty((min(size, BLOCK_ROWS), 2 * len(FRAGMENTS) - 1), dtype=np.int32)
    gather[:, ::2] = np.arange(len(FRAGMENTS), dtype=np.int32)
    for start in range(0, size, BLOCK_ROWS):
        check_cancel()
        stop = min(start + BLOCK_ROWS, size)
        block = gather[:stop - start]
        dense = np.arange(start, stop, dtype=np.int32)
        for i, base in enumerate(bases):
            keys = dense if i < 2 else indices[i - 2][start:stop]
            np.add(keys, base, out=block[:, 2 * i + 1])
        data = tokens.take(pa.array(block.ravel()))
        output.write(arrow_json.string_bytes(data))


def _coordinate_blocks(table, keep):
    """Gather sorted survivors locally so Arrow never joins a whole coordinate window."""
    import pyarrow as pa

    coordinates = table.select(COLUMNS[3:])
    for name in coordinates.column_names:
        # Nulls and wrong types are errors even in a discarded submove.
        if required_column(coordinates, name, "movement").type not in (pa.float32(), pa.float64()):
            raise InputError("movement values must be float32 or float64")
    base = cursor = 0
    for batch in coordinates.to_batches():
        end = base + len(batch)
        stop = int(keep.searchsorted(end))
        for start in range(cursor, stop, TOKEN_ROWS):
            check_cancel()
            selected = keep[start:min(start + TOKEN_ROWS, stop)]
            if selected[-1] - selected[0] + 1 == len(selected):
                hits = batch.slice(int(selected[0]) - base, len(selected))
            else:
                hits = batch.take(pa.array(selected - base))
            yield selected, hits
        base, cursor = end, stop


def write_window(table, output):
    import numpy as np

    def values(name):
        return required_column(table, name, "movement").to_numpy(zero_copy_only=False)

    body = values("character_net_guid")
    keys = packed_key(values("packet_id"), body)
    backward = np.unique(keys[::-1], return_index=True)[1]
    keep = np.sort(len(keys) - 1 - backward)
    del keys, backward
    # Finish packet deduplication before bounding the rendering workspace. A
    # shuffled input or a single packet can span many Parquet batches.
    times = values("time_ms")
    non_finite = 0
    for selected, hits in _coordinate_blocks(table, keep):
        invalid = np.zeros(len(selected), bool)
        arrays = []
        for name, data in zip(COLUMNS[3:], hits.columns, strict=True):
            column = plain(data).to_numpy()
            invalid |= ~np.isfinite(column)
            arrays.append(scalar_tokens(column, shorten=name not in ("yaw", "pitch"),
                                        grid=arrow_json.MOVEMENT_GRIDS.get(name)))
        _write_tokens(output, (times[selected], body[selected]), arrays)
        non_finite += int(invalid.sum())
    return len(keep), non_finite


def write(source, folder):
    import pyarrow as pa

    published, non_finite = 0, 0
    with projected_file(source.table("movement"), COLUMNS) as reader, (folder / "movement.ndjson").open("xb") as output:
        ordered, _ = packet_order(reader, batch_size=BATCH_ROWS)
        count = reader.metadata.num_rows
        for batches, _ in packet_windows(reader, COLUMNS, BATCH_ROWS, ordered):
            table = pa.Table.from_batches(batches, schema=pa.schema([reader.schema_arrow.field(key) for key in COLUMNS]))
            if len(table):
                n, invalid = write_window(table, output)
                published += n
                non_finite += invalid
            del table
    return count, published, non_finite
