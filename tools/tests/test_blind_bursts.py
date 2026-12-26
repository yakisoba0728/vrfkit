"""Cue labels and the observed recipient set are separate evidence."""
from __future__ import annotations

import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
import blind_bursts as bursts
from blind_assets import DECOY, GUIDE
from blind_cue_fixtures import command, roster
from blind_cues import Cues


def entry(index=0, *, relation="enemy", decoy=False, **kw):
    a, asset = (200, DECOY) if decoy else (130, GUIDE)
    return dict(dict(entry_index=index, checkpoint_index=None, invalidated_at=None,
                     time_ms=1007, first_parent_ordinal=100, values=dict(CausingActor=a, StartNetMovementTime=1.2578125),
                     source=dict(causer_net_guid=a), config_path=asset.config[0],
                     participants=dict(relation=relation), effects={"location": (84.5, -16., 8.)}), **kw)


def records(calls, entries, *, valid=True, **changes):
    r = roster()
    tracks = {a: dict(actor_net_guid=a, status="decoded", open_ordinal=op["physical_row_ordinal"],
                      class_path=op["class_path"]) for a, op in r.actors.opens.items()}
    tracks[130].update(changes)
    return list(bursts.compare(tracks, Cues(r, calls), entries, valid=valid))


class Bursts(unittest.TestCase):
    def test_direct_targets_are_distinct_from_the_cue(self):
        guide, decoy = records([command(), command(309)],
                               [entry(), entry(1, relation="ally"), entry(2, relation="self"),
                                entry(3, relation=None), entry(4, decoy=True)])
        self.assertEqual(guide["actor_net_guid"], 130)
        self.assertEqual(guide["cue_row"], 60)
        self.assertTrue(guide["hit_confirm"])
        self.assertEqual(guide["recipients"], dict(enemy=1, ally=1, self=1, other=1))
        self.assertTrue(guide["enemy_agrees"])
        self.assertAlmostEqual(guide["demo_minus_clock_ms"], 1000-4125.9765625)
        self.assertEqual([t["entry_index"] for t in guide["entries"]], [0, 1, 2, 3])
        self.assertEqual(guide["entries"][0]["location_difference_cm"], 5.)
        self.assertIsNone(guide["entries"][0]["movement_tick_difference"])
        self.assertEqual(guide["entries"][0]["delay_ms"], 7)
        self.assertEqual(decoy["actor_net_guid"], 200)
        self.assertIsNone(decoy["hit_confirm"])
        self.assertIsNone(decoy["enemy_agrees"])
        self.assertIsNone(decoy["demo_minus_clock_ms"])
        self.assertEqual(decoy["entries"][0]["movement_tick_difference"], 1)
        self.assertIsNone(decoy["entries"][0]["location_difference_cm"])

    def test_nonhit_is_not_inferred_from_an_empty_population(self):
        for call, entries, agrees in ((command(), [], False), (command(305), [], True),
                                      (command(), [entry(relation=None)], None),
                                      (command(305), [entry(relation=None)], None),
                                      (command(305), [entry(), entry(1, relation=None)], False),
                                      (command(), [entry(), entry(1, relation=None)], True),
                                      (command(), [entry(relation="self")], False),
                                      (command(305), [entry()], False)):
            item = records([call], entries)[0]
            self.assertIs(item["enemy_agrees"], agrees)
        for calls in ([], [command(), command(305)], [command(), command(tag=153)]):
            item = records(calls, [entry()])[0]
            self.assertIsNone(item["hit_confirm"])
            self.assertIsNone(item["enemy_agrees"])
            self.assertIsNone(item["cue_row"])
            self.assertIsNone(item["entries"][0]["delay_ms"])
            self.assertEqual(item["recipients"]["enemy"], 1)

    def test_a_confirmed_controlled_pawn_is_separate_from_a_missing_target(self):
        controlled = entry(participants={"relation": None, "target": {"controlled_pawn": True}})
        unobserved = entry(1, participants={"relation": None, "target": None})
        self.assertTrue(records([command(305)], [controlled])[0]["enemy_agrees"])
        self.assertIsNone(records([command(305)], [controlled, unobserved])[0]["enemy_agrees"])

    def test_identity_and_quality_requirements(self):
        other = [entry(checkpoint_index=0), entry(invalidated_at=123), entry(source=None),
                 entry(source=dict(causer_net_guid=140)), entry(config_path=DECOY.config[0]),
                 entry(values={"CausingActor": 139}), entry(participants=None)]
        item = records([command()], other)[0]
        self.assertEqual(item["entries"], [])
        self.assertIsNone(item["enemy_agrees"])
        for edits in (dict(open_ordinal=42), dict(status="rejected"), dict(valid=False)):
            item = records([command()], [entry()], **edits)[0]
            self.assertIsNone(item["cue_row"])
            self.assertIsNone(item["enemy_agrees"])
        self.assertEqual(records([command()], [entry(checkpoint_index=0)])[0]["entries"], [])
        self.assertFalse(records([command()], [entry(checkpoint_index=0)])[0]["enemy_agrees"])
