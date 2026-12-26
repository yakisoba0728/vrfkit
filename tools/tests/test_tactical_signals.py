"""Strict declarations, clocks, complete arrays and time-specific actor evidence."""
from __future__ import annotations

from copy import deepcopy
import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
import tactical_fixtures as f
from combat_actors import Roster
from movement_evidence import Actors
import tactical_signals as wire
from wire_bits import InputError, WireError
from wire_fixtures import array, packed


def roster():
    return Roster(f.BUILD, deepcopy(f.GROUPS), {32: ("PlayerScoreComponent", 30)},
                  Actors([f.actor(a) for a in f.CLASSES]))


def read(rows, source=None):
    return wire.decode(source or roster(), list(enumerate(rows, 42)))


class SignalTests(unittest.TestCase):
    def test_declaration_types_independently_reproduce_member_checksums(self):
        from check_checksum_types import compatible_checksum as checksum

        self.assertEqual(checksum("TeamsOnMatchPoint", "int32", parent=3749552011), 3383395063)
        for name, kind, expected in (("NewRoundNumber", "int32", 4009389030),
                                     ("PlayerScoreComponent", "UPlayerScoreComponent*", 2775027286),
                                     ("Score", "int32", 2734335126),
                                     ("bUltimateActive", "bool", 451234599),
                                     ("CallingCharacter", "AShooterCharacter*", 2073560626),
                                     ("KillerCharacter", "AShooterCharacter*", 2200017198),
                                     ("KilledCharacter", "AShooterCharacter*", 2683740638),
                                     ("MultikillLevel", "int32", 3473214547),
                                     ("ClutchPlayer", "AShooterPlayerState*", 829915424),
                                     ("bShouldDisplayCeremony", "bool", 2636440541)):
            self.assertEqual(checksum(name, kind), expected, name)

    def test_sighting_list_keeps_two_independent_source_ordinals_per_actor(self):
        record = read(f.alarm(targets=(20, 80)))
        self.assertEqual(record["first_row_ordinal"], 42)
        self.assertEqual((record["last_row_ordinal"], record["caller_net_guid"]), (47, 80))
        self.assertEqual(record["sightings"], [
            {"character_net_guid": 20, "character_row_ordinal": 42, "position_row_ordinal": 43,
             "position": (1., -2., 3.)},
            {"character_net_guid": 80, "character_row_ordinal": 44, "position_row_ordinal": 45,
             "position": (1., -2., 3.)}])

    def test_absent_empty_and_repeated_sightings(self):
        self.assertIsNone(read(f.alarm(targets=None))["sightings"])
        self.assertEqual(read(f.alarm(targets=()))["sightings"], [])
        for targets in ((20, 20), (30,), (110,)):
            with self.subTest(targets=targets), self.assertRaises(WireError):
                read(f.alarm(targets=targets))

    def test_projections_must_repeat_exactly_the_contents_of_the_array(self):
        changes = ((0, {"raw_bits": packed(80), "value_i64": 80}), (0, {"value_i64": 80}),
                   (0, {"value_i64": 20.}), (1, {"field_name": "CharacterPosition"}),
                   (1, {"compatible_checksum": 123}), (1, {"value_str": "(1,-2,-3)"}),
                   (1, {"time_ms": 5001}), (1, {"packet_id": 499}), (1, {"value_bool": False}),
                   (2, {"compatible_checksum": 0}), (2, {"value_str": "[]"}),
                   (3, {"actor_net_guid": 20}), (3, {"object_net_guid": 20}))
        for index, edit in changes:
            rows = f.alarm()
            rows[index].update(edit)
            with self.subTest(index=index, edit=edit), self.assertRaises(WireError):
                read(rows)

    def test_a_nonfinite_axis_and_a_changed_zero_sign_are_rejected(self):
        for axis in (float("nan"), float("inf"), -float("inf"), -0.):
            rows = f.alarm(point=(0., 0., axis))
            if not axis:
                rows[1]["value_str"] = "(0,0,0)"
            with self.subTest(axis=axis), self.assertRaises(WireError):
                read(rows)

    def test_every_subset_except_the_optional_complete_array_fails(self):
        alarm = f.alarm()
        for mask in range(15):
            if mask == 8 or not mask:
                continue
            rows = [r for i, r in enumerate(alarm) if mask & (1 << i)]
            with self.subTest(mask=mask), self.assertRaises(WireError):
                read(rows)

    def test_member_names_suffixes_and_checksums_are_all_checked(self):
        for h, bad in ((0, ("Other", 3592556648)), (1, ("SpottedCharacter", 2283422916)),
                       (1, ("SpottedCharacter_2_" + "g" * 32, 2283422916)),
                       (2, ("CharacterPosition_5_" + "B" * 32, 7)), (4, ("Other", 2073560626))):
            source = roster()
            source.declared[f.ALARM_PATH][h] = bad
            with self.subTest(handle=h), self.assertRaises(WireError):
                read(f.alarm(), source)

    def test_killer_is_the_sending_body_or_a_separately_marked_controlled_actor(self):
        hit = read(f.notification(level=3))
        self.assertEqual((hit["killer_net_guid"], hit["killed_net_guid"], hit["multikill_level"]), (20, 80, 3))
        self.assertFalse(hit["controlled_pawn"])
        proxy = read(f.notification(killer=110, level=None))
        self.assertEqual(proxy["killer_net_guid"], 110)
        self.assertTrue(proxy["controlled_pawn"])
        self.assertIsNone(proxy["multikill_level"])
        for change in (dict(raw_bits=packed(80), value_i64=80), dict(handle=11), dict(channel_index=99)):
            rows = f.notification()
            rows[0].update(change)
            with self.subTest(change=change), self.assertRaises(WireError):
                read(rows)

    def test_numeric_codes_are_distinct_from_absent_parameters(self):
        record = read(f.transition(7, 0, (1, 2)))
        self.assertEqual((record["new_round_number"], record["type_code"],
                          record["teams_on_match_point"]), (7, 0, [1, 2]))
        empty = read(f.transition(9, None, None))
        self.assertIsNone(empty["type_code"])
        self.assertIsNone(empty["teams_on_match_point"])
        self.assertEqual(read([f.phase(4)])["value"], 4)
        self.assertEqual(read(f.transition(7, 2, ()))["teams_on_match_point"], [])

    def test_wrong_bit_width_nonzero_padding_or_missing_member_is_rejected(self):
        rows = f.transition()
        for edit in ({"bit_count": 2}, {"raw_bits": b"\x82"}, {"value_i64": 2}):
            with self.subTest(edit=edit), self.assertRaises(WireError):
                read([rows[0], dict(rows[1], **edit), rows[2]])
        for x in ([], [(3, 16, b"\x02\0")], [(4, 32, b"\0" * 4)]):
            raw, width = array([(0, x)])
            with self.subTest(x=x), self.assertRaises(WireError):
                read([*rows[:2], dict(rows[2], raw_bits=raw, bit_count=width)])
        source = roster()
        del source.declared[f.SCRIPT + f.END][3]
        with self.assertRaises(WireError):
            read(rows, source)

    def test_a_component_cannot_be_its_own_owner(self):
        source = roster()
        source.registry[30] = ("PlayerScoreComponent", 30)
        for row in (dict(f.score(270), object_net_guid=30),
                    dict(f.component(), raw_bits=f.packed(30), value_i64=30)):
            with self.subTest(name=row["field_name"]), self.assertRaisesRegex(WireError, "score_owner"):
                read([row], source)

    def test_score_reference_requires_the_exact_component_and_owner(self):
        self.assertEqual(read([f.component()])["component_net_guid"], 32)
        self.assertEqual(read([f.score(270)])["value"], 270)
        for edit in ({"object_net_guid": None}, {"actor_net_guid": 90, "channel_index": 45},
                     {"value_i64": 271}, {"value_i64": None}, {"value_f64": 270.}):
            with self.subTest(edit=edit), self.assertRaises(WireError):
                read([dict(f.score(270), **edit)])
        for bad in (("Other", 30), ("PlayerScoreComponent", 90)):
            source = roster()
            source.registry[32] = bad
            with self.assertRaises(WireError):
                read([f.component()], source)
        with self.assertRaises(WireError):
            read([f.score(-1)])

    def test_ceremony_actor_player_and_display_flag_are_independent(self):
        flag, player, chosen = f.clutch()
        self.assertIs(read([flag])["value"], True)
        self.assertEqual(read([player])["value"], 30)
        self.assertEqual(read([chosen])["ceremony"], "ClutchCeremony_C")
        self.assertEqual(read([f.clutch(0)[1]])["value"], 0)
        with self.assertRaises(WireError):
            read([f.clutch(20)[1]])
        with self.assertRaises(WireError):
            read([dict(chosen, raw_bits=packed(20), bit_count=8, value_i64=20)])

    def test_ties_split_at_serialized_heads_and_callers(self):
        blocks = [f.alarm(), f.alarm(targets=None), f.alarm(), f.notification(), f.notification(level=None),
                  [f.phase(2)], [f.phase(3)], f.transition(), f.transition(), [f.score(20)], [f.score(30)]]
        rows = [r for group in blocks for r in group]
        self.assertEqual([[r for _, r in group] for group in wire.calls(enumerate(rows))], blocks)
        broken = list(enumerate(f.alarm()))
        broken[1] = 55, broken[1][1]
        self.assertEqual(len(list(wire.calls(broken))), 3)
        with self.assertRaises(WireError):
            wire.decode(roster(), broken)

    def test_bad_clocks_and_non_integer_keys_cannot_join_a_timeline(self):
        for key in ("time_ms", "actor_net_guid", "packet_id", "channel_index", "handle",
                    "compatible_checksum", "object_net_guid", "bit_count"):
            row = f.score(25)
            row[key] = float(row[key])
            with self.subTest(key=key), self.assertRaises(InputError):
                read([row])

    def test_bad_route_or_build_never_uses_a_familiar_parameter(self):
        for call in (f.alarm(), f.notification(), f.transition(), [f.phase(4)]):
            source = roster()
            first = call[0]
            del source.declared[first["group_path"]][first["handle"]]
            with self.subTest(call=first["field_name"]), self.assertRaises(WireError):
                read(call, source)
            source = roster()
            source.build += "-other"
            with self.assertRaises(WireError):
                read(call, source)


if __name__ == "__main__":
    unittest.main()
