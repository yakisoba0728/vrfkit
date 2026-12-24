"""Integer step oracle, alternate anchors and isolated wire mutations."""
from __future__ import annotations

from fractions import Fraction
import math
import struct
import unittest

import test_smoke_fields as f
from smoke_steps import coordinate, report
from wire_bits import WireError

LEGACY = f.VERSION + "13.02"
NEXT = f.VERSION + "13.04"
UNIT = Fraction(11744051, 4294967296)
LOW = Fraction(16106127, 1073741824)
START = Fraction(13421773, 134217728)


def point(i, v, *, scope=None):
    return dict(physical_row_ordinal=i, value=v, actor_net_guid=60, checkpoint_index=scope, status="decoded",
                field_name="CurrentCharge", bit_count=64, raw_bits_hex=struct.pack("<d", v).hex())


class StepTests(unittest.TestCase):
    def test_every_coordinate_against_integer_oracle(self):
        for build in (LEGACY, NEXT):
            old = build == LEGACY
            for base, lo, hi, widened in ((.1, -31, 329, START), (.015, 0, 360, LOW), (1., -360, 0, Fraction(1))):
                start = widened if old else Fraction.from_float(base)
                for n in range(lo, hi+1):
                    v = float(start+n*UNIT)
                    p = coordinate(build, v)
                    self.assertEqual((p["anchor"], p["steps"]), (base, n))
                    self.assertEqual(p["anchor_value"], float(start))
                    self.assertIs(p["widened_anchor"], old)
                    self.assertEqual(p["direct_error"], 0.)
                    self.assertIs(p["double_step"], n == 0)
                    self.assertIs(p["other_precision"], base == 1.)
                for n in (lo-1, hi+1):
                    with self.assertRaises(WireError):
                        coordinate(build, float(start+n*UNIT))

    def test_low_side_values_after_a_reversal(self):
        for base, lo, hi, error in ((.1, -31, 54, -2.**-55), (.015, 0, 40, 2.**-56)):
            for n in range(lo, hi+1):
                value = float(Fraction.from_float(base)+UNIT*n) + error
                p = coordinate(NEXT, value)
                self.assertEqual((p["anchor"], p["steps"], p["direct_error"]), (base, n, error))
                self.assertIs(p["double_step"], False)
                with self.assertRaises(WireError):
                    coordinate(LEGACY, value)

    def test_precision_change_and_out_of_grid_doubles(self):
        for rel in ("11.09", "12.05", "13.02"):
            self.assertEqual(coordinate(f.VERSION+rel, .10273437644354999)["steps"], 1)
            with self.assertRaises(WireError):
                coordinate(f.VERSION+rel, .10273437495343388)
        for rel in ("13.04", "13.05", "13.06", "13.08", "13.10", "13.11", "china-13.11"):
            self.assertEqual(coordinate(f.VERSION+rel, .10273437495343385)["steps"], 1)
            with self.assertRaises(WireError):
                coordinate(f.VERSION+rel, .10273437644354999)
        for invalid in (True, 1, None, math.inf, math.nan, 0., .5, math.nextafter(.1, 0.),
                        math.nextafter(.1, 1.), 1.001, .1 + .35/128):
            with self.assertRaises(WireError):
                coordinate(NEXT, invalid)
        for rel in ("11.06", "13.00", "13.09", "future"):
            with self.assertRaises(WireError):
                coordinate(f.VERSION+rel, 1.)

    def test_snapshots_repeats_and_damaged_raw_windows(self):
        v = .10273437495343388
        a = point(3, v)
        b = point(3, v, scope=0)
        rows = [a, a | {"field_name": "Other"}, b]
        x, y = report(NEXT, rows)
        self.assertEqual(x["coordinate"], y["coordinate"])
        self.assertEqual((x["coordinate"]["anchor"], x["coordinate"]["steps"]), (.1, 1))
        self.assertEqual(x["status"], "decoded")
        self.assertEqual((x["resource_row_ordinal"], x["checkpoint_index"]), (3, None))
        self.assertEqual((y["actor_net_guid"], y["checkpoint_index"]), (60, 0))
        bad = [a | {"status": "invalid"}, a | {"bit_count": 63}, a | {"value": .1}, point(4, .5)]
        n = int.from_bytes(bytes.fromhex(a["raw_bits_hex"]), "little")
        bad += [a | {"raw_bits_hex": (n ^ 1 << j).to_bytes(8, "little").hex()} for j in range(64)]
        output = list(report(NEXT, bad))
        self.assertEqual(len(output), len(bad))
        for record in output:
            self.assertIsNone(record["coordinate"])
            self.assertNotEqual(record["status"], "decoded")
