"""Test both routes, per-replay tags and independent source identities."""
from __future__ import annotations

import struct
import unittest
from unittest import mock

from support import TempDirTestCase, write_rows
import blind_cues as cues
from blind_cue_fixtures import AT, BASE, CNC, MODERN, PLAY, REPLAY, TAG, command, edit, roster
from wire_bits import WireError
from wire_fixtures import FIELD_SCHEMA, field_row


class CueTests(unittest.TestCase):
    def test_guide_source_from_tag_and_decoy_from_actor(self):
        for kwargs in ({}, dict(build="++Ares-Core+release-12.05", legacy=True)):
            for asset, confirmed in ((301, True), (305, False)):
                ev = cues.decode(roster(**kwargs), command(asset))
                self.assertIs(ev["hit_confirm"], confirmed)
                self.assertEqual(ev["source_net_guid"], 130)
                self.assertEqual(ev["context_tag"], 150)
                self.assertEqual(ev["location"], (87.5, -20., 8.))
                self.assertEqual(ev["age_ms"], 305)
                self.assertEqual(ev["movement_time"], 4.1259765625)
                self.assertIsNone(ev["yaw_degrees"])
        for v in ((0., 0., .5), (1e-34, -2e-34, .5)):
            ev = cues.decode(roster(), command(309, rotation=v))
            self.assertEqual(ev["source_net_guid"], 200)
            self.assertEqual(ev["rotation_xyz"], v)
            self.assertAlmostEqual(ev["yaw_degrees"], 60.)
            self.assertIsNone(ev["location"])
            self.assertIsNone(ev["hit_confirm"])
            self.assertEqual(ev["movement_time"], 1.25)
        self.assertAlmostEqual(cues.decode(roster(), command(309, rotation=(0, 0, -.5)))["yaw_degrees"], 300.)

    def test_strict_routes_and_nested_declaration(self):
        for group, h, rows in ((REPLAY+CNC, 1, command()), (BASE+CNC, 1, command(309)),
                               (REPLAY+":"+AT, 11, command()), (REPLAY+":"+AT, 12, command()),
                               (BASE+":"+PLAY, 28, command(309)), (TAG, 150, command())):
            for key in (0, 1):
                r = roster()
                name, crc = r.declared[group][h]
                r.declared[group][h] = ("wrong", crc) if key == 0 else (name, crc+1)
                with self.assertRaises(WireError):
                    cues.decode(r, rows)
        for guid, record, asset in ((10, ("ReplayEffect", 130), 301), (10, ("other", 2), 301),
                                    (204, ("EffectManager", 2), 309), (204, ("another", 200), 309),
                                    (303, ("/other", None), 301), (311, ("/other", None), 309)):
            r = roster()
            r.registry[guid] = record
            with self.assertRaises(WireError):
                cues.decode(r, command(asset))
        for r, call in ((roster("unknown"), command()), (roster(legacy=True), command()),
                        (roster("++Ares-Core+release-13.09"), command()),
                        (roster("++Ares-Core+release-12.05", legacy=True), command(309))):
            with self.assertRaises(WireError):
                cues.decode(r, call)
        # Only a NonHit was observed on this release.
        self.assertFalse(cues.decode(roster("++Ares-Core+release-13.09"), command(305))["hit_confirm"])

    def test_source_precedes_cue_and_has_the_right_class(self):
        for changed in (dict(packet_id=120), dict(time_ms=1000), dict(class_path="other")):
            for asset, source in ((301, 130), (309, 200)):
                r = roster()
                r.actors.opens[source].update(changed)
                with self.assertRaises(WireError):
                    cues.decode(r, command(asset))
        r = roster()
        r.actors.closes[130] = dict(time_ms=1000, packet_id=119, channel_index=4)
        with self.assertRaises(WireError):
            cues.decode(r, command())
        for asset, n in ((301, 303), (309, 311)):
            r = roster()
            r.registry[n] = ("/Game/Other/" + r.registry[asset][0][:-2], None)
            with self.assertRaises(WireError):
                cues.decode(r, command(asset))

    def test_damaged_or_duplicate_competitor_blocks_a_unique_link(self):
        for rival in (command(305), command(tag=153)):
            found = cues.Cues(roster(), [command(), command(309), rival])
            self.assertIsNone(found.one(130))
            self.assertIsNotNone(found.one(200))
        bad = command(309, rotation=(1, 1, 0))
        found = cues.Cues(roster(), [command(), command(309), bad])
        self.assertIsNone(found.one(200))
        self.assertIsNotNone(found.one(130))
        found = cues.Cues(roster(), [command(), command(309), edit(command(), 0, group_path="other")])
        self.assertIsNone(found.one(200))
        self.assertIsNone(found.one(130))

    def test_mutated_calls_never_yield_an_event(self):
        for asset in (301, 309):
            rows = command(asset)
            for i, (_, row) in enumerate(rows):
                for key, value in (("bit_count", row["bit_count"]-1), ("raw_bits", row["raw_bits"]+b"\0"),
                                   ("compatible_checksum", 1), ("value_bool", True), ("packet_id", 2),
                                   ("field_name", "other"), ("group_path", "other"), ("handle", 4)):
                    with self.subTest(i=i, asset=asset, key=key), self.assertRaises(WireError):
                        cues.decode(roster(), edit(rows, i, **{key: value}))
                with self.assertRaises(WireError):
                    cues.decode(roster(), rows[:i]+rows[i+1:])
            for k, z in (("actor_net_guid", 130), ("object_net_guid", 130), ("channel_index", 80),
                         ("packet_id", 1), ("time_ms", 1), ("handle", 2), ("group_path", "other")):
                with self.assertRaises(WireError):
                    cues.decode(roster(), [(i, dict(r, **{k: z})) for i, r in rows])
        guide, decoy = command(), command(309)
        for bad in ([], command(309, clock=1.01), command(301, clock=-1.), command(309, rotation=(0, 0, 1.01)),
                    command(301, clock=0.), command(301, clock=2.**25), command(309, clock=0.),
                    command(309, rotation=(.01, 0, .5)), command(309, rotation=(0, .01, .5)),
                    command(guid=200), command(tag=152), command(guid=132),
                    edit(guide, 0, value_i64=305), edit(guide, 1, raw_bits=b"\4", value_i64=2),
                    edit(guide, 2, value_str="[]"), edit(guide, 3, value_str="(0,0,0)"),
                    edit(guide, 4, raw_bits=b"\1"), edit(guide, 4, value_str="rot(1,0,0)"),
                    edit(guide, 4, raw_bits=b"\1\200\0", bit_count=19, value_str="rot(90,0,0)"),
                    edit(guide, 5, raw_bits=b"\1", value_i64=1),
                    edit(decoy, 3, raw_bits=struct.pack("<ddd", 1, 1, 1), value_str="(1,1,1)"),
                    edit(decoy, 4, raw_bits=bytes(24), value_str="(0,0,0)")):
            with self.assertRaises(WireError):
                cues.decode(roster(), bad)


class CueStream(TempDirTestCase):
    def test_failed_decode_closes_the_packet_reader(self):
        out = self.tmp()
        rows = [row for group in (command(), command(305)) for _, row in group]
        write_rows(out / "fields.parquet", rows, FIELD_SCHEMA, row_group_size=3)
        with mock.patch.object(cues, "decode", side_effect=ValueError("decode failed")):
            with self.assert_parquet_error(ValueError, "decode failed"):
                cues.Cues.read(out, roster(MODERN))

    def test_packet_markers_preserve_contiguous_windows_and_typed_disagreements(self):
        out = self.tmp()
        rows = [field_row(field_name="other", group_path="other")]
        for group in (command(), command(305), command(309), edit(command(), 0, value_i64=None),
                      edit(command(), 0, raw_bits=b"\0"), edit(command(), 0, field_name="other")):
            rows.extend(r for _, r in group)
        write_rows(out / "fields.parquet", rows, FIELD_SCHEMA, row_group_size=3)
        report = cues.Cues.read(out, roster(MODERN))
        self.assertEqual([x["first_row_ordinal"] for x in report.calls], [1, 8, 15, 22, 29, 36])
        self.assertEqual([x["status"] == "decoded" for x in report.calls], [True]*3+[False]*3)
        self.assertEqual(report.calls[2]["windows"][0]["raw_bits_hex"], rows[15]["raw_bits"].hex())
        self.assertNotIn("raw_bits_hex", report.calls[-1]["windows"][0])
        self.assertIsNone(report.one(130))
        self.assertIsNone(report.one(999))
        self.assertEqual(report.one(200)["first_row_ordinal"], 15)
        r = roster()
        r.registry.clear()
        self.assertEqual(cues.Cues.read(self.tmp(), r).calls, [])

    def test_dictionary_encoded_strings_select_same_calls(self):
        rows = [field_row(), *[row for group in (command(), command(305), command(309)) for _, row in group],
                field_row(field_name=AT + ".EffectContainer", compatible_checksum=0, value_i64=301, packet_id=121)]
        results = []
        for encoded in (False, True):
            out = self.tmp()
            write_rows(out / "fields.parquet", rows, FIELD_SCHEMA,
                       dictionary=("group_path", "field_name") if encoded else (), row_group_size=3)
            report = cues.Cues.read(out, roster(MODERN))
            results.append((report.calls, report.one(130), report.one(200), report.invalid))
        self.assertEqual(results[0], results[1])
        self.assertEqual([x["status"] == "decoded" for x in results[0][0]], [True, True, True, False])
