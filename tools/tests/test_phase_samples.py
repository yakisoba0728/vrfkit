"""Game time and transform time have different wire widths."""
from __future__ import annotations

import math
import struct
import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
from movement_evidence import Actors
from phase_samples import Samples
from test_phase_clocks import GAME, phase_fixture
from wire_bits import WireError
from wire_fixtures import field_row

ELAPSED = "GamePhaseElapsedTime"
WORLD = "ReplicatedWorldTimeSecondsDouble"
DECL = {21: (WORLD, 3201434597), 60: (ELAPSED, 2292253072)}


def reader(**options):
    roster, _, events = phase_fixture()
    roster.declared[GAME].update(DECL)
    for name, value in options.items():
        setattr(roster, name, value)
    return Samples(roster)


def row(ms=200, seconds=2.5, h=60, **overrides):
    name, crc = DECL[h]
    raw = struct.pack("<d" if h == 21 else "<f", seconds)
    return {**field_row(time_ms=ms, packet_id=20, channel_index=2, actor_net_guid=12, object_net_guid=None,
                        group_path=GAME, field_name=name, handle=h, compatible_checksum=crc,
                        bit_count=len(raw)*8, raw_bits=raw, value_f64=seconds), **overrides}


class SampleTests(unittest.TestCase):
    def test_exact_ties_and_adjacent_tick_controls(self):
        r = reader()
        for i, value in enumerate((row(185, 1.), row(), row(h=21, seconds=100.000001), row(215, 3.))):
            record = r.observe(30+i, value)
            self.assertEqual(record["status"], "decoded")
            self.assertEqual(record["raw_bits_hex"], value["raw_bits"].hex())
            self.assertEqual(record["value"], value["value_f64"])
            self.assertEqual(record["physical_row_ordinal"], 30+i)
        actual = r.compare(12, 200, 2.5, 100.)
        self.assertEqual(actual["elapsed"], dict(samples=1, seconds=2.5, row_ordinal=31, difference=0., equal=True,
                                                  previous_equal=False, next_equal=False))
        self.assertEqual(actual["world"],
                         dict(samples=1, seconds=100.000001, row_ordinal=32, transform_equal_f32=True))
        self.assertFalse(r.compare(12, 200, 0., 100.000001)["world"]["transform_equal_f32"])
        self.assertIsNone(r.compare(12, 200, 0., None)["world"]["transform_equal_f32"])
        another = r.compare(12, 200, 1., None)["elapsed"]
        self.assertEqual((another["previous_equal"], another["equal"], another["next_equal"],
                          another["difference"]), (True, False, False, 1.5))
        self.assertTrue(r.compare(12, 200, 3., None)["elapsed"]["next_equal"])
        self.assertIsNone(r.compare(12, 200, None, 100.)["elapsed"]["equal"])
        self.assertEqual(r.compare(20, 200, 2.5, 100.)["elapsed"]["samples"], 0)
        self.assertIsNone(r.compare(12, 201, 2.5, 100.)["elapsed"]["equal"])
        self.assertIsNone(r.compare(12, 199, 2.5, 100.)["world"]["transform_equal_f32"])

    def test_duplicate_and_rejected_samples_are_not_clocks(self):
        r = reader()
        r.observe(1, row())
        r.observe(2, row(200, 2.5))
        r.observe(3, row(210, raw_bits=bytes(4)))
        r.observe(4, row(220, 2.5))
        duplicate = r.compare(12, 200, 2.5, None)["elapsed"]
        self.assertEqual(duplicate, dict(samples=2, row_ordinal=None, seconds=None, difference=None, equal=None,
                                         previous_equal=None, next_equal=None))
        self.assertIsNone(r.compare(12, 210, 0., None)["elapsed"]["equal"])
        self.assertIsNone(r.compare(12, 220, 0., None)["elapsed"]["previous_equal"])
        with self.assertRaises(WireError):
            r.observe(5, row(215))
        r.observe(6, row(220, 1.e100, 21))
        with self.assertRaises(WireError):
            r.compare(12, 220, None, 1.)

    def test_game_clock_route_rejects_numeric_aliases_before_comparison(self):
        for h in (21, 60):
            sample = row(h=h)
            for key in ("handle", "compatible_checksum", "channel_index", "actor_net_guid", "time_ms", "packet_id"):
                with self.subTest(key=key, handle=h):
                    altered = dict(sample, **{key: float(sample[key])})
                    self.assertIsNone(reader().observe(10, altered)["value"])

    def test_route_without_name_name_without_route_and_column_drift(self):
        q = row()
        r = reader()
        for change in (dict(handle=70), dict(field_name="different"), dict(group_path="Other"), dict(channel_index=3),
                       dict(actor_net_guid=16), dict(actor_net_guid=10, channel_index=1), dict(object_net_guid=22),
                       dict(compatible_checksum=0), dict(bit_count=30), dict(raw_bits=bytes(8)), dict(value_bool=False),
                       dict(value_f64=2.), dict(value_f64=None)):
            bad = {**q, **change}
            self.assertTrue(r.relevant(bad))
            record = r.observe(10, bad)
            self.assertNotEqual(record["status"], "decoded")
            self.assertIsNone(record["value"])
        self.assertFalse(r.relevant(dict(q, field_name="Other", handle=6)))
        self.assertNotEqual(reader().observe(10, row(seconds=math.inf))["status"], "decoded")
        self.assertNotEqual(reader().observe(10, row(seconds=math.nan))["status"], "decoded")
        _, _, events = phase_fixture()
        r = reader(actors=Actors([dict(events[1], actor_net_guid=9)], include_static=True))
        self.assertNotEqual(r.observe(2, dict(q, actor_net_guid=9))["status"], "decoded")
        self.assertNotEqual(reader(build="Unknown").observe(2, q)["status"], "decoded")
        r = reader()
        r.roster.declared[GAME][60] = ELAPSED, 88
        self.assertNotEqual(r.observe(2, q)["status"], "decoded")
