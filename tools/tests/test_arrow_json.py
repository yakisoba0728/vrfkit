"""The streaming writers share UTF-8 assembly and float spellings."""

from __future__ import annotations

import io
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


class LineTemplateTests(unittest.TestCase):
    def test_only_the_arrays_own_bytes_are_written(self):
        for kind in (pa.string(), pa.large_string()):
            sliced = pa.array(["a", "bb", "ccc", "dddd"], type=kind).slice(1, 2)
            self.assertEqual(bytes(arrow_json.string_bytes(sliced)), b"bbccc")

    def test_partial_blocks_and_large_literal_fallback_keep_identical_null_handling(self):
        for kind in (pa.string(), pa.large_string()):
            for n in (2, 512):
                prefix = '{"' + "\u20ac" * n + '":'
                template = arrow_json.LineTemplate([prefix, "}\\n"], 2048, kind)
                self.assertEqual(template._order is None, n == 512)
                for count in (3, 2048):
                    values = (["1", None, "-0.0"] * 683)[:count]
                    out = io.BytesIO()
                    template.write(out, [pa.array(values, type=kind)])
                    expected = "".join(prefix + (v or "null") + "}\\n" for v in values)
                    self.assertEqual(out.getvalue(), expected.encode("utf-8"))

    def test_interleaving_does_not_mix_slices_or_accept_shifted_columns(self):
        for kind in (pa.string(), pa.large_string()):
            template = arrow_json.LineTemplate(["[", ",", "]\\n"], 3, kind)
            a = pa.array(["x", None, '""', "1", "y"], type=kind).slice(1, 3)
            b = pa.array(["8", None, None, "9"], type=kind).slice(0, 3)
            out = io.BytesIO()
            template.write(out, [a, b])
            self.assertEqual(out.getvalue(), b'[null,8]\\n["",null]\\n[1,null]\\n')
            for columns in ([a], [a, b.slice(1)], [a, b, b]):
                with self.assertRaises(ValueError):
                    template.write(out, columns)


class Float64TokenTests(unittest.TestCase):
    def test_mixed_bit_patterns_keep_scalar_spelling_in_both_text_widths(self):
        values = np.random.default_rng(19).uniform(-999999, 999999, 1024)
        edges = [None, 0., -0., 1., 1e-4, math.nextafter(1e-4, 0.), 5e-324,
                 math.nextafter(1e6, 0.), 1e6, 1e300, math.inf, -math.inf]
        snan = pa.array([0x7ff0000000000001], pa.uint64()).view(pa.float64())
        source = pa.concat_arrays([pa.array(values), snan, pa.array(edges)])
        for column in (source.slice(1), source.slice(1024), pa.nulls(3, pa.float64()),
                       pa.array(values * 1e20), pa.array([], pa.float64())):
            for encode in (repr, json.dumps):
                expected = [None if x is None else encode(x) for x in column.to_pylist()]
                for kind in (pa.string(), pa.large_string()):
                    with self.subTest(kind=kind, size=len(column)), np.errstate(invalid="raise"):
                        texts, indices = arrow_json.float64_tokens(column, encode, text_type=kind)
                        self.assertEqual(texts.type, kind)
                        self.assertEqual(texts.take(indices).to_pylist(), expected)


class Float32TokenTests(unittest.TestCase):
    def check(self, column, shorten=None):
        expected = [None if x is None else json.dumps(shorten(x) if shorten else x)
                    for x in column.to_pylist()]
        for text_type in (pa.string(), pa.large_string()):
            texts, indices = arrow_json.float32_tokens(
                column, json.dumps, shorten=shorten, text_type=text_type)
            self.assertEqual(texts.type, text_type)
            self.assertEqual(texts.take(indices).to_pylist(), expected)

    def test_every_short_angle_and_signed_velocity_tenth_matches_scalar_text(self):
        angles = pa.array([i * 360 / 65536 for i in range(65536)], pa.float32())
        tenths = range(-32768, 32768)
        speeds = pa.array([i / 10 for i in tenths], pa.float32())
        for grid, column, shorten in ((arrow_json.ANGLE, angles, None),
                                     (arrow_json.VELOCITY, speeds, None),
                                     (arrow_json.VELOCITY, speeds, _shorten)):
            expected = ([str(i // 10) if i % 10 == 0 else str(i / 10) for i in tenths]
                        if shorten else list(map(repr, column.to_pylist())))
            for kind in (pa.string(), pa.large_string()):
                with self.subTest(grid=grid, short=bool(shorten), kind=kind):
                    texts, indices = arrow_json.float32_tokens(
                        column, repr, grid=grid, shorten=shorten, text_type=kind)
                    self.assertEqual(indices.type, pa.int32())
                    self.assertEqual(texts.type, kind)
                    self.assertEqual(texts.take(indices).to_pylist(), expected)

    def test_one_off_grid_value_forces_the_exact_fallback(self):
        snan = pa.array([0x7f800001], pa.uint32()).view(pa.float32())
        for grid in (arrow_json.ANGLE, arrow_json.VELOCITY):
            for value in (0., -0., None, 0.123, 360.123, 3276.8, -3276.9, 2.**127, math.inf, math.nan):
                with self.subTest(grid=grid, value=value), np.errstate(all="raise"):
                    last = snan if value is math.nan else pa.array([value], pa.float32())
                    zeros = pa.array(np.zeros(514, np.float32))
                    column = pa.concat_arrays([zeros, last]).slice(1)
                    texts, indices = arrow_json.float32_tokens(column, repr, grid=grid)
                    # Only the first case (positive zero) fits the specified grid.
                    self.assertEqual(len(texts) == 65536, value == 0 and math.copysign(1, value) > 0)
                    self.assertEqual(texts.take(indices).to_pylist(),
                                     [None if x is None else repr(x) for x in column.to_pylist()])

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
