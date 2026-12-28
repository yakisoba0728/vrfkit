"""One stream, three independent death witnesses, and explicit failure states."""
from __future__ import annotations

import hashlib
import json
import math
import unittest

from support import (TempDirTestCase, expected_source_hashes, retained_parquet_readers,
                     rewrite_parquet, run_cli)
import tactical_export as source
from test_extract_combat import load
from test_life_events import switch, ultimate
import extract_engagements as tool
import match_report


class EngagementTests(TempDirTestCase):
    def run_reader(self, src, *, code=0, module=tool):
        out = src.parent / module.__name__
        result, stdout, stderr = run_cli(module.main, "--export-dir", src, "--out-dir", out)
        self.assertEqual((result, stderr), (code, ""))
        receipt = json.loads((out / "receipt.json").read_bytes())
        self.assertEqual([receipt["counts"], receipt["rejection_reasons"]], list(map(json.loads, stdout.splitlines())))
        self.assertEqual(receipt["input_sha256_before"], receipt["input_sha256_after"])
        self.assertEqual(set(receipt["input_sha256_before"]), set(tool.INPUTS))
        self.assertEqual(receipt["source_sha256"], expected_source_hashes(module.__file__))
        self.assertIn("combat_scores.py", receipt["source_sha256"])
        self.assertIn("team_history.py", receipt["source_sha256"])
        self.assertEqual(set(receipt["output_sha256"]), {p.name for p in out.iterdir()} - {"receipt.json"})
        self.assertEqual(set(receipt["counts"]), set(tool.COUNTS))
        for name, digest in receipt["output_sha256"].items():
            raw = (out / name).read_bytes()
            self.assertEqual(hashlib.sha256(raw).hexdigest(), digest)
            for secret in (source.combat.a.ONE, source.combat.a.TWO):
                self.assertNotIn(secret.encode(), raw)
                self.assertNotIn(secret.encode().hex().encode(), raw)
            if name.endswith(".ndjson"):
                self.assertEqual(len(raw.splitlines()), receipt["counts"][name[:-7]])
                self.assertNotIn(b"raw_bits", raw)
                self.assertNotIn(b"subject", raw)
        return out, receipt

    def test_damage_death_sighting_and_notification_are_separate(self):
        src = source.fixture(self.tmp())
        out, receipt = self.run_reader(src)
        contact, = load(out, "contacts")
        self.assertEqual((contact["time_ms"], contact["death_ms"], contact["event_row_ordinals"]), (100, 94, [2]))
        self.assertEqual((contact["killer"], contact["killer_character"], contact["victim"]), (30, 20, 90))
        self.assertTrue(contact["damager_opposes_victim"])
        self.assertEqual([a["opposes_victim"] for a in contact["assists"]], [None, None])
        scores = {r["player_state_net_guid"]: r for r in load(out, "scoreboard")}
        self.assertTrue(scores[30]["side_agrees"])
        self.assertTrue(scores[90]["side_agrees"])
        self.assertIsNone(scores[200]["side_agrees"])
        self.assertEqual(scores[200]["side_unknown_total"], 1)
        self.assertEqual((contact["damage_taken"], contact["damage_dealt"]), (80., 150.))
        self.assertAlmostEqual(contact["origin_to_impact"], math.hypot(2051. - 11.25, .5))
        self.assertIs(contact["notified_killer_in_sightings"], True)
        self.assertIs(contact["notification_body_agrees"], True)
        self.assertIs(contact["post_plant"], True)
        self.assertIsNone(contact["equippable_class"])
        self.assertEqual([(a["tag"], a["confirmed"]) for a in contact["assists"]],
                         [(None, True), ("Assist.Smoke", False)])
        signals = {s["first_row_ordinal"]: s for s in load(out, "signals")}
        for label, name in (("notification", "MulticastNotifyKilledEnemy"), ("alarm", "SoundTheAlarm")):
            i, = contact[label + "_row_ordinals"]
            self.assertEqual((signals[i]["name"], signals[i]["damage_row_ordinal"]),
                             (name, contact["damage_row_ordinal"]))
        item, = load(out, "rounds")
        self.assertEqual(item["objective_event_ordinals"], {"plant_ms": 1, "defuse_ms": 3, "explode_ms": None})
        self.assertEqual((item["opening_team"], item["opening_team_won"]), ("Red", False))
        self.assertEqual(item["first_enemy_damage_rows"], [contact["damage_row_ordinal"]])
        self.assertEqual(item["opening_enemy_kill_rows"], item["first_enemy_damage_rows"])
        self.assertEqual(item["clutch_award"]["player_state_net_guid"], 30)
        self.assertEqual(item["penalty_updates"][0]["players"], [90])
        self.assertEqual(item["players_at_buy_end"][0]["team"]["team_state_net_guid"], 120)
        self.assertEqual(item["last_player_gap"], "lineup")
        self.assertIsNone(item["last_player_windows"])
        counts = receipt["counts"]
        for key in ("observed_retakes", "wall_penetration_kills", "opening_kills", "unresolved_equippable",
                    "missing_assist_report", "report_confirmed_assists", "scoreboard_tails"):
            self.assertEqual(counts[key], 1, key)
        for key in ("trades", "ambiguous_death_event", "confirmed_smoke_assists", "rejected"):
            self.assertEqual(counts[key], 0, key)

    def test_dictionary_rows_and_the_reread_path_keep_source_ordinals(self):
        src = source.fixture(self.tmp())
        baseline = tool.Analysis(tool.Match(src))
        rewrite_parquet(src / "fields.parquet", "group_path", "field_name", "value_str", row_group_size=3)
        rewrite_parquet(src / "events.parquet", "group", "payload_name")
        with retained_parquet_readers() as readers:
            data = tool.Analysis(tool.Match(src, buffer_bytes=0))
            self.assertTrue(readers)
            self.assertTrue(all(r.closed for r in readers))
        self.assertEqual((data.rows, data.counts), (baseline.rows, baseline.counts))
        self.assertEqual(data.match.counts, baseline.match.counts)

    def test_missing_or_nonunique_death_does_not_award_a_live_kill(self):
        events = source.events()
        for key, timeline in (("missing", events[:2] + events[3:]), ("ambiguous", events + [events[2]])):
            src = source.fixture(self.tmp(), timeline=timeline)
            out, receipt = self.run_reader(src)
            hit, = load(out, "contacts")
            self.assertIsNone(hit["death_ms"])
            self.assertIs(hit["live_kill"], False)
            self.assertIsNone(hit["post_plant"])
            self.assertEqual(receipt["counts"][key + "_death_event"], 1)
            item, = load(out, "rounds")
            self.assertTrue(item["unlinked_live_death"])
            self.assertEqual(item["last_player_gap"], "unlinked_death")
            self.assertIsNone(item["opening_killer"])
            self.assertEqual(item["live_enemy_kills"], 0)

    def test_corrupt_body_or_array_withholds_both_derived_outputs(self):
        fields = source.records()
        for name in ("SoundTheAlarm.SpottedCharactersOnDeath", "MulticastNotifyDamage_Point.DamageTaken"):
            next(r for r in fields if r["field_name"] == name)["raw_bits"] = b"\x00"
        src = source.fixture(self.tmp(), fields=fields)
        for module in (tool, match_report):
            out, receipt = self.run_reader(src, module=module, code=1)
            counts = receipt["counts"]
            self.assertEqual((counts["analysis_withheld"], counts["rejected"], counts["rejections"]), (1, 2, 2))
            self.assertEqual({r["source"] for r in load(out, "rejections")}, {"damage", "signals"})
            self.assertFalse((out / "match.json").exists())
            for name in set(tool.OUTPUTS) - {"rejections"}:
                self.assertEqual(load(out, name), [])

    def test_renamed_slot_still_reaches_the_reference_or_signal_reader(self):
        for name in ("PlayerScoreComponent", "Score", "ClutchPlayer", "SpawnedCharacter",
                     "AssignedTeamState", "MulticastNotifyKilledEnemy.MultikillLevel"):
            rows = source.records()
            next(r for r in rows if r["field_name"] == name)["field_name"] = "other"
            with self.subTest(name=name):
                _, receipt = self.run_reader(source.fixture(self.tmp(), fields=rows), code=1)
                self.assertGreater(receipt["counts"]["rejected"], 0)
                self.assertTrue(receipt["counts"]["analysis_withheld"])

    def test_no_live_damage_cannot_establish_that_every_starter_remained_at_plant(self):
        match = tool.Match(source.fixture(self.tmp()))
        match.roster.states = {30, 90}
        match.combat.hits.clear()
        match.combat.events.events.clear()
        match.combat.counts["death_events"] = 0
        data = tool.Analysis(match)
        item, = data.rows["rounds"]
        self.assertIsNone(item["attackers_at_plant"])
        self.assertIsNone(item["defenders_at_plant"])
        self.assertEqual(item["plant_lineup_gap"], "no_live_damage")
        self.assertEqual(data.counts["last_player_no_live_damage"], 1)
        self.assertEqual(data.counts["unknown_plant_lineups"], 1)

    def test_dotted_suffix_on_a_scalar_slot_is_never_a_parameter(self):
        for name in ("Score", "ClutchPlayer", "PlayerScoreComponent", "AssignedTeamState", "SpawnedCharacter"):
            rows = source.records()
            next(r for r in rows if r["field_name"] == name)["field_name"] += ".suffix"
            with self.subTest(name=name):
                _, receipt = self.run_reader(source.fixture(self.tmp(), fields=rows), code=1)
                self.assertEqual(receipt["rejection_reasons"]["fields.declaration_name"], 1)
                self.assertTrue(receipt["counts"]["analysis_withheld"])

    def test_live_event_with_a_late_damage_call_leaves_a_gap_in_the_round(self):
        rows = source.records()
        for row in rows:
            if row["time_ms"] == 500:
                row["time_ms"] = 99
        events = source.events()
        events[-1] = source.event("spikeDefused", 5, "EReplayEventGroup::SpikeDefused", [], 98)
        src = source.fixture(self.tmp(), fields=rows, timeline=events)
        out, receipt = self.run_reader(src)
        hit, = load(out, "contacts")
        self.assertEqual((hit["death_ms"], hit["time_ms"], hit["live_kill"]), (94, 100, False))
        item, = load(out, "rounds")
        self.assertTrue(item["unlinked_live_death"])
        self.assertEqual(item["last_player_gap"], "unlinked_death")
        counts = receipt["counts"]
        self.assertEqual(counts["unlinked_death_events"], 0)
        self.assertEqual(counts["late_damage_for_live_death"], 1)

    def test_an_unrelated_ceremony_flag_cannot_hide_a_declared_game_rpc(self):
        rows = source.records()
        for row in rows:
            if row["field_name"].startswith("SoundTheAlarm."):
                row["field_name"] = "bShouldDisplayCeremony"
        _, receipt = self.run_reader(source.fixture(self.tmp(), fields=rows), code=1)
        self.assertEqual(receipt["rejection_reasons"]["fields.declaration_name"], len(source.f.alarm()))

    def test_prior_round_clocks_cannot_be_reordered_into_a_live_window(self):
        fields = source.records()
        for row in fields:
            if row["time_ms"] == 80:
                row["time_ms"] = 15
        src = source.fixture(self.tmp(), fields=fields)
        out = src.parent / "out"
        result, stdout, _ = run_cli(tool.main, "--export-dir", src, "--out-dir", out)
        self.assertEqual((result, stdout), (1, ""))
        self.assertFalse(out.exists())

    def test_missing_round_number_or_changed_team_declaration_blocks_analytics(self):
        fields = [r for r in source.records() if r["field_name"] != "RoundParticipantsInfos"]
        next(r for r in fields if r["field_name"] == "TeamStates")["compatible_checksum"] ^= 1
        _, receipt = self.run_reader(source.fixture(self.tmp(), fields=fields), code=1)
        self.assertEqual(receipt["rejection_reasons"]["participants.missing_round_number"], 1)
        self.assertEqual(receipt["counts"]["rejected"], 2)
        self.assertEqual(receipt["participant_counts"]["missing_round_numbers"], 1)

    def test_a_corrupt_ultimate_or_team_switch_cannot_supply_round_activity(self):
        for event in (ultimate(120, 20), switch(210)):
            for error in ({"group": "other"}, {"word0": 99}, {"payload_seconds": 0.0}):
                src = source.fixture(self.tmp(), timeline=[*source.events(), dict(event, **error)])
                for module in (tool, match_report):
                    out = src.parent / module.__name__
                    with self.subTest(reader=module.__name__, group=event["group"], error=error):
                        code, stdout, stderr = run_cli(module.main, "--export-dir", src, "--out-dir", out)
                        self.assertEqual((code, stdout == "", out.exists()), (1, True, False))
                        self.assertIn("failed", stderr)

    def test_unlabeled_objective_tag_blocks_a_complete_tactical_view(self):
        timeline = source.events()
        timeline.append(dict(timeline[1], group="other", payload_name=None))
        src = source.fixture(self.tmp(), timeline=timeline)
        for module in (tool, match_report):
            out = src.parent / module.__name__
            with self.subTest(reader=module.__name__):
                code, stdout, stderr = run_cli(module.main, "--export-dir", src, "--out-dir", out)
                self.assertEqual((code, stdout, out.exists()), (1, "", False))
                self.assertIn("failed", stderr)

    def test_changed_objective_payload_cannot_publish_or_echo_input(self):
        timeline = source.events()
        timeline[1]["raw_payload"] = b"private"
        src = source.fixture(self.tmp(), timeline=timeline)
        for module in (tool, match_report):
            out = src.parent / "out"
            code, stdout, stderr = run_cli(module.main, "--export-dir", src, "--out-dir", out)
            self.assertEqual((code, stdout), (1, ""))
            self.assertIn("failed", stderr)
            self.assertNotIn("private", stderr)
            self.assertEqual(list(src.parent.iterdir()), [src])

    def test_existing_output_and_input_directories_are_protected(self):
        src = source.fixture(self.tmp())
        out, _ = self.run_reader(src)
        for module in (tool, match_report):
            for dest in (src, src / "out", out):
                code, stdout, _ = run_cli(module.main, "--export-dir", src, "--out-dir", dest)
                self.assertEqual((code, stdout), (1, ""))
        self.assertEqual(len(load(out, "contacts")), 1)
        self.assertFalse((src / "out").exists())


if __name__ == "__main__":
    unittest.main()
