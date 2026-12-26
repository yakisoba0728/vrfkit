"""Synthetic independent witness disagreements stay visible to analysts."""
from __future__ import annotations

from copy import deepcopy
import unittest

from support import TempDirTestCase
import tactical_export as source
import extract_engagements as tool
import match_report
import tactical_signals as wire


class EvidenceTests(TempDirTestCase):
    def setUp(self):
        self.match = tool.Match(source.fixture(self.tmp()))
        self.hit, = self.match.combat.hits
        self.links = self.match.combat.links_by_hit[self.hit["first_row_ordinal"]]

    def read(self):
        data = tool.Analysis(self.match)
        contact, = data.rows["contacts"]
        return contact, data.counts

    def test_equal_damage_and_event_ticks_do_not_resolve_a_shared_event(self):
        second = dict(self.hit, first_row_ordinal=300, last_row_ordinal=353)
        self.match.combat.hits.append(second)
        self.match.combat.links_by_hit[300] = deepcopy(self.links)
        data = tool.Analysis(self.match)
        for contact in data.rows["contacts"]:
            self.assertIsNone(contact["death_ms"])
            self.assertEqual(contact["event_row_ordinals"], [2])
            self.assertIsNone(contact["multikill_level"])
            self.assertIsNone(contact["notified_killer_in_sightings"])
        for kind in ("notification", "alarm", "death_event"):
            self.assertEqual(data.counts["ambiguous_" + kind], 2)
            self.assertEqual(data.counts["unlinked_" + kind + "s"], 1)

    def test_controlled_notification_and_mismatched_credit_are_distinct(self):
        call, = self.match.signals[wire.KILL]
        call["killer_net_guid"] = 110
        contact, counts = self.read()
        self.assertIs(contact["notification_body_agrees"], False)
        self.assertIs(contact["notified_killer_in_sightings"], False)
        self.assertEqual(counts["notification_credit_disagreements"], 1)
        call["controlled_pawn"] = True
        contact, counts = self.read()
        self.assertEqual(contact["killer"], 30)
        self.assertIsNone(contact["notification_body_agrees"])
        self.assertEqual(counts["notification_unknown_credit"], 1)
        self.assertEqual(counts["controlled_notifications"], 1)

    def test_absent_list_and_present_empty_list_differ(self):
        call, = self.match.signals[wire.ALARM]
        for spots, expected in ((None, None), ([], False)):
            call["sightings"] = spots
            contact, counts = self.read()
            self.assertIs(contact["notified_killer_in_sightings"], expected)
            self.assertEqual(counts["unknown_sighting_list"], int(expected is None))

    def test_explicit_kill_credit_differs_from_damager_and_no_team_is_inferred(self):
        self.links["credit_player_state_net_guid"] = 200
        contact, counts = self.read()
        self.assertEqual((contact["damager"], contact["killer"]), (30, 200))
        self.assertIs(contact["enemy_damage"], True)
        self.assertIsNone(contact["enemy_kill"])
        self.assertEqual((counts["unknown_killer_team"], counts["unresolved_openings"]), (1, 1))
        self.assertEqual((counts["first_contacts"], counts["opening_kills"]), (1, 0))
        self.links["credit_player_state_net_guid"] = 90
        contact, counts = self.read()
        self.assertIs(contact["enemy_kill"], False)
        self.assertEqual(counts["self_kills"], 1)

    def test_only_exact_tag_and_unique_type_agreement_accrue_assists(self):
        assist = self.links["assists"][0]
        for tag, key in (("Assist.Smoke", "smoke"), ("Assist.Blind", "blind"), ("Assist.Other", "other_tagged")):
            assist["tag_name"] = tag
            data = tool.Analysis(self.match)
            self.assertEqual(data.counts[f"confirmed_{key}_assists"], 1)
            players = match_report.summarize(data)[0]["players"]
            self.assertEqual(players[2]["confirmed_assists"], 1)
            self.assertEqual(players[2]["blind_assists"], int(key == "blind"))
            self.assertEqual(players[2]["smoke_assists"], int(key == "smoke"))
        assist["report_type_agrees"] = False
        contact, counts = self.read()
        self.assertIs(contact["assists"][0]["confirmed"], False)
        self.assertEqual(counts["assist_type_disagreements"], 1)
        assist.update(report_type_agrees=None, reports=assist["reports"] * 2)
        self.assertEqual(self.read()[1]["ambiguous_assist_reports"], 1)

    def test_no_impact_or_wall_parameter_and_a_plant_time_tie_remain_unknown(self):
        del self.hit["parameters"]["DamageImpactLocation"]
        del self.hit["parameters"]["bIsWallPenetration"]
        self.match.rounds[0]["plant_ms"] = 94
        hit, counts = self.read()
        self.assertIsNone(hit["post_plant"])
        self.assertIsNone(hit["wall_penetration"])
        self.assertIsNone(hit["origin_to_impact"])
        self.assertEqual((counts["unknown_wall_parameter"], counts["death_at_plant"]), (1, 1))

    def test_a_non_body_or_nonfatal_call_cannot_consume_death_evidence(self):
        self.hit["parameters"]["bDamageKilledTarget"] = False
        contact, counts = self.read()
        self.assertNotIn("assists", contact)
        self.assertEqual(counts["unlinked_death_events"], 1)
        self.hit["victim"] = None
        data = tool.Analysis(self.match)
        self.assertEqual((data.rows["contacts"], data.counts["non_body_damage"]), ([], 1))
        self.assertEqual(data.counts["unlinked_notifications"], 1)
        self.assertEqual(data.counts["unlinked_alarms"], 1)
        self.assertTrue(data.rows["rounds"][0]["unlinked_live_death"])

    def test_death_before_buy_end_excludes_a_later_live_damage_call(self):
        self.match.rounds[0]["buy_end_ms"] = 95
        contact, counts = self.read()
        self.assertIs(contact["live_kill"], False)
        self.assertIs(contact["live_damage"], True)
        self.assertEqual((counts["outside_live"], counts["first_contacts"], counts["opening_kills"]), (1, 1, 0))


if __name__ == "__main__":
    unittest.main()
