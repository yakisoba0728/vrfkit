"""Retain the source of every counter and sticky regional flag."""
from __future__ import annotations

import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
from test_combat_reports import decode, fixture
from combat_reports import Patch, Write
import combat_history as history


def observe(s, *, ordinal=150, subject_actor=40, obj=42, **opts):
    src = fixture(parent_actor=subject_actor, obj=obj, **opts)
    patch = decode(src, late=opts.get("late", False), start=ordinal - len(src) + 1)
    return s.apply(src[-1], patch)


def member(rows):
    return rows[0]["interactions"][0]


class CounterTests(unittest.TestCase):
    def test_count_increments_and_flag_provenance_on_both_paths(self):
        for taken in (True, False):
            for late in (True, False):
                s = history.History()
                opts = dict(taken=taken, late=late)
                event = member(observe(s, **opts))
                side = "received" if taken else "dealt"
                self.assertEqual(event["participant"]["player_state_net_guid"], 90)
                self.assertEqual(event[side]["basis"], "first")
                self.assertEqual((event[side]["hit_change"], event[side]["damage_change"]), (1, 50.))
                initial = event["regions"][0]
                self.assertEqual(initial["side"], side)
                self.assertEqual(initial["damage_type_net_guid"], 115)
                self.assertEqual(initial["damage_icon_net_guid"], 141 if late else None)
                self.assertEqual(initial["region"], 1)
                self.assertEqual(initial["destroyed_armor_net_guid"], 0)
                self.assertTrue(initial["wall_after"])
                self.assertIsNone(initial["wall_before"])
                self.assertFalse(initial["kill_change"])
                nxt = observe(s, ordinal=250, **opts, patch=True, hits=4, pts=126.5, wall=False, killed=True)
                changed = member(nxt)
                self.assertEqual(changed[side]["hit_change"], 3)
                self.assertEqual(changed[side]["damage_change"], 76.5)
                self.assertTrue(changed[side]["kill_change"])
                # The fixture also sent the opposite, explicitly false kill flag.
                opposite = changed["dealt" if taken else "received"]
                self.assertFalse(opposite["kill_after"])
                self.assertEqual(opposite["basis"], "flag_only")
                self.assertIsNone(opposite["damage_change"])
                part, = changed["regions"]
                self.assertEqual(part["basis"], "prior")
                self.assertEqual((part["hits"], part["damage"]), (4, 126.5))
                self.assertEqual((part["previous_hits"], part["previous_damage"]), (1, 50.))
                self.assertIsNone(initial["previous_damage"])
                self.assertEqual((part["hit_change"], part["damage_change"]), (3, 76.5))
                self.assertEqual(part["region"], initial["region"])
                self.assertEqual(part["wall_row_ordinal"], initial["wall_row_ordinal"])
                self.assertTrue(part["wall_before"] and part["wall_after"])
                self.assertEqual(part["damage_type_net_guid"], 115)
                self.assertEqual(part["damage_icon_net_guid"], 141 if late else None)
                self.assertEqual(part["destroyed_armor_net_guid"], 0)
                self.assertEqual(part["damage_type_row_ordinal"], initial["damage_type_row_ordinal"])
                self.assertGreater(part["damage_row_ordinal"], initial["damage_row_ordinal"])
                self.assertEqual(part["previous_hits_row_ordinal"], initial["hits_row_ordinal"])
                self.assertTrue(part["kill_change"])
                self.assertIsNone(changed["assist"])
                self.assertEqual(nxt[0]["round_number"], 1)
                if taken:
                    self.assertTrue(nxt[0]["died"])
                    self.assertEqual(nxt[0]["death_location"], (5.125, -8., 0.))

    def test_an_assist_is_a_write_and_not_the_held_value(self):
        s = history.History()
        base = member(observe(s))
        self.assertEqual(base["assist"]["type"], 0)
        self.assertEqual(base["assist"]["killer_player_state_net_guid"], 0)
        update = member(observe(s, ordinal=230, patch=True, assist=14, hits=2, pts=94., wall=False))
        self.assertEqual(update["participant"], base["participant"])
        self.assertEqual(update["assist"]["type"], 14)
        self.assertEqual(update["assist"]["killer_player_state_net_guid"], 30)
        self.assertTrue(update["assist"]["adjacent_writes"])
        self.assertIsNone(member(observe(s, ordinal=260, patch=True, hits=3, pts=101.))["assist"])

    def test_shrink_component_isolation_and_rejection_barriers(self):
        for reset in ("clear", "shrink", "other", "different_participant", "rejected"):
            s = history.History()
            observe(s, participant=1)
            first = dict(actor_net_guid=40, object_net_guid=42)
            if reset == "clear":
                self.assertFalse(s.apply(first, Patch(0, {})))
            if reset == "shrink":
                observe(s, participant=0)
            if reset == "rejected":
                s.reject(first)
            result = member(observe(s, ordinal=210, patch=True, hits=5, pts=111.,
                                    participant=0 if reset == "different_participant" else 1,
                                    obj=44 if reset == "other" else 42))
            with self.subTest(reason=reset):
                self.assertIsNone(result["participant"])
                self.assertEqual(result["dealt"]["basis"], "unknown")
                self.assertIsNone(result["dealt"]["hit_change"])
                part, = result["regions"]
                self.assertIsNone(part["damage_change"])
                self.assertIsNone(part["damage_type_net_guid"])
                self.assertIsNone(part["region"])

    def test_flag_without_damage_and_decreasing_counters_survive(self):
        s = history.History()
        observe(s)
        body = dict(actor_net_guid=40, object_net_guid=42)
        part = Patch(1, {0: {22: Write(211, True)}})
        tree = Patch(1, {0: {4: Patch(1, {0: {10: part}})}})
        mark = member(s.apply(body, tree))
        self.assertIsNone(mark["dealt"]["damage_change"])
        self.assertIsNone(mark["dealt"]["hit_change"])
        self.assertEqual(mark["dealt"]["basis"], "flag_only")
        self.assertTrue(mark["dealt"]["kill_change"])
        self.assertFalse(mark["regions"])
        nxt = member(observe(s, ordinal=240, patch=True, hits=0, pts=22., killed=True))
        self.assertFalse(nxt["dealt"]["kill_change"])
        self.assertEqual(nxt["dealt"]["hit_change"], -1)
        self.assertEqual(nxt["regions"][0]["damage_change"], -28.)
        self.assertEqual(nxt["regions"][0]["basis"], "decreased")

    def test_missing_identity_does_not_inherit_a_different_participant(self):
        s = history.History()
        observe(s)
        peer = Patch(1, {0: {11: Write(181, None), 23: Write(182, 1)}})
        item = Patch(1, {0: {4: Patch(1, {0: {10: peer}})}})
        r = member(s.apply(dict(actor_net_guid=40, object_net_guid=42), item))
        self.assertIsNone(r["participant"])
        self.assertFalse(r["assist"]["adjacent_writes"])
        self.assertIsNone(r["assist"]["killer_player_state_net_guid"])
        self.assertIsNone(member(observe(s, ordinal=220, patch=True, wall=False))["dealt"]["hit_change"])

    def test_a_renamed_identity_row_is_still_the_same_participant(self):
        s = history.History()
        first = member(observe(s))
        state = first["participant"]["player_state_net_guid"]
        resent = {11: Write(181, {"player_state_net_guid": state, "identity_row_ordinal": 999}),
                  18: Write(182, 80.), 19: Write(183, 2)}
        tree = Patch(1, {0: {4: Patch(1, {0: {10: Patch(1, {0: resent})}})}})
        dealt = member(s.apply(dict(actor_net_guid=40, object_net_guid=42), tree))["dealt"]
        self.assertEqual((dealt["basis"], dealt["damage_change"], dealt["hit_change"]), ("prior", 30., 1))

    def test_replaced_damage_type_or_region_never_inherits_an_old_breakdown(self):
        for replaced in (35, 45):
            s = history.History()
            observe(s)
            item = {46: Write(303, 12), 47: Write(304, 13.)}
            if replaced == 45:
                item[45] = Write(302, 2)
            damage = {44: Patch(1, {0: item})}
            if replaced == 35:
                damage[35] = Write(301, 119)
            peer = {26: Patch(1, {0: damage})}
            patch = Patch(1, {0: {4: Patch(1, {0: {10: Patch(1, {0: peer})}})}})
            view = member(s.apply(dict(actor_net_guid=40, object_net_guid=42), patch))
            region, = view["regions"]
            self.assertIsNone(region["wall_before"])
            self.assertIsNone(region["wall_after"])
            self.assertIsNone(region["previous_hits_row_ordinal"])
            self.assertIsNone(view["dealt"])
