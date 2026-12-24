"""float32_tokens keeps its per-value contract across slices and fallback paths."""

from __future__ import annotations

import json
import math
import unittest

import numpy as np
import pyarrow as pa

import support  # import tools from a stand-alone discovery run
import arrow_json


def _shorten(value):
    if not math.isfinite(value):
        return value
    number = float(str(np.float32(value)))
    return int(number) if number.is_integer() else number


class Float32TokenTests(unittest.TestCase):
    def check(self, column, shorten=None):
        expected = [None if x is None else json.dumps(shorten(x) if shorten else x)
                    for x in column.to_pylist()]
        for text_type in (pa.string(), pa.large_string()):
            texts, indices = arrow_json.float32_tokens(
                column, json.dumps, shorten=shorten, text_type=text_type)
            self.assertEqual(texts.type, text_type)
            self.assertEqual(texts.take(indices).to_pylist(), expected)

    def test_widened_tokens_match_the_per_value_oracle_through_slices(self):
        bits = np.array([
            0x00000000, 0x80000000, 0x00000001, 0x007fffff, 0x00800000,
            0x7f7fffff, 0xff7fffff, 0x7f800000, 0xff800000, 0x7f800001,
            0xff800001, 0x7fc00000, 0x38d1b717, 0x38d1b718, 0x49742400,
            0x497423ff, 0x4b800000, 0x4b7fffff, 0x4b800001, 0x3f800000,
            0xbf800000, 0x3dcccccd, 0x4616b333,
        ], dtype=np.uint32)
        column = pa.array(bits).view(pa.float32()).take(
            pa.array([0, None, 1, 2, None, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12,
                      13, 14, 15, 16, 17, 18, 19, 20, 21, 22, None], type=pa.int32()))
        for shorten in (None, _shorten):
            self.check(column, shorten)
            self.check(column.slice(2, len(column) - 4), shorten)

    def test_shortened_tokens_match_the_per_value_oracle_for_fallback_skew(self):
        rng = np.random.default_rng(0)
        ints = rng.integers(-100_000, 100_000, 256).astype(np.float32)
        giants = rng.integers(2**24, 2**30, 256).astype(np.float32)
        skew = np.concatenate([np.array([0.1, 2382.2], np.float32), ints])
        columns = [pa.array([], type=pa.float32()), pa.nulls(3, type=pa.float32()),
                   pa.array(np.zeros(4, np.float32)), pa.array(ints, type=pa.float32()),
                   pa.array(giants, type=pa.float32()), pa.array(skew, type=pa.float32())]
        for column in columns:
            for shorten in (None, _shorten):
                for candidate in (column, column.slice(1, max(0, len(column) - 2))):
                    with self.subTest(shorten=shorten is not None, size=len(candidate)):
                        self.check(candidate, shorten)
