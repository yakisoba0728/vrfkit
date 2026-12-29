"""Tactical conclusions require independent phase, event, roster and damage clocks."""
from collections import Counter
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from tests.support.evidence import export
from tests.support.isolated import invoke, read_stream, receipt
from tests.support.tactics import participant, participants_export, tactical_export
from vrfkit_tools.extract import engagements, round_participants, write_view
from vrfkit_tools.parquet import Export
from vrfkit_tools.parquet.tactical_rounds import trades


class TacticsTests(unittest.TestCase):
    def setUp(self):
        folder = TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name) / "source"

    def report(self, **kwargs):
        return engagements.build(Export.open(tactical_export(self.root, **kwargs)))

    def test_engagement_reader_in_isolation(self):
        target = invoke("engagements", tactical_export(self.root))
        info = receipt(target)
        self.assertEqual(info["trade_window_ms"], 5000)
        self.assertEqual(info["ultimate_window_ms"], 100)
        self.assertEqual(info["source_counts"]["sightings"], 1)
        self.assertEqual(info["participant_counts"]["penalty_references"], 1)
        self.assertEqual(info["counts"]["enemy_kills"], 1)
        contact, = read_stream(target, "contacts")
        self.assertTrue(contact["notification_body_agrees"])
        self.assertTrue(contact["notified_killer_in_sightings"])
        self.assertTrue(contact["live_kill"])
        self.assertTrue(contact["post_plant"])
        record, = read_stream(target, "rounds")
        self.assertEqual(record["attackers_at_plant"], [6])
        self.assertEqual(record["defenders_at_plant"], [12])
        self.assertTrue(record["opening_team_won"])
        self.assertEqual(record["first_contact_ms"], 500)
        self.assertEqual(record["opening_death_ms"], 495)
        self.assertEqual(record["post_plant_outcome"], "attacker_win")
        self.assertEqual(record["live_ultimate_matches"], 1)

    def test_no_participant_or_bad_route_withholds_all_derived_streams(self):
        for kw, section in ((dict(penalties=False), "participants"), (dict(bad=True), "damage"),
                            (dict(unrouted=True), "fields")):
            report = self.report(**kw)
            self.assertEqual(report.counts["analysis_withheld"], 1)
            self.assertEqual(report.streams["rejections"][0]["source"], section)
            self.assertTrue(all(not v for k, v in report.streams.items() if k != "rejections"))

    def test_missing_and_shared_death_witnesses(self):
        for options in (dict(repeat=True), dict(missing=True)):
            report = self.report(**options)
            row, = report.streams["rounds"]
            self.assertTrue(row["unlinked_live_death"])
            self.assertIsNone(row["opening_killer"])
            self.assertEqual(row["last_player_gap"], "unlinked_death")
            for contact in report.streams["contacts"]:
                self.assertIsNone(contact["death_ms"])
                self.assertFalse(contact["live_kill"])
        self.assertEqual(self.report(repeat=True).counts["ambiguous_alarm"], 2)

    def test_simultaneous_plant_and_duplicate_ultimate_are_not_ordered(self):
        report = self.report(same_time=True, duplicate_use=True)
        self.assertIsNone(report.streams["contacts"][0]["post_plant"])
        self.assertEqual(report.counts["death_at_plant"], 1)
        self.assertEqual(report.counts["live_distinct_ultimate_payloads"], 1)
        self.assertEqual(report.counts["live_ultimate_matches"], 0)
        self.assertEqual(report.counts["ambiguous_ultimate_starts"], 1)

    def test_unknown_result_leaves_outcome_empty(self):
        row, = self.report(with_result=False).streams["rounds"]
        self.assertIsNone(row["opening_team_won"])
        self.assertIsNone(row["post_plant_outcome"])
        self.assertEqual(row["opening_team"], "Blue")

    def test_reply_requires_distinct_teammate_and_unbroken_life(self):
        first = dict(killer=2, victim=4, enemy_kill=True, killer_team="Red", victim_team="Blue", death_ms=100,
                     damage_row_ordinal=12, round_number=0, killer_character=8, victim_character=10)
        reply = dict(first, killer=6, victim=2, killer_team="Blue", victim_team="Red", death_ms=5100,
                     damage_row_ordinal=35, killer_character=12, victim_character=8)
        trade, = trades([first, reply], [], Counter())
        self.assertEqual(trade["delay_ms"], 5000)
        self.assertEqual(trade["reply_player"], 6)
        self.assertFalse(trades([first, dict(reply, death_ms=5101)], [], Counter()))
        self.assertFalse(trades([first, dict(reply, killer=4)], [], Counter()))
        self.assertFalse(trades([first, reply], [dict(time_ms=200, target=dict(player_state_net_guid=2))], Counter()))

    def test_empty_report_has_all_streams(self):
        folder = invoke("engagements", export(self.root))
        self.assertEqual(set(receipt(folder)["output_sha256"]), {k + ".ndjson" for k in engagements.OUTPUTS})
        self.assertEqual(read_stream(folder, "rounds"), [])

    def test_snapshot_can_corroborate_before_main_transmission(self):
        root = participants_export(self.root)
        result = write_view(root, view="round_participants", out=root.parent / "updates", with_checkpoints=True)
        self.assertEqual(result.counts["snapshot_before_main"], 1)
        self.assertEqual(result.counts["penalty_references"], 1)
        self.assertFalse(result.problems)
        previous, update, saved = read_stream(result.path, "updates")
        self.assertIsNone(previous["changes"][0]["penalized_players"])
        self.assertEqual(update["changes"][0]["penalized_players"], [12])
        self.assertEqual(saved["checkpoint_index"], 0)
        self.assertEqual(saved["physical_row_ordinal"], 0)
        self.assertNotIn("net_guids.parquet", receipt(result.path)["input_sha256_before"])

    def test_participant_updates_commit_only_complete_parents(self):
        for bad, reason in ((participant(102), "round_event"), (participant(number=1), "round_number"),
                            (participant(people=[4]), "penalty_reference"), (participant(people=[6, 6]), "repeated_player")):
            source = participants_export(self.root, main=[bad, participant()], saved=[participant(210, people=[12])])
            result = round_participants.build(Export.open(source), with_checkpoints=True)
            self.assertEqual(result.counts["round_numbers"], 1)
            self.assertCountEqual(result.problems, [reason, "snapshot_penalty"])
            self.assertEqual(result.streams["updates"][1]["status"], "decoded")
