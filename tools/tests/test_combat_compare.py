"""Pair both report views to ordered damage invocations without a time tolerance."""
from __future__ import annotations

import unittest

import support  # Puts tools/ on sys.path.
from test_combat_history import observe
import combat_history as history
import combat_compare as compare


def hit(index, *, time=100, source=30, target=90, dealt=50., taken=50., region=1, killed=False,
        kind=115, wall=True):
    data = {"DamageDealt": dealt, "DamageTaken": taken, "RegionalDamage": region, "DamageType": kind,
            "bDamageKilledTarget": killed, "DamagerPlayerState": source, "bIsWallPenetration": wall}
    return dict(first_row_ordinal=index, time_ms=time, parameters=data,
                victim={"player_state_net_guid": target} if target else None)


def report(taken, *, time=100, first=150, source=30, target=90, stream=None, **kwargs):
    src = stream or history.History()
    views = observe(src, taken=taken, ordinal=first, **kwargs)
    participant = source if taken else target
    for view in views:
        for entry in view["interactions"]:
            entry["participant"] = {"player_state_net_guid": participant} if participant else None
    return dict(reporter={"player_state_net_guid": target if taken else source},
                parent_row_ordinal=first, time_ms=time, views=views)


class ComparisonTests(unittest.TestCase):
    def test_multiple_hits_to_one_region_delta_both_directions(self):
        evidence = compare.Reports()
        a = report(False, pts=95., hits=2, killed=True)
        b = report(True, pts=95., hits=2, killed=True, first=160)
        evidence.add(a)
        evidence.add(b)
        records = [hit(74), hit(89, dealt=45., taken=11., killed=True, wall=False)]
        combined, regional = list(evidence.groups(records))
        self.assertIsNone(combined["region"])
        self.assertIsNone(combined["damage_type_net_guid"])
        self.assertEqual((regional["region"], regional["damage_type_net_guid"]), (1, 115))
        self.assertEqual(regional["source_player_state_net_guid"], 30)
        self.assertEqual(regional["target_player_state_net_guid"], 90)
        self.assertEqual(regional["damage_row_ordinals"], [74, 89])
        self.assertEqual(regional["damage_dealt"], 95.)
        self.assertEqual(regional["damage_taken"], 61.)
        self.assertTrue(regional["any_wall_penetration"])
        self.assertTrue(regional["killed"])
        for bucket in (combined, regional):
            self.assertTrue(bucket["mirrored"])
            for side, ptr in (("dealt", 150), ("received", 160)):
                stats = bucket[side]
                self.assertEqual(stats["report_row_ordinals"], [ptr])
                self.assertEqual((stats["hit_change"], stats["damage_change"]), (2, 95.))
                self.assertTrue(stats["hit_count_agrees"])
                self.assertTrue(stats["dealt_agrees"])
                self.assertFalse(stats["taken_agrees"])
                self.assertTrue(stats["kill_agrees"])
                self.assertEqual(stats["plus_2s_report_row_ordinals"], [])
        self.assertTrue(regional["dealt"]["wall_agrees"])
        self.assertIsNone(combined["dealt"]["wall_agrees"])

    def test_distinct_roles_region_and_type_and_shifted_control(self):
        e = compare.Reports()
        e.add(report(False, time=2100))
        e.add(report(True, time=100, source=32, first=280))
        e.add(report(False, time=100, target=92, first=380))
        e.add(report(False, time=100, first=480))
        data = [hit(5, kind=117), hit(6, region=3), hit(7, source=0), hit(8, target=None)]
        results = list(e.groups(data))
        matches = [r for r in results if r["damage_row_ordinals"]]
        self.assertEqual(len(matches), 3)
        all_hits, *regions = matches
        self.assertEqual(all_hits["damage_row_ordinals"], [5, 6])
        self.assertIsNone(all_hits["received"]["dealt_agrees"])
        self.assertFalse(all_hits["dealt"]["hit_count_agrees"])
        self.assertFalse(all_hits["dealt"]["dealt_agrees"])
        self.assertEqual(all_hits["dealt"]["plus_2s_report_row_ordinals"], [150])
        for region in regions:
            self.assertFalse(region["dealt"]["report_row_ordinals"])
            self.assertFalse(region["received"]["report_row_ordinals"])
            self.assertIsNone(region["mirrored"])
        self.assertTrue(any(not r["damage_row_ordinals"] and r["dealt"]["report_row_ordinals"] == [380]
                            for r in results))

    def test_sticky_wall_does_not_change_a_later_nonwall_hit(self):
        s, e = history.History(), compare.Reports()
        e.add(report(False, stream=s, wall=True))
        e.add(report(False, stream=s, wall=False, first=250, time=200, patch=True, hits=2, pts=80.))
        update = next(r for r in e.groups([hit(201, time=200, dealt=30., taken=30., wall=False)])
                      if r["time_ms"] == 200 and r["region"] == 1)
        self.assertFalse(update["any_wall_penetration"])
        self.assertTrue(update["dealt"]["wall_agrees"])
        self.assertEqual(update["dealt"]["damage_change"], 30.)
        self.assertTrue(update["dealt"]["dealt_agrees"])

    def test_float32_cumulative_rounding_and_separate_report_writes(self):
        s, e = history.History(), compare.Reports()
        e.add(report(False, stream=s, wall=True, pts=128.))
        e.add(report(False, stream=s, patch=True, first=250, time=200, hits=2, pts=128.100006103515625))
        records = [hit(201, time=200, dealt=0.10000000149011612, taken=.11)]
        bucket = next(r for r in e.groups(records) if r["time_ms"] == 200)
        self.assertNotEqual(bucket["dealt"]["damage_change"], records[0]["parameters"]["DamageDealt"])
        self.assertTrue(bucket["dealt"]["dealt_agrees"])
        self.assertFalse(bucket["dealt"]["taken_agrees"])
        e.add(report(False, first=350, time=200, pts=35.))
        combined = next(r for r in e.groups(records) if r["time_ms"] == 200)
        self.assertEqual(combined["dealt"]["report_row_ordinals"], [250, 350])
        self.assertIsNone(combined["dealt"]["dealt_agrees"])
        self.assertFalse(combined["dealt"]["hit_count_agrees"])

    def test_errors_are_visible_and_missing_evidence_is_null(self):
        e = compare.Reports()
        e.add(report(False, wall=False, pts=31., killed=True))
        e.add(report(True, wall=True, pts=32., first=160))
        top, region = e.groups([hit(70)])
        self.assertFalse(top["mirrored"])
        self.assertFalse(top["dealt"]["kill_agrees"])
        self.assertFalse(region["dealt"]["wall_agrees"])
        empty, piece = compare.Reports().groups([hit(99)])
        for key in ("dealt", "received"):
            for name in ("hit_change", "damage_change", "hit_count_agrees", "kill_agrees", "wall_agrees",
                         "dealt_agrees", "taken_agrees"):
                self.assertIsNone(empty[key][name])
                self.assertIsNone(piece[key][name])

    def test_assists_do_not_filter_disagreement_or_use_an_unrelated_victim(self):
        e = compare.Reports()
        e.add(report(False, source=200, assist=14))
        e.add(report(False, source=200, target=94, assist=6, first=170))
        e.add(report(False, source=200, target=90, assist=6, first=180, time=2100))
        e.add(report(False, source=202, assist=6, first=190))
        links = e.assists(100, 200, 90, 30)
        self.assertEqual(len(links), 1)
        self.assertEqual(links[0]["type"], 14)
        self.assertEqual(links[0]["parent_row_ordinal"], 150)
        self.assertEqual(e.assists(100, 200, 90, 32), [])
        self.assertEqual(e.assists(2100, 200, 90, 30)[0]["type"], 6)
