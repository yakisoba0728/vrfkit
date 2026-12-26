"""Boundary, source and pairing checks for the private movement pipe."""
from __future__ import annotations

import io
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
import weakref

import pyarrow as pa

import support  # noqa: F401  (puts tools/ on sys.path)
from atomic_io import sha256_file
import movement_wire as mw
import movement_pipe_fixtures as f
from wire_bits import WireError


def replace(values, index, value):
    return values[:index] + (value,) + values[index + 1:]


class MovementPipeTests(unittest.TestCase):
    def setUp(self):
        d = tempfile.TemporaryDirectory()
        self.addCleanup(d.cleanup)
        self.root = Path(d.name)
        f.table(self.root)

    def consume(self, data, n=1, doc=None):
        batches = []
        total = mw.consume(io.BytesIO(data), self.root, doc or f.manifest(n),
                           lambda i, r: batches.append((i, r)))
        return total, batches

    def test_exact_layout_and_context_without_padding(self):
        size, groups = self.consume(f.HEADER + f.row() + f.footer())
        self.assertEqual((size, len(groups), groups[0][0]), (1, 1, 0))
        r = groups[0][1][0]
        self.assertEqual(r.dtype.itemsize, 116)
        self.assertEqual(tuple(r[k] for k in f.NAMES), f.MOVE)
        raw = "rotation_yaw_multiplier unused_byte optional_byte flags input_x_word input_y_word input_z_word"
        src = ("initial_packet_id channel_index actor_net_guid object_net_guid bunch_index block_index "
               "rpc_index rpc_handle array_ordinal update_ordinal update_index component_ordinal move_index")
        self.assertEqual(tuple(r[k] for k in raw.split()), f.WIRE)
        self.assertEqual(tuple(r[k] for k in src.split()), f.SOURCE)

    def test_zero_and_multiple_batches(self):
        f.table(self.root, [])
        self.assertEqual(self.consume(f.HEADER + f.footer(0), 0), (0, []))
        n = 65_537
        f.table(self.root, [f.MOVE] * n)
        total, batches = self.consume(f.HEADER + f.row() * n + f.footer(n), n)
        self.assertEqual((total, [(i, len(rows)) for i, rows in batches]), (n, [(0, 65_536), (65_536, 1)]))

    def test_releases_unretained_rows_before_next_read(self):
        seen = []

        class Stream(io.BytesIO):
            def read(stream, size):
                if seen:
                    self.assertIsNone(seen[-1]())
                return super().read(size)

        with Stream(f.HEADER + f.row() + f.footer()) as stream:
            mw.consume(stream, self.root, f.manifest(), lambda i, rows: seen.append(weakref.ref(rows)))
        self.assertEqual(len(seen), 1)

    def test_only_an_exact_successful_read_is_publishable(self):
        data = f.HEADER + f.row() + f.footer()
        for cut in (0, 5, 8, 9, 14, len(f.HEADER), len(f.HEADER) + 115, len(data) - 101, len(data) - 1):
            self.assertRaises(WireError, self.consume, data[:cut])
        for key in (b"VRFMOV02", b"13.05", b"VRFEND02"):
            self.assertRaises(WireError, self.consume, data.replace(key, b"x" * len(key)))
        for bad in (data + b"\0", f.HEADER + f.row() * 2 + f.footer(), f.HEADER + f.row() + f.footer(2)):
            self.assertRaises(WireError, self.consume, bad)
        doc = f.manifest()
        doc["quality"]["movement_rows"] = 2
        self.assertRaises(WireError, self.consume, f.HEADER + f.row() + f.footer(2), 1, doc)
        for name in ("content_blocks_lost", *f.COUNTS):
            doc = f.manifest()
            scope = doc["quality"]["sink"] if name in f.COUNTS else doc["quality"]
            scope[name] += 1
            self.assertRaises(WireError, self.consume, data, 1, doc)

    def test_manifest_counts_cannot_equal_pipe_words_by_numeric_coercion(self):
        data = f.HEADER + f.row() + f.footer()
        for name in ("movement_rows", "content_blocks_lost", *f.COUNTS):
            doc = f.manifest()
            scope = doc["quality"]["sink"] if name in f.COUNTS else doc["quality"]
            count = scope[name]
            for value in ([float(count), bool(count)] if count in (0, 1) else [float(count)]):
                scope[name] = value
                with self.subTest(name=name, value=value), self.assertRaisesRegex(WireError, "pipe_totals"):
                    self.consume(data, doc=doc)

    def test_malformed_manifest_shape_is_a_wire_error(self):
        data = f.HEADER + f.row() + f.footer()
        for doc in ({"replay_build": False}, f.manifest() | {"quality": None},
                    f.manifest() | {"quality": {"sink": {}}}):
            with self.subTest(doc=doc), self.assertRaises(WireError):
                self.consume(data, doc=doc)

    def test_every_column_including_signed_zero_is_checked(self):
        for i, x in enumerate(f.MOVE):
            changed = replace(f.MOVE, i, x + 1)
            with self.assertRaisesRegex(WireError, "movement_mismatch_" + f.NAMES[i]):
                self.consume(f.HEADER + f.row(changed) + f.footer())
        changed = replace(f.MOVE, 10, 0.)
        self.assertRaises(WireError, self.consume, f.HEADER + f.row(changed) + f.footer())
        other = replace(f.MOVE, 3, 42)
        f.table(self.root, [f.MOVE, other])
        self.assertRaises(WireError, self.consume, f.HEADER + f.row(other) + f.row() + f.footer(2), 2)
        for col in (pa.array([None], pa.float32()), pa.array([45.], pa.float64())):
            f.table(self.root, swap={"yaw": col})
            self.assertRaisesRegex(WireError, "movement_column_type", self.consume, f.HEADER + f.row() + f.footer())
        bad = replace(f.MOVE, 8, float("inf"))
        f.table(self.root, [bad])
        self.assertRaises(WireError, self.consume, f.HEADER + f.row(bad) + f.footer())

    def test_invalid_presence_bits_and_packet_bounds(self):
        for body in (f.row(wire=replace(f.WIRE, 3, 29)), f.row(wire=replace(f.WIRE, 3, 9)),
                     f.row(wire=replace(f.WIRE, 3, 5), source=replace(f.SOURCE, 3, 90)),
                     f.row(source=replace(f.SOURCE, 0, 11))):
            self.assertRaises(WireError, self.consume, f.HEADER + body + f.footer())
        for kind, flags in ((0, 15), (2, 13)):
            m = replace(f.MOVE, 13, kind)
            f.table(self.root, [m])
            self.assertRaises(WireError, self.consume,
                              f.HEADER + f.row(m, replace(f.WIRE, 3, flags)) + f.footer())
        valid = replace(f.MOVE, 13, 0)
        f.table(self.root, [valid])
        self.consume(f.HEADER + f.row(valid) + f.footer())

    def test_no_result_from_a_failed_or_swapped_reader(self):
        reader, replay = self.root / "reader", self.root / "in.vrf"
        reader.write_bytes(b"program")
        replay.write_bytes(b"synthetic")
        args = reader, replay
        visit = lambda *unused: None
        with patch.object(mw.subprocess, "Popen", return_value=f.Reader()) as launch:
            count, hashes = mw.read(replay, reader, self.root, f.manifest(), visit)
            self.assertEqual(launch.call_args.args[0], [p.resolve() for p in args])
            self.assertEqual((count, hashes), (1, {"reader": sha256_file(reader), "replay": sha256_file(replay)}))
        for p in args:
            with patch.object(mw.subprocess, "Popen", return_value=f.Reader()):
                self.assertRaisesRegex(WireError, "source_changed", mw.read, replay, reader, self.root,
                                       f.manifest(), lambda *_: p.write_bytes(b"changed"))
        with patch.object(mw.subprocess, "Popen", return_value=f.Reader(status=1)):
            self.assertRaisesRegex(WireError, "reader_exit", mw.read, replay, reader, self.root, f.manifest(), visit)
        truncated = f.Reader(b"short")
        with patch.object(mw.subprocess, "Popen", return_value=truncated):
            self.assertRaises(WireError, mw.read, replay, reader, self.root, f.manifest(), visit)
        self.assertTrue(truncated.terminated)


if __name__ == "__main__":
    unittest.main()
