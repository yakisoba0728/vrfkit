"""The streaming writers share UTF-8 assembly and float spellings."""

from __future__ import annotations

import io
import json
import math
import os
import subprocess
import sys
import unittest
from unittest import mock

import numpy as np
import pyarrow as pa

from support import TOOLS  # also puts tools/ on sys.path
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
                with mock.patch.object(pa, "repeat", wraps=pa.repeat) as repeat:
                    template = arrow_json.LineTemplate([prefix, "}\n"], 2048, kind)
                self.assertEqual(repeat.called, n == 2)
                out = io.BytesIO()
                template.write(out, [pa.array(["1", None, "-0.0"], type=kind)])
                expected = "".join(prefix + v + "}\n" for v in ("1", "null", "-0.0"))
                self.assertEqual(out.getvalue(), expected.encode("utf-8"))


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


class CommandMemoryPoolTests(unittest.TestCase):
    """A streaming command picks its Arrow pool before pyarrow loads."""

    PROBE = ("import contextlib, runpy, sys\n"
             "run_name, *sys.argv = sys.argv[1:]\n"
             "with contextlib.suppress(SystemExit), contextlib.redirect_stdout(None):\n"
             "    runpy.run_path(sys.argv[0], run_name=run_name)\n"
             "import pyarrow\n"
             "print(pyarrow.default_memory_pool().backend_name)\n")

    def backend(self, script, run_name="__main__", **environ):
        env = {k: v for k, v in os.environ.items() if k != "ARROW_DEFAULT_MEMORY_POOL"}
        return subprocess.run([sys.executable, "-c", self.PROBE, run_name, str(TOOLS / script), "--help"],
                              env=env | environ, capture_output=True, encoding="utf-8", errors="strict", check=True).stdout.strip()

    def test_only_a_linux_command_changes_the_default(self):
        default = self.backend("arrow_json.py")
        for script in ("export_jsonl.py",):
            with self.subTest(script):
                self.assertEqual(self.backend(script, "imported"), default)
                self.assertEqual(self.backend(script), "system" if sys.platform == "linux" else default)

    def test_the_callers_choice_wins(self):
        for pool in pa.supported_memory_backends():
            with self.subTest(pool):
                self.assertEqual(self.backend("export_jsonl.py", ARROW_DEFAULT_MEMORY_POOL=pool), pool)
