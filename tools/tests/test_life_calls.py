"""Game-state resets and resurrections use different identity roles."""
from __future__ import annotations

import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
import life_calls as calls
from life_fixtures import BASE, CNC, EARLY, PREFIX, RAISE, RESET_ARGS, edit, reset, revive, roster
from wire_bits import WireError
from wire_fixtures import packed


class LifeTests(unittest.TestCase):
    def test_pose_and_reciprocal_body(self):
        for a in (66, 300, 17544):
            r = roster(target=a)
            ev = calls.decode(r, reset(target=a))
            self.assertEqual(ev["target"]["player_state_net_guid"], 140)
            self.assertEqual(ev["target"]["character_net_guid"], a)
            self.assertEqual(ev["target"]["spawned_row_ordinal"], 3)
            self.assertEqual(ev["target"]["player_state_row_ordinal"], 4)
            self.assertEqual(ev["target"]["character_open_ordinal"], 4)
            self.assertEqual(ev["target"]["player_state_open_ordinal"], 2)
            self.assertEqual(ev["translation"], (-10., 1.875, 4.))
            self.assertEqual(ev["scale"], (1.,) * 3)
            self.assertEqual(ev["rotation_xyz"], (0., 0., -.5))
            self.assertAlmostEqual(ev["yaw_degrees"], 300.)
        ev = calls.decode(roster(EARLY, reset_handle=31), reset(handle=31, rotation=(0, 0, 1)))
        self.assertEqual(ev["yaw_degrees"], 180.)
        tiny = calls.decode(roster(), reset(rotation=(0., 0., -1e-20)))
        self.assertEqual(tiny["yaw_degrees"], 0.)

    def test_independent_sparse_kills(self):
        for p in (10, 140):
            for a, b in ((None, None), (1, None), (None, 4), (2, 3)):
                ev = calls.decode(roster(), revive(p, left=a, right=b))
                self.assertEqual(ev["target"]["character_net_guid"], 300)
                self.assertEqual(ev["caster"]["character_net_guid"], 80 if p == 10 else 300)
                self.assertEqual(ev["self_revive"], p == 140)
                self.assertEqual(ev["caster_kills"], a)
                self.assertEqual(ev["target_kills"], b)
        r = roster()
        del r.declared[BASE+RAISE][2]
        self.assertEqual(calls.decode(r, revive(left=None))["target_kills"], 1)
        with self.assertRaises(WireError):
            calls.decode(r, revive())

    def test_wire_window_order_build_and_actor(self):
        for call in (reset(), revive()):
            for j in range(len(call)):
                for changed in (dict(bit_count=7), dict(compatible_checksum=11), dict(value_bool=False),
                                dict(actor_net_guid=80), dict(object_net_guid=42), dict(group_path="wrong"),
                                dict(handle=23), dict(channel_index=6), dict(time_ms=2500), dict(packet_id=60)):
                    with self.assertRaises(WireError):
                        calls.decode(roster(), edit(call, j, **changed))
            for missing in ([], call[1:], call[:1], call + call[-1:], [(i + (i > 25), r) for i, r in call],
                            [(25+i, r) for i, (_, r) in enumerate(reversed(call))]):
                with self.assertRaises(WireError):
                    calls.decode(roster(), missing)
        for r, call in ((roster("unknown"), reset()), (roster(EARLY), reset()),
                        (roster(reset_handle=31), reset(handle=31)), (roster(PREFIX+"13.00"), revive())):
            with self.assertRaises(WireError):
                calls.decode(r, call)
        for a, changes in ((40, dict(channel_index=3)), (40, dict(class_path="bad")),
                           (40, dict(time_ms=2401)), (140, dict(packet_id=56)), (300, dict(class_path="device"))):
            r = roster()
            r.actors.opens[a].update(changes)
            for call in (reset(), revive()):
                with self.assertRaises(WireError):
                    calls.decode(r, call)

    def test_call_and_parameter_declarations(self):
        for group, h, call in ((CNC, 33, reset()), (CNC, 19, revive()),
                               (RESET_ARGS, 1, reset()), (BASE+RAISE, 0, revive())):
            for key in (0, 1):
                r = roster()
                name, crc = r.declared[group][h]
                r.declared[group][h] = ("wrong", crc) if key == 0 else (name, crc+1)
                with self.assertRaises(WireError):
                    calls.decode(r, call)
        for t in (0, 301):
            with self.assertRaises(WireError):
                calls.decode(roster(target=t), reset(target=t))

    def test_internally_consistent_calls_from_the_wrong_route(self):
        for wrong in (dict(group_path="impostor"), dict(object_net_guid=20), dict(handle=34)):
            r = roster()
            r.declared["impostor"] = r.declared[CNC].copy()
            call = [(i, dict(row, **wrong)) for i, row in reset()]
            with self.assertRaises(WireError):
                calls.decode(r, call)
        r = roster()
        r.actors.opens[141] = dict(r.actors.opens.pop(140), actor_net_guid=141)
        r.states = {10, 141}
        r.history[141, "SpawnedCharacter"] = r.history.pop((140, "SpawnedCharacter"))
        r.history[300, "PlayerState"].append((9, 40, 16, 141))
        with self.assertRaises(WireError):
            calls.decode(r, revive(target=141))

    def test_reject_stale_ambiguous_or_unilateral_player_links(self):
        for key, update in (((140, "SpawnedCharacter"), (24, 33, 12, 0)),
                            ((140, "SpawnedCharacter"), (24, 2401, 12, 300)),
                            ((300, "PlayerState"), (24, 33, 12, 10)),
                            ((10, "SpawnedCharacter"), (24, 33, 12, 300))):
            r = roster()
            r.history[key].append(update)
            for call in (reset(), revive()):
                with self.assertRaises(WireError):
                    calls.decode(r, call)
        for call in (reset(first=4), revive(first=3), revive(source=80), revive(target=0)):
            with self.assertRaises(WireError):
                calls.decode(roster(), call)

    def test_values_padding_and_typed_conflicts(self):
        for call in (reset(scale=(1., .9, 1.)), reset(rotation=(0., 0., -1.01)),
                     reset(rotation=(0., 1., 0.)), reset(rotation=(.001, 0., 0.)),
                     reset(rotation=(0., 0., float("nan"))),
                     edit(reset(), 0, raw_bits=b"\x59\x05\x00", bit_count=24),
                     edit(reset(), 2, value_str="(0,0,0)"), edit(reset(), 1, value_str=None),
                     edit(revive(), 3, value_i64=2), revive(left=-1), revive(right=0),
                     edit(revive(), 1, value_i64=None), edit(revive(), 1, value_i64=80),
                     edit(revive(), 0, raw_bits=packed(140), bit_count=16)):
            with self.assertRaises(WireError):
                calls.decode(roster(), call)

    def test_reset_character_accepts_only_exact_typed_reference(self):
        for a in (66, 300, 17544):
            r = roster(target=a)
            self.assertEqual(calls.decode(r, edit(reset(target=a), 0, value_i64=a)),
                             calls.decode(r, reset(target=a)))
        for changed in (dict(value_i64=301), dict(value_i64=True), dict(value_i64="300"),
                        dict(value_i64=300.), dict(value_bool=True), dict(value_bool=False),
                        dict(value_i64=300, value_bool=True), dict(value_i64=300, value_f64=300.),
                        dict(value_i64=300, value_str="300"),
                        dict(value_i64=300, compatible_checksum=11),
                        dict(value_i64=300, raw_bits=packed(140)),
                        dict(value_i64=300, bit_count=24)):
            with self.assertRaises(WireError):
                calls.decode(roster(), edit(reset(), 0, **changed))
        r = roster()
        r.declared[RESET_ARGS][0] = ("ShooterCharacter", 3160740818)
        with self.assertRaises(WireError):
            calls.decode(r, edit(reset(), 0, value_i64=300))
        for wrong in (dict(group_path="impostor"), dict(object_net_guid=20), dict(handle=34)):
            r = roster()
            r.declared["impostor"] = r.declared[CNC].copy()
            call = [(i, dict(row, **wrong)) for i, row in edit(reset(), 0, value_i64=300)]
            with self.assertRaises(WireError):
                calls.decode(r, call)
