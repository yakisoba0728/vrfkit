"""Arrow number tokens and line assembly shared by the two streaming writers."""

from __future__ import annotations

from functools import lru_cache

import numpy as np
import pyarrow as pa
import pyarrow.compute as pc


def offsets(column: pa.Array) -> np.ndarray:
    """Offsets of a variable-width UTF-8 or binary array, relative to its buffer."""
    dtype = np.int64 if column.type in (pa.large_binary(), pa.large_string()) else np.int32
    return np.frombuffer(column.buffers()[1], dtype=dtype, count=len(column) + 1,
                         offset=column.offset * np.dtype(dtype).itemsize)


def string_bytes(column: pa.Array) -> memoryview:
    """Only the visible bytes, excluding buffer padding and other slices."""
    span = offsets(column)
    return memoryview(column.buffers()[2])[span[0]:span[-1]]


class LineTemplate:
    """Interleave constant JSON fragments and token columns into one UTF-8 block."""

    def __init__(self, fragments, rows, text_type=pa.string()):
        self.text_type = text_type
        parts = [pa.scalar(part, type=text_type) for part in fragments]
        self._parts = parts
        # Reserve one index per token and literal. Cap the permutation and
        # the repeated literal bytes for very wide schemas and long names.
        self._rows = rows
        width = 2 * len(parts) - 1
        if rows and rows * (4 * width + sum(len(p.as_buffer()) for p in parts)) <= 1 << 20:
            self._literals = pa.array(parts, type=text_type)
            self._null = pa.scalar("null", type=text_type)
            # Concatenate literals once, then column-major tokens. A single
            # gather puts their UTF-8 bytes directly into the order on disk.
            order = np.empty((rows, width), dtype=np.int32)
            order[:, ::2] = np.arange(len(parts))
            start = len(parts)
            cells = np.arange(start, start + rows * (start - 1), dtype=np.int32)
            order[:, 1::2] = cells.reshape(-1, rows).T
            self._order = pa.array(order.ravel())
        else:
            self._order = None

    def write(self, handle, columns):
        rows = len(columns[0])
        if len(columns) + 1 != len(self._parts) or any(len(c) != rows for c in columns):
            raise ValueError("token columns differ from the line template")
        if self._order is not None and rows == self._rows:
            tokens = [pc.coalesce(c, self._null) if c.null_count else c for c in columns]
            lines = pa.concat_arrays([self._literals, *tokens]).take(self._order)
        else:
            pieces = [self._parts[0]]
            for column, part in zip(columns, self._parts[1:], strict=True):
                pieces.extend((column, part))
            empty = pa.scalar("", type=self.text_type)
            lines = pc.binary_join_element_wise(*pieces, empty, null_handling="replace",
                                                null_replacement="null")
        handle.write(string_bytes(lines))


# Below 2**24 all float32 integers are exact. Outside this positional band
# the encoders can disagree on exponent notation. Compare in float64 because
# the nearest float32 to 1e-4 lies just below it.
EXACT_INT_LIMIT = 1 << 24
POSITIONAL_BAND = (1e-4, 1e6)


ANGLE = "angle"
VELOCITY = "velocity"
MOVEMENT_GRIDS = {"yaw": ANGLE, "pitch": ANGLE,
                  "vel_x": VELOCITY, "vel_y": VELOCITY, "vel_z": VELOCITY}


def _decoded_grid(codes, grid):
    if grid == ANGLE:
        return codes.astype(np.float32) * (360 / 65536)
    return codes.view(np.int16).astype(np.float32) / 10


@lru_cache(maxsize=6)
def _grid_texts(grid, short, text_type):
    # Cache only the known grid, never replay data. Every signed velocity
    # tenth in this band (including +0) has Arrow's positional spelling.
    values = pa.array(_decoded_grid(np.arange(65536, dtype=np.uint16), grid))
    return pc.cast(values, text_type) if short else _number_texts(values, repr, None, text_type)


def float32_tokens(column, encode, *, shorten=None, text_type=pa.string(), grid=None):
    """Return JSON texts and nullable indices, encoding each bit pattern once.

    The generic JSONL writer and bundle angles widen to Python floats. Bundle
    positions and velocities instead use the shortest decimal that round-trips
    through float32, with integral results written as integers. Both contracts
    agree with Arrow's shortest positional text in the band below, at their
    respective precisions. Route exceptional values through the caller's own
    encoder, including both zeros and all potentially exponential spellings.
    Movement columns can use a fixed table of 16-bit angles or signed tenths
    instead of computing a new dictionary for each block. Its indices must
    reconstruct all the original float32 bits before any token can be used.
    """
    use_grid = grid == VELOCITY or (grid == ANGLE and shorten is None)
    if use_grid and len(column) >= 512 and not column.null_count:
        # Reject even one differing bit (including -0 or a nonfinite value).
        values = column.to_numpy()
        with np.errstate(all="ignore"):
            scale = 65536 / 360 if grid == ANGLE else 10
            codes = np.rint(values * scale).astype(np.uint16)
        if np.array_equal(_decoded_grid(codes, grid).view(np.uint32), values.view(np.uint32)):
            return _grid_texts(grid, shorten is not None, text_type), pa.array(codes, type=pa.int32())
    encoded = column.view(pa.uint32()).dictionary_encode()
    distinct = encoded.dictionary.view(pa.float32())
    return _number_texts(distinct, encode, shorten, text_type), encoded.indices


def float64_tokens(column, encode, *, text_type=pa.string()):
    """As for widened floats, but without rounding through float32."""
    encoded = column.view(pa.uint64()).dictionary_encode()
    distinct = encoded.dictionary.view(pa.float64())
    return _number_texts(distinct, encode, None, text_type), encoded.indices


def _number_texts(distinct, encode, shorten, text_type):
    """Use Arrow's shortest decimal only where it matches the scalar spelling."""
    values = distinct.to_numpy()
    double = distinct.type == pa.float64()
    # A few distinct doubles cost less to format than to classify and scatter.
    if double and len(values) < 512:
        return pa.array(list(map(encode, values.tolist())), type=text_type)
    # Inspect signaling NaNs without triggering a conversion warning. They
    # go through the caller's non-finite policy along with quiet NaNs.
    with np.errstate(invalid="ignore"):
        magnitude = np.abs(values.astype(np.float64, copy=False))
        integral = np.isfinite(values) & (values == np.trunc(values))
    low, high = POSITIONAL_BAND
    direct = ~integral & (magnitude >= low) & (magnitude < high)
    if shorten is not None:
        # Arrow writes negative zero as "-0". Shortening gives "0".
        direct |= integral & (magnitude > 0) & (magnitude < EXACT_INT_LIMIT)
    if not direct.all():
        # An all-exception column needs neither the casts nor a mask scatter.
        fallback = ~direct
        all_fallback = (np.count_nonzero(direct) * 2 < len(values) if double
                        else fallback.all())
        remaining = (values if all_fallback else values[fallback]).tolist()
        if shorten is not None:
            remaining = map(shorten, remaining)
        replacements = pa.array(list(map(encode, remaining)), type=text_type)
        if all_fallback:
            return replacements
    else:
        fallback = None
    if shorten is None and not double:
        # Python preserves ".0" on widened integral values.
        distinct = pc.cast(distinct, pa.float64())
    texts = pc.cast(distinct, text_type)
    if fallback is not None:
        texts = pc.replace_with_mask(texts, pa.array(fallback), replacements)
    return texts
