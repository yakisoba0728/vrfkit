"""JSONL round trips on actual Parquet files and generation/alias checks."""
from __future__ import annotations

import json
import math
import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import numpy as np
import pyarrow as pa
import pyarrow.parquet as pq

from vrfkit_tools.convert import export_jsonl, jsonl
from vrfkit_tools.parquet._io import REPLAY_MAGIC
from vrfkit_tools.wire import InputError


class JsonLines(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.base = Path(temp.name).resolve()
        self.root = self.base / "input"
        self.root.mkdir()
        self.source = self.root / "fields.parquet"
        self.out = self.base / "out.jsonl"
        self.out.write_bytes(b"previous")
        self.info = self.root / "manifest.json"
        self.table = pa.table({
            "type": pa.array([0, 2**64 - 1, None], pa.uint64()),
            "values": pa.array(["", None, "\u2603\n\"\\"]).dictionary_encode(),
            "raw": pa.array([None, b"", bytes(range(256))], pa.binary()),
            "fixed": pa.array([b"xy", None, b"\0\xfe"], pa.binary(2)),
            "f32": pa.array([-0., 0.125, None], pa.float32()),
            "f64": pa.array([math.nextafter(0.0, 1.0), -0., 1.25e123]),
            "bool": [None, False, True], "null": pa.nulls(3)})
        pq.write_table(self.table, self.source)

    def publish(self, **kw):
        return export_jsonl(self.root, out=self.out, **kw)

    def test_reversible_and_ordered(self):
        self.assertEqual(self.publish(batch_size=1), dict(rows=3, columns=8, table="fields.parquet"))
        data = self.out.read_bytes()
        self.assertIn("\u2603".encode(), data)
        self.assertTrue(data.endswith(b"\n"))
        header, *rows = [json.loads(line) for line in data.splitlines()]
        self.assertEqual(list(header), ["type", "format", "version", "table", "rows", "columns"])
        self.assertEqual(header["format"], "vrfkit.parquet-jsonl")
        self.assertEqual([c["encoding"] for c in header["columns"]],
                         ["json_integer", "json_string", "hex", "hex", "json_number_finite",
                          "json_number_finite", "json_boolean", "json_null"])
        for row in rows:
            self.assertEqual(row["type"], "row")
            for name in ("raw", "fixed"):
                if (value := row["values"][name]) is not None:
                    row["values"][name] = bytes.fromhex(value)
        self.assertEqual([r["values"] for r in rows], self.table.to_pylist())
        self.assertFalse(math.copysign(1., rows[0]["values"]["f32"]) > 0.)
        self.publish(batch_size=3)
        self.assertEqual(self.out.read_bytes(), data)
        self.publish(columns=["bool", "fixed", "values"], table="fields.parquet")
        self.assertEqual(list(json.loads(self.out.read_bytes().splitlines()[1])["values"]), ["bool", "fixed", "values"])

    def test_empty(self):
        pq.write_table(self.table.slice(0, 0), self.source)
        self.assertEqual(self.publish()["rows"], 0)
        self.assertEqual(len(self.out.read_bytes().splitlines()), 1)
        self.assertEqual(len(json.loads(self.out.read_bytes())["columns"]), 8)

    def test_offset_and_validity_across_blocks(self):
        rng = np.random.default_rng(507)
        n = 8241
        raw = [None if i % 3 == 0 else bytes([i % 256]) * (i % 23) for i in range(n)]
        table = pa.table({"data": pa.array(raw, pa.large_binary()), "pitch": rng.random(n, dtype=np.float32),
                          "vel_x": rng.integers(-32768, 32768, n).astype(np.float32) / 10})
        pq.write_table(table, self.root / "movement.parquet", row_group_size=503)
        self.publish(table="movement", batch_size=2051)
        lines = self.out.read_bytes().splitlines()
        self.assertEqual(len(lines), n + 1)
        for i, row in enumerate(table.to_pylist()):
            if row["data"] is not None:
                row["data"] = row["data"].hex()
            self.assertEqual(lines[i + 1], json.dumps(dict(type="row", values=row), separators=(",", ":")).encode())

    def test_text_tokens_preserve_null_and_duplicate_dictionary_words(self):
        words = ['"\\\n\u0000\u2603', None, "", "unused", "", '"\\\n\u0000\u2603']
        indices = pa.array([3, 2, 0, None, 4, 5, 1]).slice(1)
        for kind in (pa.string(), pa.large_string()):
            selected = pa.DictionaryArray.from_arrays(indices, pa.array(words, type=kind))
            expected = [None if v is None else json.dumps(v, ensure_ascii=False) for v in selected.to_pylist()]
            for values in (selected, selected.dictionary_decode()):
                tokens = jsonl.column_fragments(values, "json_string", kind)
                self.assertEqual(tokens.type, kind)
                self.assertEqual(tokens.to_pylist(), expected)

    def test_row_first_error_over_projection_order(self):
        table = pa.table({"later": [1., 1., 2., math.inf], "earlier": [1., None, math.nan, -math.inf]})
        pq.write_table(table, self.source)
        with self.assertRaisesRegex(InputError, "row 2, column earlier"):
            self.publish(batch_size=2)
        self.assertEqual(self.out.read_bytes(), b"previous")
        values = pa.DictionaryArray.from_arrays(pa.array([1, 1, None]), pa.array([math.nan, 2.0]))
        batch = pa.record_batch([values], names=["n"])
        jsonl.check_finite(batch, ["n"], ["json_number_finite"], 0)
        self.assertEqual(jsonl.column_fragments(values, "json_number_finite").to_pylist(), ["2.0", "2.0", None])

    def test_reject_invalid_request(self):
        for parameters in (dict(columns=[]), dict(columns=["type", "type"]), dict(columns=["missing"]),
                           dict(columns="type"), dict(batch_size=True), dict(batch_size=0), dict(batch_size=1 << 64),
                           dict(table="a:b"), dict(table="../fields"), dict(table="a\\b"), dict(table=".")):
            with self.subTest(parameters=parameters), self.assertRaises(InputError):
                self.publish(**parameters)
        pq.write_table(pa.table({"nested": [[1, 3]]}), self.source)
        with self.assertRaises(InputError):
            self.publish()
        self.assertEqual(self.out.read_bytes(), b"previous")

    def test_replay_and_export_paths(self):
        for target in (self.info, self.root / "movement.parquet", self.root / "checkpoint_blocks.parquet" / "child",
                       self.out.with_suffix(".VRF"), self.out.with_suffix(".Replay"), self.source):
            with self.subTest(name=target.name), self.assertRaises(InputError):
                export_jsonl(self.root, out=target)
        self.assertFalse((self.root / "checkpoint_blocks.parquet").exists())
        self.out.write_bytes(REPLAY_MAGIC + b"\0\1")
        with self.assertRaises(InputError):
            self.publish()
        self.assertEqual(self.out.read_bytes(), REPLAY_MAGIC + b"\0\1")

    def test_manifest_and_hardlink(self):
        for doc in ('{"source_file":"../out.jsonl"}', '{"source_file":""}', '{"source_file":2}',
                    '{"source_file":"a","source_file":"b"}', '{"test":1e9000}'):
            self.info.write_text(doc, encoding="utf-8")
            with self.assertRaises(InputError):
                self.publish()
        self.assertEqual(self.out.read_bytes(), b"previous")
        self.info.unlink()
        self.out.unlink()
        original = self.source.read_bytes()
        os.link(self.source, self.out)
        self.publish()
        self.assertEqual(self.source.read_bytes(), original)
        self.assertFalse(self.out.samefile(self.source))

    def test_symlink_and_stale_input(self):
        target = self.base / "alias"
        try:
            target.symlink_to(self.source)
        except OSError:
            pass
        else:
            with self.assertRaises(InputError):
                export_jsonl(self.root, out=target)
        stream = jsonl._stream

        def changed(*args):
            report = stream(*args)
            self.info.write_bytes(b"{}")
            return report

        with patch.object(jsonl, "_stream", changed), self.assertRaises(InputError):
            self.publish()
        self.assertEqual(self.out.read_bytes(), b"previous")

    def test_failed_replace_cleans_up(self):
        with patch("os.replace", side_effect=PermissionError), self.assertRaises(PermissionError):
            self.publish()
        self.assertEqual(self.out.read_bytes(), b"previous")
        self.assertFalse(list(self.base.glob(".vrfkit-*")))
