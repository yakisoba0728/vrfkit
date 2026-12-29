"""Build JSON token columns without materializing a row dictionary per record."""
from __future__ import annotations

from functools import lru_cache

from ..wire import InputError

ANGLE, VELOCITY = "angle", "velocity"
MOVEMENT_GRIDS = {"yaw": ANGLE, "pitch": ANGLE, **dict.fromkeys(("vel_x", "vel_y", "vel_z"), VELOCITY)}


def offsets(column):
    import numpy as np
    import pyarrow as pa

    if not (pa.types.is_binary(column.type) or pa.types.is_large_binary(column.type)
            or pa.types.is_string(column.type) or pa.types.is_large_string(column.type)):
        raise InputError("expected variable length binary or UTF-8 data")
    width = 8 if column.type in (pa.large_binary(), pa.large_string()) else 4
    return np.frombuffer(column.buffers()[1], dtype=f"<i{width}", offset=width * column.offset, count=len(column) + 1)


def string_bytes(column):
    span = offsets(column)
    return memoryview(column.buffers()[2])[int(span[0]):int(span[-1])]


class LineTemplate:
    """Render one fixed set of punctuation between a sequence of token arrays."""

    def __init__(self, fragments, rows, text_type=None):
        import numpy as np
        import pyarrow as pa

        self.text_type = text_type or pa.string()
        self.parts = tuple(pa.scalar(part, self.text_type) for part in fragments)
        self.rows = rows
        count = len(self.parts) - 1
        if count < 1 or rows < 0:
            raise InputError("invalid line template")
        self._order = None
        # Cache a small gather map for the common complete-block case. The
        # leading columns are contiguous tokens, followed by all literals.
        budget = sum(len(v.as_buffer()) for v in self.parts) + 4 * (2 * count + 1)
        if rows and rows * budget <= 1024 * 1024:
            order = np.empty((rows, count * 2 + 1), dtype=np.int32)
            col = np.arange(count, dtype=np.int32)
            order[:, 1::2] = col * rows + np.arange(rows, dtype=np.int32)[:, None]
            order[:, ::2] = count * rows + np.arange(count + 1, dtype=np.int32)
            self._order = pa.array(order.ravel())
            self.literals = pa.array(self.parts, type=self.text_type)

    def write(self, handle, columns):
        import pyarrow as pa
        import pyarrow.compute as pc

        if len(columns) + 1 != len(self.parts) or len({len(c) for c in columns}) != 1:
            raise InputError("token columns differ from the line template")
        if self._order is not None and len(columns[0]) == self.rows:
            arrays = [c.fill_null("null") if c.null_count else c for c in columns]
            data = pa.concat_arrays([*arrays, self.literals]).take(self._order)
        else:
            pieces = [None] * (len(columns) * 2 + 1)
            pieces[::2], pieces[1::2] = self.parts, columns
            data = pc.binary_join_element_wise(*pieces, pa.scalar("", self.text_type),
                                               null_handling="replace", null_replacement="null")
        handle.write(string_bytes(data))


def _decimal_tokens(array, encode, shorten, text_type):
    """Take the fast Arrow path only inside the common positional formatting band."""
    import numpy as np
    import pyarrow as pa
    import pyarrow.compute as pc

    values = array.to_numpy()
    render = (lambda x: encode(shorten(x))) if shorten else encode
    if not shorten and len(values) < 256:
        return pa.array([render(x) for x in values.tolist()], type=text_type)
    with np.errstate(invalid="ignore", over="ignore"):
        magnitude = np.abs(values.astype(np.float64, copy=False))
        whole = magnitude == np.trunc(magnitude)
        safe = (~whole & (magnitude >= 0.0001) & (magnitude < 1_000_000))
        if shorten:
            safe |= whole & (magnitude > 0) & (magnitude < (1 << 24))
    if not safe.any():
        return pa.array([render(x) for x in values.tolist()], type=text_type)
    text = pc.cast(array if shorten else pc.cast(array, pa.float64()), text_type)
    if safe.all():
        return text
    exceptions = pa.array([render(x) for x in values[~safe].tolist()], type=text_type)
    return pc.replace_with_mask(text, pa.array(~safe), exceptions)


def _grid(points, name):
    import numpy as np

    if name == ANGLE:
        return points.astype(np.float32) * (360 / 65536)
    return points.view(np.int16).astype(np.float32) / 10


@lru_cache(maxsize=6)
def _dictionary(name, short, text_type):
    import numpy as np
    import pyarrow as pa

    values = pa.array(_grid(np.arange(1 << 16, dtype=np.uint16), name))
    return values.cast(text_type) if short else _decimal_tokens(values, repr, None, text_type)


def float32_tokens(column, encode, *, shorten=None, text_type=None, grid=None):
    """Index the actual bits. In particular positive and negative zero stay distinct."""
    import numpy as np
    import pyarrow as pa

    kind = text_type or pa.string()
    if column.type != pa.float32():
        raise InputError("expected float32")
    eligible = grid == VELOCITY or (grid == ANGLE and shorten is None)
    if eligible and len(column) >= 512 and column.null_count == 0:
        original = column.to_numpy()
        with np.errstate(all="ignore"):
            scale = 10 if grid == VELOCITY else 65536 / 360
            keys = np.rint(original * scale).astype(np.uint16)
        if np.array_equal(original.view(np.uint32), _grid(keys, grid).view(np.uint32)):
            return _dictionary(grid, shorten is not None, kind), pa.array(keys, pa.int32())
    index = column.view(pa.uint32()).dictionary_encode()
    return _decimal_tokens(index.dictionary.view(column.type), encode, shorten, kind), index.indices


def float64_tokens(column, encode, *, text_type=None):
    import pyarrow as pa

    if column.type != pa.float64():
        raise InputError("expected float64")
    index = column.view(pa.uint64()).dictionary_encode()
    tokens = _decimal_tokens(index.dictionary.view(column.type), encode, None, text_type or pa.string())
    return tokens, index.indices
