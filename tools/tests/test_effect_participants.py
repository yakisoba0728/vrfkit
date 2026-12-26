"""Communication evidence at the row preceding a side, score or body change."""
from __future__ import annotations

import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
from effect_participants import Participants
import test_controlled_pawns as f
from test_team_history import modern, put
from test_team_state import BASE, number, role


def participants(scores=(3, 0)):
    pawns = f.prepare()
    people = Participants(pawns.roster, modern().decoder)
    people.teams = modern()
    people.pawns = pawns
    for i, a, k, v in ((33, 24, f.BODY, 44), (34, 44, f.PS, 24)):
        people.roster.observe(i, f.row(a, k, v, i))
    for i, v in enumerate(scores):
        if v is not None:
            put(people.teams, 35 + i, BASE, 20, 120 + i * 4, number(v))
    return people


def request(who=40, *, side="Attacker", score="DoingGreat", at=50, h=None, **changes):
    switches = [["VOBubbleDownMatchState", score], ["VOBubbleDownSide", side]]
    event = dict(character_net_guid=who, switches=switches) | changes
    return (h or participants()).communication(event, f.clock(at), at)


class ParticipantTests(unittest.TestCase):
    def test_body_and_controlled_pawn(self):
        h = participants()
        pc = h.find(40, f.clock(50), 50)
        self.assertEqual(pc["body"]["player_state_net_guid"], 20)
        self.assertIsNone(pc["controlled_pawn"])
        self.assertEqual(pc["assignment"]["team"]["name"], "Red")
        pawn = h.find(60, f.clock(50), 50)
        self.assertEqual(pawn["assignment"], pc["assignment"])
        self.assertEqual(pawn["body"], pc["body"])
        self.assertEqual(pawn["controlled_pawn"]["pawn_net_guid"], 60)
        self.assertIsNone(h.find(60, f.clock(32), 32))
        self.assertIsNone(h.find(0, f.clock(33), 33))
        h.pawns.observe(45, f.row(60, f.OWNER, 0, 45))
        self.assertIsNone(h.find(60, f.clock(50), 50))
        h.roster.observe(50, f.row(20, f.BODY, 0, 50))
        self.assertIsNotNone(h.find(40, f.clock(50), 50))
        self.assertIsNone(h.find(40, f.clock(50), 51))

    def test_score_and_side_only_use_prior_writes(self):
        h = participants()
        put(h.teams, 50, BASE, 20, 124, number(4))
        put(h.teams, 51, BASE, 19, 120, role(2))
        early = request(h=h)
        self.assertIsNone(early["wait"])
        self.assertIsNone(early["specific"])
        self.assertEqual(early["speaker"]["assignment"]["code"], 0)
        evidence = early["switch_comparison"]
        self.assertTrue(evidence["score_direction_agrees"])
        self.assertTrue(evidence["side_agrees"])
        self.assertEqual(evidence["opposing_team"]["name"], "Blue")
        self.assertEqual(evidence["opposing_team"]["rows"]["Wins"], 36)
        self.assertEqual(evidence["wins_difference"], 3)
        self.assertTrue(request(h=h, at=51)["switch_comparison"]["side_agrees"])
        after = request(h=h, at=52)["switch_comparison"]
        self.assertEqual(after["wins_difference"], -1)
        self.assertFalse(after["score_direction_agrees"])
        self.assertFalse(after["side_agrees"])
        corrected = request(h=h, at=52, side="Defender", score="DoingPoorly")["switch_comparison"]
        self.assertTrue(corrected["score_direction_agrees"])
        self.assertTrue(corrected["side_agrees"])
        tied = request(h=participants((4, 4)), score="Tied")["switch_comparison"]
        self.assertTrue(tied["score_direction_agrees"])
        self.assertEqual(tied["wins_difference"], 0)

    def test_no_imputed_score_or_assignment(self):
        for scores in ((None, 3), (3, None), (None, None)):
            value = request(h=participants(scores))["switch_comparison"]
            self.assertIsNone(value["wins_difference"])
            self.assertIsNone(value["score_direction_agrees"])
        h = participants()
        put(h.teams, 44, BASE, 19, 120, role(0))
        self.assertIsNone(request(h=h)["switch_comparison"]["side_agrees"])
        for sw in (None, [["", ""]]):
            self.assertIsNone(request(switches=sw)["switch_comparison"])
        self.assertIsNone(request(at=10)["switch_comparison"])
        self.assertIsNone(request(who=38)["speaker"])
        self.assertIsNone(request(at=21)["switch_comparison"])

    def test_wait_and_specific_team_observations_are_independent(self):
        r = request(who=44, wait_character_net_guid=40, specific_allies=[44, 38])
        self.assertEqual(r["wait"]["participant"]["assignment"]["team"]["name"], "Red")
        self.assertFalse(r["wait"]["same_team"])
        first, other = r["specific"]
        self.assertEqual(first["character_net_guid"], 44)
        self.assertEqual(first["participant"]["assignment"]["team"]["name"], "Blue")
        self.assertTrue(first["same_team"])
        self.assertIsNone(other["same_team"])
        self.assertIsNone(other["participant"])
        missing = request(who=38, wait_character_net_guid=40)
        self.assertIsNone(missing["wait"]["same_team"])
        self.assertIsNotNone(missing["wait"]["participant"])
