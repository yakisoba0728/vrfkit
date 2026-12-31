"""Rendering of sliced Arrow buffers, dictionary fragments and movement grids."""
from __future__ import annotations

import io
import json
import math
import unittest

import numpy as np
import pyarrow as pa

from vrfkit_tools.convert.valplay_movement import scalar_tokens
from vrfkit_tools.parquet import arrow_json
from vrfkit_tools.parquet.bundle_shots import f32_shortest
from vrfkit_tools.wire import InputError


class ArrowTokens(unittest.TestCase):
    def test_visible_utf8_and_nulls(self):
        for kind in (pa.string(), pa.large_string()):
            values = pa.array(["ignored", None, '"a"', "42", "trailing"], type=kind).slice(1, 3)
            self.assertEqual(bytes(arrow_json.string_bytes(values)), b'"a"42')
            for length in (3, 128, 1 << 20):
                stream = io.BytesIO()
                t = arrow_json.LineTemplate(["{", ":", "}\n"], length, kind)
                t.write(stream, [pa.array(['"a"', '"b"', '"c"'], type=kind), values])
                self.assertEqual(stream.getvalue(), b'{"a":null}\n{"b":"a"}\n{"c":42}\n')
                with self.assertRaises(InputError):
                    t.write(stream, [values.slice(1), values])

    def test_float_edges(self):
        for kind, encoder in ((pa.float32(), arrow_json.float32_tokens), (pa.float64(), arrow_json.float64_tokens)):
            values = np.random.default_rng(19).uniform(-10000, 10000, 1024).tolist()
            values.extend([None, -0., 0., 1e-4, 1e6, 1e22, 0.1, math.inf, -math.inf, math.nan])
            column = pa.array(values, kind).slice(2)
            with np.errstate(all="raise"):
                for dtype in (pa.large_string(), pa.string()):
                    text, index = encoder(column, json.dumps, text_type=dtype)
                    self.assertEqual(text.type, dtype)
                    self.assertEqual(text.take(index).to_pylist(),
                                     [json.dumps(x) if x is not None else None for x in column.to_pylist()])

    def test_grid_exactness_and_negative_zero(self):
        all_codes = np.arange(65536, dtype=np.uint16)
        angles = all_codes.astype(np.float32) * (360 / 65536)
        tenths = all_codes.view(np.int16).astype(np.float32) / 10
        for grid, arr, short in ((arrow_json.ANGLE, angles, False), (arrow_json.VELOCITY, tenths, True),
                                 (arrow_json.VELOCITY, tenths, False)):
            text, index = scalar_tokens(arr, shorten=short, grid=grid)
            render = (lambda x: str(f32_shortest(x))) if short else repr
            self.assertEqual(text.take(index).to_pylist(), list(map(render, arr.tolist())))
            self.assertEqual(index.type, pa.int32())
        off = np.zeros(513, dtype=np.float32)
        off[-1] = -0.0
        words, indices = scalar_tokens(off, grid=arrow_json.VELOCITY)
        self.assertEqual(len(words), 2)
        self.assertEqual(words.take(indices)[-1].as_py(), "-0.0")

    def test_narrowing_limits(self):
        with self.assertRaises(InputError):
            scalar_tokens(np.array([1e100]), shorten=True)
        with self.assertRaises(InputError):
            scalar_tokens(np.arange(3))
        words, index = scalar_tokens(np.asarray([2382.2, 0., -0., 1.5], dtype=np.float64), shorten=True)
        self.assertEqual(words.take(index).to_pylist(), ["2382.2", "0", "0", "1.5"])
