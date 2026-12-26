"""Movement clocks repeat, packet gates and field declarations are independent."""
from __future__ import annotations

from pathlib import Path
import tempfile
import unittest
from unittest import mock

import numpy as np
import pyarrow as pa
import pyarrow.parquet as pq

import support  # noqa: F401  (puts tools/ on sys.path)
import movement_input_fixtures as f
import movement_pipe_fixtures as pipe
import movement_timeline as mt
from wire_bits import WireError
from wire_fixtures import malformed_windows


class MovementTimelineTests(unittest.TestCase):
    def field(self, r, build=f.BUILD):
        return mt.field(r, build, {f.BODY: {r["handle"]: (r["field_name"], r["compatible_checksum"])}}, f.roster())

    def test_build_slot_changes_and_raw_values(self):
        for prefix, m, h in (("11.06", 27, 51), ("11.11", 27, 51), ("12.00", 27, 53), ("12.03", 27, 53),
                             ("12.04", 30, 58), ("13.11", 30, 58), ("china-13.11", 30, 58)):
            build = "++Ares-Core+release-" + prefix
            for v in (0, 1, 3, 5):
                self.assertEqual(self.field(f.write(mt.MODE, v) | {"handle": m}, build), v)
            self.assertIs(self.field(f.write() | {"handle": h}, build), True)
        self.assertIs(self.field(f.write() | {"raw_bits": b"\0", "value_bool": None}), False)
        self.assertEqual(self.field(f.write(mt.MODE), mt.PREFIX + "12.11"), 3)
        for build in (mt.PREFIX + "12.11", "other"):
            with self.assertRaisesRegex(WireError, "scope"):
                self.field(f.write(), build)

    def test_declared_slot_actor_and_one_bit_padding(self):
        for change in ({"field_name": "other"}, {"channel_index": 11}, {"actor_net_guid": 201}, {"packet_id": 0},
                       {"time_ms": 1}, {"group_path": f.PAWN}, {"object_net_guid": 0}, {"handle": 51},
                       {"compatible_checksum": 1}, {"bit_count": 8}, {"raw_bits": b"\x81"}, {"raw_bits": None},
                       {"raw_bits": b"\1\0"}, {"value_bool": False}, {"value_i64": 1}, {"value_str": ""}):
            with self.subTest(change=change), self.assertRaises(WireError):
                self.field(f.write() | change)
        for change in ({"value_i64": 1}, {"handle": 27}, {"bit_count": 2}, {"compatible_checksum": 0},
                       {"raw_bits": b"\x06", "value_i64": 6}):
            with self.assertRaises(WireError):
                self.field(f.write(mt.MODE) | change)
        with self.assertRaisesRegex(WireError, "declaration"):
            mt.field(f.write(), f.BUILD, {f.BODY: {58: (mt.HELD, 1)}}, f.roster())
        known = {k: {58: (mt.HELD, 1111509696)} for k in (f.BODY, f.PAWN)}
        for change in ({"group_path": f.PAWN}, {"handle": 51}, {"compatible_checksum": 1},
                       {"raw_bits": b"\x81", "value_bool": None}):
            with self.assertRaises(WireError):
                mt.field(f.write() | change, f.BUILD, known, f.roster())

    def test_write_declaration_needs_integer_handles_and_checksums(self):
        for name in (mt.MODE, mt.HELD):
            record = f.write(name)
            for key in ("handle", "compatible_checksum"):
                with self.subTest(name=name, key=key), self.assertRaisesRegex(WireError, "declaration"):
                    self.field(dict(record, **{key: float(record[key])}))

    def test_write_requires_an_exact_binary_window(self):
        for row in malformed_windows(f.write()):
            with self.subTest(row=row), self.assertRaisesRegex(WireError, "^movement_write_width$"):
                self.field(row)

    def test_write_overlay_requires_exact_parquet_type(self):
        reason = "^movement_write_overlay$"
        self.assertIs(self.field(f.write() | {"value_bool": None}), True)
        self.assertEqual(self.field(f.write(mt.MODE, 3) | {"value_i64": None}), 3)
        for flag in (0, 1):
            held = f.write() | {"raw_bits": bytes([flag])}
            mode = f.write(mt.MODE, flag)
            for change in ({"value_bool": flag}, {"value_bool": float(flag)}, {"value_i64": flag}):
                with self.subTest(flag=flag, change=change), self.assertRaisesRegex(WireError, reason):
                    self.field(held | change)
            for value in (bool(flag), float(flag)):
                with self.subTest(mode=flag, value=value), self.assertRaisesRegex(WireError, reason):
                    self.field(mode | {"value_i64": value})

    def test_track_identity_same_packet_and_neighbors(self):
        t = f.tracks()
        seen = t.bracket(f.write(), True)
        self.assertEqual(seen["comparison"], "edge")
        self.assertEqual(seen["previous"]["movement_row_ordinal"], 0)
        self.assertEqual(seen["next"]["movement_row_ordinal"], 2)
        self.assertFalse(seen["previous"]["held_bit"])
        self.assertTrue(seen["next"]["held_bit"])
        self.assertEqual(t.bracket(f.write(mt.MODE), 3)["comparison"], "edge")
        self.assertEqual(t.bracket(f.write(mt.MODE), 1)["comparison"], "disagrees")
        self.assertEqual(t.bracket(f.write(), False)["comparison"], "disagrees")
        for change, result in (({"packet_id": 7}, "unbracketed"), ({"packet_id": 11}, "same_packet"),
                               ({"packet_id": 12}, "gap"), ({"actor_net_guid": 999}, "unbracketed"),
                               ({"actor_net_guid": 202}, "already_set"), ({"time_ms": 70}, "gap"),
                               ({"time_ms": 86}, "gap"), ({"time_ms": 85}, "edge")):
            self.assertEqual(t.bracket(f.write() | change, change.get("actor_net_guid") != 202)["comparison"], result)
        for end, status in ((96, "edge"), (97, "gap")):
            track = f.tracks(time_ms=[71, 75, end, 86, 1400])
            self.assertEqual(track.bracket(f.write(), True)["comparison"], status)
        missed = f.tracks(timestamp=[38, 39, 40, 40, 40])
        self.assertEqual(missed.bracket(f.write(), True)["comparison"], "gap")

    def test_search_retains_packet_range_and_byte_order(self):
        high = f.tracks(packet_id=range(2**32 - 5, 2**32))
        self.assertEqual(high.bracket(f.write() | {"packet_id": 2**32 - 3}, True)["comparison"], "same_packet")
        for packet in (-1, 2**31, 2**32, 2**40):
            self.assertEqual(high.bracket(f.write() | {"packet_id": packet}, True)["comparison"], "unbracketed")
        for dtype in (np.uint32, np.int32, np.uint64, np.int64, np.dtype(">u4")):
            columns = {k: (v.astype(dtype) if k in ("character_net_guid", "packet_id", "time_ms", "timestamp") else v)
                       for k, v in f.tracks().data.items()}
            track = mt.Timeline(columns)
            self.assertEqual(track.bracket(f.write(), True)["comparison"], "edge")
            self.assertEqual(track.align(200, 85, 40, 0)["motion"]["current"]["movement_row_ordinal"], 2)

    def test_marker_even_when_zero_motion_or_no_neighbor(self):
        a, b = list(f.tracks().markers())
        self.assertEqual((a[0], b[0]), (200, 202))
        self.assertEqual(a[1]["displacement_cm"], 5.)
        self.assertEqual(b[1]["displacement_cm"], 0.)
        self.assertEqual(a[1]["posture_step"], 20)
        self.assertEqual(b[1]["posture_step"], 20)
        self.assertEqual(a[1]["current"]["velocity_cm_s"], [1., 2., 3.])
        self.assertEqual(a[1]["previous"]["position_cm"], [0., 0., 15.])
        self.assertIsNone(a[1]["previous"]["optional_byte"])
        t = f.tracks(marker=[1, 0, 0, 0, 1])
        early, late = list(t.markers())
        self.assertIsNone(early[1]["previous"])
        self.assertIsNone(early[1]["displacement_cm"])
        self.assertIsNone(late[1]["displacement_cm"])
        self.assertIsNone(late[1]["posture_step"])

    def test_effect_clock_requires_offset_and_local_time(self):
        t = f.tracks()
        for time, tick, offset in ((85, 39, 1), (85, 41, -1), (85 + 100, 40, 0), (85 - 100, 40, 0),
                                   (85 - 500, 40 - 64, 64)):
            value = t.align(200, time, tick, offset)
            self.assertEqual(value["status"], "matched")
            self.assertEqual(value["motion"]["current"]["movement_row_ordinal"], 2)
        self.assertEqual(t.align(202, 85, 40, 0)["motion"]["current"]["movement_row_ordinal"], 3)
        self.assertIsNone(t.align(200, 1400, 40, 0)["motion"]["current"]["variant1_flag"])
        for a, time, tick in [(203, 80, 40), (200, 186, 40), (200, -16, 40), (202, 86, 41)]:
            self.assertEqual(t.align(a, time, tick, 0), {"status": "absent", "motion": None})
        dup = f.tracks(time_ms=[71, 75, 85, 86, 90])
        self.assertEqual(dup.align(200, 80, 40, 0), {"status": "ambiguous", "motion": None})
        for time in (float("nan"), float("inf"), float("-inf")):
            self.assertEqual(t.align(200, time, 40, 0), {"status": "absent", "motion": None})

    def test_invalid_samples_are_visible_and_never_fill_a_gap(self):
        for i in (0, 2):
            t = f.tracks(valid=[j != i for j in range(5)])
            self.assertEqual(t.bracket(f.write(), True)["comparison"], "invalid_sample")
            self.assertIsNone(next(t.markers())[1]["displacement_cm"])
        self.assertEqual(t.align(200, 85, 40, 0)["status"], "invalid_sample")
        for change in ({"packet_id": [8, 9, 7, 11, 40]}, {"time_ms": [71, 75, 68, 86, 1490]}):
            with self.assertRaisesRegex(WireError, "track_order"):
                f.tracks(**change)

    def test_read_null_option_and_absent_variant_from_arrow(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            fields = dict(zip(pipe.NAMES, pipe.MOVE))
            fields.update(rotation_yaw_multiplier=16, unused_byte=1, optional_byte=0, variant1_flag=None,
                          movement_mode=None)
            mini = pa.table({k: [fields[k]] for k in mt.TRACK})
            pq.write_table(mini, path / "extra")
            pipe.table(path)
            result = mt.Timeline.read(path / "extra", path).sample(0, motion=True)
            self.assertEqual(result["position_cm"], [1., -2., 3.])
            self.assertEqual(result["optional_byte"], 0)
            self.assertIsNone(result["variant1_flag"])
            self.assertFalse(result["valid"])
            pq.write_table(mini.slice(0, 0), path / "extra")
            with self.assertRaisesRegex(WireError, "timeline_length"):
                mt.Timeline.read(path / "extra", path)
            pipe.table(path, moves=())
            t = mt.Timeline.read(path / "extra", path)
            self.assertEqual(list(t.markers()), [])
            self.assertEqual(t.align(200, 80, 40, 0)["status"], "absent")
            self.assertEqual(t.bracket(f.write(), True),
                             {"previous": None, "next": None, "comparison": "unbracketed"})

    def test_batched_read_preserves_nullable_types_and_order(self):
        companion = pa.table({
            "character_net_guid": [202, 200, 200, 202, 200],
            "time_ms": pa.array([75, 71, 85, 86, None], pa.uint32()),
            "packet_id": [9, 8, 11, 11, 40],
            "timestamp": [39, 39, 40, 40, 40],
            "rotation_yaw_multiplier": [0, 16, 2, 0, 0],
            "unused_byte": [1, 1, 3, 1, 5],
            "optional_byte": [20, None, 20, 40, None],
            "variant1_flag": [False, False, True, True, None],
            "movement_mode": [1, None, 3, 5, 0],
        })
        x = pa.array([1., 0., 3., 1., None], pa.float32())
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            pq.write_table(companion, path / "extra", row_group_size=3)
            pipe.table(path, moves=[pipe.MOVE] * len(x), swap={"pos_x": x}, group_size=2)
            small = mt.Timeline.read(path / "extra", path)
            with mock.patch.object(mt, "_BATCH_ROWS", 2):
                track = mt.Timeline.read(path / "extra", path)
            self.assertEqual(track.order.dtype, np.int32)
            self.assertEqual(track.order.tolist(), [1, 2, 4, 0, 3])
            for key, values in small.data.items():
                self.assertEqual(track.data[key].flags.writeable, values.flags.writeable, key)
            for key in mt.TRACK[:6]:
                expected = companion[key].to_numpy()
                self.assertEqual(track.data[key].dtype, expected.dtype, key)
                np.testing.assert_array_equal(track.data[key], expected, key)
            self.assertEqual(track.data["pos_x"].dtype, np.float32)
            np.testing.assert_array_equal(track.data["pos_x"], x.to_numpy(zero_copy_only=False))
            self.assertEqual(track.data["valid"].tolist(), [True, False, True, True, True])
            self.assertEqual(track.data["posture"].tolist(), [20, -1, 20, 40, -1])
            self.assertEqual(track.data["marker"].tolist(), [0, 0, 1, 1, -1])
            self.assertEqual([actor for actor, _ in track.markers()], [200, 202])

    def test_arrow_companion_integers_are_uint32_but_keep_dtypes(self):
        fields = dict(zip(pipe.NAMES, pipe.MOVE))
        fields.update(rotation_yaw_multiplier=16, unused_byte=1, optional_byte=0, variant1_flag=None, movement_mode=None)
        base = {k: [fields[k]] for k in mt.TRACK}
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            pipe.table(path)
            for column, value in (("character_net_guid", 200.0), ("time_ms", 80.5), ("packet_id", 10.5),
                                  ("timestamp", 40.0), ("character_net_guid", -1), ("time_ms", 2**32),
                                  ("packet_id", -1), ("timestamp", 2**32)):
                with self.subTest(column=column, value=value):
                    pq.write_table(pa.table(base | {column: [value]}), path / "extra")
                    with self.assertRaises(ValueError):
                        mt.Timeline.read(path / "extra", path)
            pq.write_table(pa.table(base | {"time_ms": pa.array([None], pa.int64())}), path / "extra")
            self.assertEqual(mt.Timeline.read(path / "extra", path).data["time_ms"].dtype, np.float64)

    def test_missing_fields_are_rejected_before_length_mismatch(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            companion = pa.table({k: [0] for k in mt.TRACK})
            pipe.table(path, moves=())
            pq.write_table(companion.drop(["time_ms"]), path / "extra")
            with self.assertRaisesRegex(pa.ArrowInvalid, "time_ms"):
                mt.Timeline.read(path / "extra", path)
            pq.write_table(companion, path / "extra")
            pq.write_table(pa.table({"pos_x": [1.0, 2.0]}), path / "movement.parquet")
            with self.assertRaisesRegex(pa.ArrowInvalid, "pos_y"):
                mt.Timeline.read(path / "extra", path)
