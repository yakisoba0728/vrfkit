"""Timed button variants and equivalence of sparse and complete movement scans."""
import math
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from tests.support.evidence import BUILD, Window, ref, write
from tests.support.firing import button, samples
from vrfkit_tools.parquet.firing_motion import Motion
from vrfkit_tools.parquet.input_event import decode
from vrfkit_tools.wire import InputError, WireError


def event(body, build=BUILD, trailer=0):
    data, size = body
    raw = bytes([size * 2]) + data + bytes([trailer])
    return decode(raw, len(raw) * 8, build)


def selection(word):
    return Window().put(1, 4).put(1, 1).put(word, 10).done()


def item(tag, guid):
    return Window().put(tag, 4).raw(*ref(guid)).done()


class InputTests(unittest.TestCase):
    def test_each_input_kind(self):
        self.assertEqual(event(button(0))["button_hint"], "primary")
        self.assertEqual(event(button(1, False, -1.))["movement_time_seconds"], -1)
        self.assertEqual(event(selection(256 + 13))["item_index"], 1)
        self.assertEqual(event(selection(256 + 13), "++Ares-Core+release-12.09")["item_index"], 2)
        self.assertEqual(event(Window().put(3, 4).put(1, 2).done())["kind"], "jump")
        self.assertEqual(event(Window().put(10, 4).put(510, 9).done())["code"], 254)
        self.assertTrue(event(item(4, 0), trailer=1)["trailer"])
        self.assertEqual(event(item(8, 160))["item_net_guid"], 160)
        self.assertEqual(event(item(4, 33000))["item_net_guid"], 33000)

    def test_timed_button_bits_and_reserved_input_padding(self):
        for code in range(15):
            for pressed in (True, False):
                for seconds in (-1., -0., 0.5, 1024.25):
                    row = event(button(code, pressed, seconds))
                    self.assertEqual((row["code"], row["pressed"], row["movement_time_seconds"]),
                                     (code, pressed, seconds))
                    self.assertEqual(math.copysign(1, row["movement_time_seconds"]), math.copysign(1, seconds))
        for seconds in (math.inf, -math.inf, math.nan):
            with self.assertRaisesRegex(WireError, "movement_time"):
                event(button(seconds=seconds))
        for data, size in (button(), selection(14), item(4, 0), item(8, 140), item(4, 33000)):
            with self.assertRaisesRegex(WireError, "input_padding"):
                event((data[:-1] + bytes([data[-1] | 128]), size))

    def test_variant_dependent_refusals(self):
        for reason, body in (("movement_time", button(seconds=-2.)), ("button_code", button(15)),
                             ("slot_range", selection(300)), ("reference_range", item(8, 161)),
                             ("reference_continuation", Window().put(8, 4).put(0, 16).done()),
                             ("unsupported_variant", Window().put(15, 4).done())):
            with self.assertRaisesRegex(WireError, reason):
                event(body)
        with self.assertRaisesRegex(WireError, "unvalidated_variant"):
            event(item(8, 160), "++Ares-Core+release-13.00")
        with self.assertRaisesRegex(WireError, "input_trailer"):
            event(button(), trailer=1)


class SparseMotionTests(unittest.TestCase):
    def setUp(self):
        d = TemporaryDirectory()
        self.addCleanup(d.cleanup)
        self.root = Path(d.name).resolve()
        self.track = [dict(row, time_ms=ms, packet_id=ms, timestamp=ms // 5)
                      for ms in range(0, 2000, 5) for row in samples()[:2]]
        self.queries = [(8, 501), (8, 898), (14, 900), (14, 1023), (8, 1408)]

    def compare(self):
        complete = Motion.read(self.root)
        partial = Motion.read(self.root, queries=self.queries)
        for actor, ms in self.queries:
            row = dict(time_ms=ms, packet_id=ms)
            self.assertEqual(complete.bracket(actor, row), partial.bracket(actor, row))
            self.assertEqual(complete.control(actor, ms), partial.control(actor, ms))
        return partial

    def test_sparse_scan_preserves_source_ordinals_and_ties(self):
        write(self.root, "movement", self.track, chunk=31)
        sparse = self.compare()
        self.assertLess(len(sparse.keys), len(self.track) // 4)
        self.assertEqual(sparse.bracket(8, dict(time_ms=501, packet_id=501))[0]["physical_row_ordinal"], 200)
        tie = self.track[:201] + self.track[200:]
        write(self.root, "movement", tie, chunk=201)
        self.assertIsNone(self.compare().bracket(8, dict(time_ms=501, packet_id=501)))

    def test_unordered_track_falls_back_to_complete_packet_index(self):
        self.track[440:444] = self.track[440:444][::-1]
        write(self.root, "movement", self.track)
        self.assertIsNone(self.compare().ordinals)

    def test_unselected_null_coordinates_are_still_invalid(self):
        self.track[-1]["timestamp"] = None
        write(self.root, "movement", self.track)
        with self.assertRaises(InputError):
            Motion.read(self.root, queries=self.queries)
