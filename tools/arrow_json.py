"""Arrow number tokens and line assembly shared by the two streaming writers."""

from __future__ import annotations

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
        self._empty = pa.scalar("", type=text_type)
        parts = [pa.scalar(part, type=text_type) for part in fragments]
        # Array inputs avoid broadcasting a dozen scalars on every row.
        # Fall back to scalars for unusually wide schemas or long names.
        width = 8 if text_type == pa.large_string() else 4
        size = sum((len(part.as_buffer()) + width) * rows + width for part in parts)
        self._rows = rows if size <= 1 << 20 else 0
        self._parts = [pa.repeat(part, rows) for part in parts] if self._rows else parts

    def write(self, handle, columns):
        rows = len(columns[0])
        parts = self._parts
        if self._rows and rows != self._rows:
            parts = [part.slice(0, rows) for part in parts]
        pieces = [parts[0]]
        for column, part in zip(columns, parts[1:], strict=True):
            pieces.extend((column, part))
        lines = pc.binary_join_element_wise(*pieces, self._empty, null_handling="replace",
                                            null_replacement="null")
        handle.write(string_bytes(lines))


# Below 2**24 all float32 integers are exact. Outside this positional band
# the encoders can disagree on exponent notation. Compare in float64 because
# the nearest float32 to 1e-4 lies just below it.
EXACT_INT_LIMIT = 1 << 24
POSITIONAL_BAND = (1e-4, 1e6)


def float32_tokens(column, encode, *, shorten=None, text_type=pa.string()):
    """Return JSON texts and nullable indices, encoding each bit pattern once.

    The generic JSONL writer and bundle angles widen to Python floats. Bundle
    positions and velocities instead use the shortest decimal that round-trips
    through float32, with integral results written as integers. Both contracts
    agree with Arrow's shortest positional text in the band below, at their
    respective precisions. Route exceptional values through the caller's own
    encoder, including both zeros and all potentially exponential spellings.
    """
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
