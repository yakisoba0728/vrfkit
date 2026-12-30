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
    # Grid-aligned axes can share an immutable token dictionary. Concatenate
    # that dictionary once and reuse its base for each referring axis.
    bases = [len(FRAGMENTS), len(FRAGMENTS) + size]
    offset = bases[-1] + size
    shared = {}
    for words, _ in coordinates:
        key = id(words)
        if key not in shared:
            shared[key] = offset
            fields.append(words)
            offset += len(words)
        bases.append(shared[key])
    tokens = pa.concat_arrays(fields)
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
    base = cursor = first = 0
    pieces = []
    for batch in coordinates.to_reader():
        end = base + len(batch)
        stop = int(keep.searchsorted(end))
        while cursor < stop:
            check_cancel()
            after = min(first + TOKEN_ROWS, stop)
            selected = keep[cursor:after]
            if selected[-1] - selected[0] + 1 == len(selected):
                pieces.append((batch.slice(int(selected[0]) - base, len(selected)), None))
            else:
                pieces.append((batch, pa.array(selected - base)))
            cursor = after
            if cursor == first + TOKEN_ROWS:
                yield keep[first:cursor], pieces
                first, pieces = cursor, []
        base = end
    if pieces:
        yield keep[first:], pieces


def _gather(pieces, index):
    """Join only the selected spans of one coordinate, including packet tails."""
    import pyarrow as pa

    parts = []
    for batch, indices in pieces:
        column = batch.column(index)
        parts.append(column if indices is None else column.take(indices))
    data = parts[0] if len(parts) == 1 else pa.chunked_array(parts)
    return plain(data).to_numpy(zero_copy_only=False)


def write_window(table, output):
    import numpy as np

    def values(name):
        return required_column(table, name, "movement").to_numpy(zero_copy_only=False)

    body = values("character_net_guid")
    keys = packed_key(values("packet_id"), body)
    # Stable grouping puts the last physical submove at each run's end.
    # Mark it in input order so the surviving rows need no second sort.
    last = np.ones(len(keys), dtype=bool)
    if np.any(keys[1:] < keys[:-1]):
        order = np.argsort(keys, kind="stable")
        grouped = keys[order]
        last[order[:-1]] = grouped[1:] != grouped[:-1]
        del order, grouped
    else:
        last[:-1] = keys[:-1] != keys[1:]
    keep = np.flatnonzero(last)
    del keys, last
    # Finish packet deduplication before bounding the rendering workspace. A
    # shuffled input or a single packet can span many Parquet batches.
    times = values("time_ms")
    non_finite = 0
    for selected, pieces in _coordinate_blocks(table, keep):
        invalid = np.zeros(len(selected), bool)
        arrays = []
        for index, name in enumerate(COLUMNS[3:]):
            column = _gather(pieces, index)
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
