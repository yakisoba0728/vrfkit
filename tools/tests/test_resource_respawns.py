"""Cross-check the Smonk inventory life counter and ultimate event."""
from __future__ import annotations

import struct
from types import SimpleNamespace
import unittest

import pyarrow as pa
import pyarrow.parquet as pq

import support
from movement_evidence import Actors
import resource_respawns as lives
from wire_bits import InputError
from wire_fixtures import FIELD_SCHEMA, field_row

BODY = "/Game/Characters/Smonk/Smonk_PC.Smonk_PC_C"
FORM = "/Game/Characters/Smonk/Smonk_PostDeath_PC.Smonk_PostDeath_PC_C"
ITEM = ("/Game/Characters/Smonk/S0/Ability_E/MapTargetSmoke/"
        "Ability_Smonk_E_MapTargetSmokeV2.Ability_Smonk_E_MapTargetSmokeV2_C")
INVENTORY = "/Script/ShooterGame.AresInventory"
CURRENT = "++Ares-Core+release-13.09"
PRIOR = "++Ares-Core+release-13.08"
CRC = 1835148649


def actor(a=100, path=BODY, ms=20, p=3, event="open"):
    return dict(actor_net_guid=a, class_path=path, time_ms=ms, packet_id=p, event=event, channel_index=a//2)


def setup(build=CURRENT, h=25):
    return SimpleNamespace(actors=Actors([actor(), actor(150, FORM), actor(300, BODY)]), build=build,
                           declared={INVENTORY: {h: ("RespawnNumber", CRC)}},
                           registry={104: ("InventoryComponent", 100), 304: ("InventoryComponent", 300)})


def respawn(ms=180, value=1, packet=12, **changes):
    return field_row(dict(actor_net_guid=100, object_net_guid=104, group_path=INVENTORY,
                          field_name="RespawnNumber", handle=25, compatible_checksum=CRC, channel_index=50,
                          time_ms=ms, packet_id=packet, raw_bits=struct.pack("<i", value), bit_count=32,
                          value_i64=value), **changes)


def ultimate(ms, a=100, **changes):
    text = "EReplayEventGroup::CharacterUltimateUsed"
    name = text.encode() + bytes(1)
    clock = struct.pack("<f", ms / 1000)
    raw = struct.pack("<IIi", 11, a, len(name)) + name + clock
    row = dict(group="characterUltimateUsed", payload_name=text, payload_tag=11, raw_payload=raw,
               payload_seconds=struct.unpack("<f", clock)[0], payload_size=len(raw), time1=ms, word0=a, word1=None)
    return row | changes


class RespawnTests(unittest.TestCase):
    def test_general_observer_selects_direct_characters_on_all_layouts(self):
        roster = setup("++Ares-Core+release-12.10", 24)
        body = "/Game/Characters/Hunter/Hunter_PC.Hunter_PC_C"
        target = ("/Game/Characters/Rift/S0/Ability_X/WorldTargeting/"
                  "Rift_TargetingForm_PC.Rift_TargetingForm_PC_C")
        roster.actors = Actors([actor(100, body), actor(150, FORM), actor(300, target),
                                actor(400, body.replace("Hunter", "Unknown")), actor(500, BODY)])
        all_bodies = lives.BodySignals(roster)
        smoke = lives.Signals(roster)
        self.assertEqual(all_bodies.bodies, {100, 500})
        self.assertEqual(smoke.bodies, {500})
        self.assertEqual(all_bodies.observe(8, respawn(handle=24))["status"], "decoded")
        self.assertEqual(all_bodies.event(2, ultimate(131))["status"], "decoded")
        self.assertIsNone(smoke.event(2, ultimate(131)))
        self.assertIsNone(all_bodies.event(3, ultimate(131, 150)))
        self.assertIsNone(all_bodies.event(4, ultimate(131, 300)))
        self.assertEqual(all_bodies.at(100, 180)["ultimate_rows"], [2])
        bad = lives.BodySignals(setup("missing", 24))
        self.assertNotEqual(bad.observe(8, respawn(handle=24))["status"], "decoded")

    def test_two_slots_and_exact_body(self):
        for build, slot in ((CURRENT, 25), (PRIOR, 24)):
            signals = lives.Signals(setup(build, slot))
            row = signals.observe(3, respawn(50, 0, handle=slot))
            self.assertEqual((row["status"], row["value"], row["difference"]), ("decoded", 0, None))
            row = signals.observe(28, respawn(handle=slot))
            self.assertEqual((row["value"], row["previous_row_ordinal"], row["difference"]), (1, 3, 1))
            self.assertEqual(signals.at(100, 180)["respawn_rows"], [28])
            self.assertEqual(signals.at(100, 181)["respawn_rows"], [])
            self.assertEqual(signals.at(300, 180)["respawn_rows"], [])
            self.assertEqual(signals.at(100, 180)["advanced"], True)
            self.assertEqual(row["raw_bits_hex"], "01000000")
            signals.observe(30, respawn(180, 2, 13, handle=slot))
            self.assertEqual(signals.at(100, 180)["respawn_rows"], [28, 30])
            self.assertIsNone(signals.at(100, 180)["advanced"])

    def test_invalid_sample_is_a_barrier(self):
        for change in (dict(group_path="elsewhere"), dict(handle=24), dict(compatible_checksum=1),
                       dict(field_name="Other"), dict(object_net_guid=304), dict(actor_net_guid=150),
                       dict(channel_index=49), dict(bit_count=31), dict(raw_bits=b"\x02\0\0\0"),
                       dict(value_f64=3.), dict(value_i64=None), dict(value_i64=0),
                       dict(value_i64=-1, raw_bits=b"\xff"*4), dict(packet_id=1)):
            with self.subTest(change=change):
                signals = lives.Signals(setup())
                signals.observe(2, respawn(50, 0, 5))
                row = signals.observe(8, respawn(**change))
                self.assertNotEqual(row["status"], "decoded")
                self.assertIsNone(row["value"])
                self.assertIsNone(row["raw_bits_hex"])
                self.assertIsNone(signals.at(100, 180)["advanced"])
                if "actor_net_guid" not in change:
                    self.assertIsNone(signals.observe(9, respawn(202, 1, 19))["difference"])
        for build, h in ((PRIOR, 25), (CURRENT, 24), ("unknown", 24), ("++Ares-Core+release-12.10", 24)):
            sig = lives.Signals(setup(build, h))
            self.assertNotEqual(sig.observe(8, respawn(handle=h))["status"], "decoded")
        signals = lives.Signals(setup())
        signals.roster.declared[INVENTORY][25] = ("RespawnNumber", 9)
        self.assertNotEqual(signals.observe(8, respawn())["status"], "decoded")

    def test_events_keep_repeated_and_negative_controls(self):
        sig = lives.Signals(setup())
        for i, ms in enumerate((99, 100, 150, 151, 2149), 4):
            self.assertEqual(sig.event(i, ultimate(ms))["status"], "decoded")
        self.assertIsNone(sig.event(10, ultimate(150, 150)))
        self.assertIsNone(sig.event(11, dict(group="unknown", payload_name=None)))
        self.assertNotEqual(sig.event(12, ultimate(150, word0=300))["status"], "decoded")
        self.assertNotEqual(sig.event(13, ultimate(150, group="other"))["status"], "decoded")
        self.assertEqual(sig.event(14, ultimate(150, group="other", payload_name=None))["status"], "group")
        result = sig.at(100, 150)
        self.assertEqual(result["ultimate_rows"], [5, 6])
        self.assertEqual(result["shifted_ultimate_rows"], [8])
        self.assertIsNone(result["advanced"])
        self.assertEqual(sig.at(300, 150)["ultimate_rows"], [])

    def test_nonmonotone_writes_and_discontinuous_lives(self):
        for i, t, p in ((4, 60, 6), (5, 49, 6), (5, 60, 4)):
            sig = lives.Signals(setup())
            sig.observe(4, respawn(50, 0, 5))
            self.assertNotEqual(sig.observe(i, respawn(t, 1, p))["status"], "decoded")
        sig = lives.Signals(setup())
        sig.observe(4, respawn(50, 0, 5))
        sig.observe(9, respawn(110, 3, 8))
        sig.observe(10, respawn(2110, 4, 10))
        self.assertFalse(sig.at(100, 110)["advanced"])
        self.assertEqual(sig.at(100, 110)["shifted_respawn_rows"], [10])


    def test_component_changes_break_the_chain(self):
        sig = lives.Signals(setup())
        sig.roster.registry[106] = "InventoryComponent", 100
        sig.observe(4, respawn(50, 0, 5))
        self.assertIsNone(sig.observe(5, respawn(110, 1, 9, object_net_guid=106))["difference"])
        sig.roster.registry[107] = "InventoryComponent", 100
        self.assertNotEqual(sig.observe(6, respawn(object_net_guid=107))["status"], "decoded")
        sig.roster.registry[152] = "InventoryComponent", 150
        alternate = respawn(actor_net_guid=150, channel_index=75, object_net_guid=152)
        self.assertNotEqual(sig.observe(7, alternate)["status"], "decoded")


class SignalStream(support.TempDirTestCase):
    def test_only_uint32_coordinates_can_enter_the_signal_history(self):
        for key in ("packet_id", "time_ms"):
            for value in (-1, 2**32, False, 180.0):
                with self.subTest(key=key, value=value):
                    signal = lives.Signals(setup())
                    with self.assertRaisesRegex(InputError, key):
                        signal.observe(3, respawn(**{key: value}))
                    self.assertFalse(signal.by_time)

    def test_original_coordinates_and_independent_routing(self):
        export = self.tmp()
        events = [dict(group="other", payload_name=None), ultimate(150)]
        rows = [respawn(actor_net_guid=150), respawn(), respawn(field_name="other", handle=7),
                respawn(field_name="other", compatible_checksum=1), respawn(group_path="other"),
                respawn(handle=7, compatible_checksum=1), respawn(group_path="unrelated", compatible_checksum=1),
                respawn(200, 2, 13), respawn(field_name="unrelated", handle=3, compatible_checksum=0)]
        pq.write_table(pa.Table.from_pylist(rows, schema=FIELD_SCHEMA), export / "fields.parquet", row_group_size=2)
        sig = lives.Signals(setup())
        stream = list(sig.records(export, events))
        self.assertEqual([k for k, r in stream], ["ultimates"] + ["respawns"] * 6)
        self.assertEqual(stream[0][1]["event_row_ordinal"], 1)
        self.assertEqual([r["physical_row_ordinal"] for k, r in stream[1:]], [1, 2, 3, 4, 5, 7])
        self.assertEqual([r["status"] == "decoded" for k, r in stream[1:]], [True] + [False]*4 + [True])
        self.assertIsNone(stream[-1][1]["difference"])
        sig.bodies.clear()
        self.assertEqual(list(sig.records(self.tmp(), events)), [])

    def test_null_life_clock_is_input_error(self):
        for change in (dict(time_ms=None), dict(packet_id=None)):
            with self.subTest(change=change):
                export = self.tmp()
                rows = [field_row(group_path="other"), respawn(50, 0, 5), respawn(**change)]
                pq.write_table(pa.Table.from_pylist(rows, schema=FIELD_SCHEMA),
                               export / "fields.parquet", row_group_size=1)
                with self.assert_parquet_error(InputError):
                    stream = lives.Signals(setup()).records(export, [])
                    kind, row = next(stream)
                    self.assertEqual((kind, row["physical_row_ordinal"]), ("respawns", 1))
                    next(stream)
