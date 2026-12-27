"""The optional tick timeline compares both neighbors without inventing tick codes."""
from __future__ import annotations

import json
import math
import struct
import unittest

import pyarrow as pa
import pyarrow.parquet as pq

from support import run_cli
import test_extract_spike_interactions as attempts
from movement_evidence import Actors
import spike_clock as clock
from wire_bits import WireError
from wire_fixtures import field_row


ACTOR = dict(actor_net_guid=600, time_ms=1, packet_id=1, event="open", class_path=attempts.TIMED_CLASS,
             channel_index=4)
TICK = "MulticastBeep.BombTickState"
PARENT = "/Game/GameModes/Bomb/PlantedBomb.PlantedBomb_C:MulticastBeep"
CACHE = attempts.TIMED_CLASS + "_ClassNetCache"
DECL = {attempts.TIMED_CLASS: {15: ("TimeRemainingToExplode", 513457490)},
        CACHE: {1: ("MulticastBeep", 3522596993)}, PARENT: {0: ("BombTickState", 1266963872)}}


def call(t, code=None, **changes):
    omitted = code is None
    row = field_row(time_ms=t, packet_id=t, actor_net_guid=600, channel_index=4, group_path=CACHE, handle=1,
                    field_name="MulticastBeep" if omitted else TICK,
                    compatible_checksum=None if omitted else 1266963872,
                    raw_bits=bytes(2) if omitted else bytes([code]), bit_count=9 if omitted else 3)
    return {**row, **changes}


def timer(t, value, **changes):
    row = field_row(time_ms=t, packet_id=t, actor_net_guid=600, channel_index=4,
                    group_path=attempts.TIMED_CLASS, handle=15, compatible_checksum=513457490,
                    field_name="TimeRemainingToExplode", raw_bits=struct.pack("<d", value), bit_count=64,
                    value_f64=value)
    return {**row, "value": value, **changes}


def timeline(rows, declared=DECL, actors=(ACTOR,)):
    beeps = clock.Beeps(declared, Actors(list(actors)))
    for i, row in enumerate(rows):
        if "value" in row:
            beeps.clock(i, row)
        else:
            beeps.observe(i, row)
    return beeps.finish()


class TimelineTests(unittest.TestCase):
    def test_bands_use_prior_sample_at_each_inclusive_cutoff_even_if_the_next_is_nearer(self):
        for code, limit in enumerate((20., 10., 5., .9), 1):
            above = math.nextafter(limit, math.inf)
            for prior, later, miss in ((limit, above, False), (above, limit, True)):
                with self.subTest(code=code, miss=miss):
                    doc = timeline([timer(95, prior), call(100, code), timer(101, later)])
                    row, = doc["beeps"]
                    self.assertEqual(row["prior_clock"]["physical_row_ordinal"], 0)
                    self.assertEqual(row["nearest_clock"]["physical_row_ordinal"], 2)
                    self.assertIs(row["band_miss"], miss)
                    self.assertEqual(doc["beep_counts"]["band_miss"], int(miss))

    def test_nearest_ties_prefer_prior_and_packet_agreement_is_independent_of_time(self):
        for t, packet, nearest, same_time, same_packet in (
                (102, 35, 0, 0, 0), (100, 35, 2, 1, 0), (100, 34, 2, 1, 1)):
            with self.subTest(time=t, packet=packet):
                doc = timeline([timer(98, 19., packet_id=33), call(100, 1, packet_id=34),
                                timer(t, 18., packet_id=packet)])
                row, = doc["beeps"]
                self.assertEqual(row["prior_clock"]["physical_row_ordinal"], 0)
                self.assertEqual(row["nearest_clock"]["physical_row_ordinal"], nearest)
                counts = doc["beep_counts"]
                self.assertEqual((counts["nearest_same_ms"], counts["nearest_same_packet"]), (same_time, same_packet))

    def test_first_omitted_then_repeated_or_advancing_states(self):
        data = []
        for t, (code, value) in enumerate(((None, 30.), (1, 18.), (1, 12.), (2, 8.), (3, 4.), (4, .7)), 1):
            data.extend((timer(100*t-1, value), call(100*t, code), timer(100*t+1, value-.1)))
        report = timeline(data)
        c, rows = report["beep_counts"], report["beeps"]
        self.assertEqual([r["state_code"] for r in rows], [None, 1, 1, 2, 3, 4])
        self.assertEqual([r["step"] for r in rows], [None, 1, 0, 1, 1, 1])
        self.assertEqual([c[k] for k in ("calls", "bombs", "omitted", "explicit_1", "intervals")], [6, 1, 1, 2, 5])
        self.assertEqual([c[k] for k in ("reverse_step", "skipped_step", "band_miss", "nearest_not_decreasing")],
                         [0]*4)
        for i, row in enumerate(rows):
            self.assertEqual(row["nearest_clock"], row["prior_clock"])
            self.assertEqual(row["prior_clock"]["physical_row_ordinal"], 3*i)
            self.assertEqual(row["next_clock"]["physical_row_ordinal"], 3*i+2)

    def test_omitted_and_explicit_zero_stay_distinct_and_unknown_codes_break_transitions(self):
        doc = timeline([call(100), call(200, 2), call(300, 1), call(400, 0), call(500, 5), call(600, 3)])
        c, rows = doc["beep_counts"], doc["beeps"]
        self.assertEqual([c[k] for k in ("omitted", "explicit_zero", "unknown_code", "skipped_step", "reverse_step")],
                         [1]*5)
        self.assertEqual([r["step"] for r in rows], [None, 2, -1, None, None, None])
        self.assertEqual(c["clock_missing"], 6)
        self.assertTrue(rows[0]["omitted"])
        self.assertFalse(rows[3]["omitted"])
        self.assertEqual(rows[3]["state_code"], 0)
        self.assertEqual(rows[4]["state_code"], 5)

    def test_neighbor_choice_and_state_progression_are_local_to_one_bomb(self):
        other = dict(actor_net_guid=602, channel_index=9)
        rows = [timer(10, 19.), call(15, 1), call(15, None, **other), timer(15, 30., **other),
                timer(16, 17.), call(17, 4), call(18, 4)]
        doc = timeline(rows, actors=[ACTOR, dict(ACTOR, **other)])
        a, b, c, d = doc["beeps"]
        self.assertEqual(a["nearest_clock"]["remaining_s"], 17.)
        self.assertEqual(b["nearest_clock"]["remaining_s"], 30.)
        self.assertIsNone(b["prior_clock"])
        self.assertIsNone(b["step"])
        self.assertIsNone(d["next_clock"])
        self.assertEqual(c["step"], 3)
        self.assertTrue(c["band_miss"])
        counts = doc["beep_counts"]
        self.assertEqual([counts[k] for k in ("bombs", "clock_unbracketed", "nearest_same_ms",
                                              "initial_explicit", "nearest_not_decreasing")], [2, 3, 1, 1, 2])

    def test_bad_owner_route_window_padding_or_typed_state_rejects_the_call(self):
        for edit in (dict(actor_net_guid=602), dict(channel_index=1), dict(object_net_guid=100),
                     dict(handle=2), dict(group_path="Other"), dict(field_name="Other"),
                     dict(compatible_checksum=0), dict(raw_bits=bytes([9])), dict(bit_count=4),
                     dict(raw_bits=bytes(2)), dict(value_i64=2), dict(value_bool=True)):
            with self.subTest(edit=edit), self.assertRaises(WireError):
                timeline([call(10, 1, **edit)])
        for edit in (dict(raw_bits=b"\0\x01"), dict(bit_count=0, raw_bits=None), dict(value_i64=0),
                     dict(compatible_checksum=1266963872)):
            with self.subTest(edit=edit), self.assertRaises(WireError):
                timeline([call(10, **edit)])
        declaration = {k: v for k, v in DECL.items() if k != PARENT}
        self.assertEqual(timeline([call(10)], declaration)["beep_counts"]["omitted"], 1)
        with self.assertRaisesRegex(WireError, "beep_state"):
            timeline([call(10, 1)], declaration)
        with self.assertRaisesRegex(WireError, "beep_route"):
            timeline([call(10)], {**DECL, CACHE: {1: ("Other", 3522596993)}})

    def test_clocks_require_the_measured_slot_and_monotone_physical_order(self):
        for edit in (dict(handle=14), dict(compatible_checksum=0), dict(bit_count=32), dict(raw_bits=None)):
            with self.subTest(edit=edit), self.assertRaisesRegex(WireError, "beep_clock"):
                timeline([timer(100, 35., **edit)])
        for last in (call(90), call(101, packet_id=90)):
            with self.assertRaisesRegex(WireError, "beep_order"):
                timeline([timer(100, 45.), last])


class BeepCliTests(attempts.SpikeFixture):
    def source(self, rows):
        root = self.write([*self.base_rows(), *rows])
        path = root / "manifest.json"
        manifest = json.loads(path.read_bytes())
        manifest["net_field_export_groups"] = [
            dict(path=p, fields=[dict(handle=h, name=n, compatible_checksum=c) for h, (n, c) in group.items()])
            for p, group in DECL.items()]
        path.write_text(json.dumps(manifest), encoding="utf-8")
        pq.write_table(pa.Table.from_pylist([ACTOR]), root / "actors.parquet")
        return root

    def test_include_state_and_bracket_on_request_only(self):
        src = self.source([timer(100, 45.), call(101), timer(102, 44.98)])
        self.assertNotIn("beeps", attempts.spike.build(src))
        out = src.parent / "ticks.json"
        status, summary, err = run_cli(attempts.spike.main, "--export", src, "--out", out, "--with-beeps")
        self.assertEqual((status, err), (0, ""))
        self.assertIn("bomb beeps", summary)
        report = json.loads(out.read_bytes())
        self.assertEqual(report["beep_counts"]["omitted"], 1)
        entry, = report["beeps"]
        self.assertEqual((entry["physical_row_ordinal"], entry["nearest_clock"]["time_ms"]), (3, 100))
        self.assertNotIn("raw_bits", repr(entry))

    def test_route_hides_neither_a_damaged_name_nor_a_changed_clock(self):
        for malformed in (call(101, 1, field_name="Other"), timer(101, 45., field_name="Other"),
                          timer(101, 45., value_f64=43.)):
            with self.subTest(malformed=malformed), self.assertRaises(ValueError):
                attempts.spike.build(self.source([malformed]), with_beeps=True)
