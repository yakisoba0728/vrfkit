"""Report rows, nullable score fields, provenance, and atomic publication."""
from __future__ import annotations

import hashlib
import json
import unittest
from unittest import mock

import pyarrow as pa

from support import TempDirTestCase, expected_source_hashes, read_parquet, run_cli
import tactical_export as source
import extract_engagements
import match_report as report


class MatchTests(TempDirTestCase):
    def test_new_columns_follow_the_v1_tails(self):
        rounds = report.ROUNDS
        tail = [("live_ultimate_events", pa.int64()), ("clutch_player", pa.uint32()),
                ("transition_type", pa.int32()), ("teams_on_match_point", pa.list_(pa.int32())),
                ("penalized_players", pa.list_(pa.uint32()))]
        self.assertEqual(list(rounds)[37:42], list(pa.schema(tail)))
        self.assertEqual(report.PLAYERS[37], pa.field("score_per_played_round", pa.float64()))
        self.assertEqual(report.PLAYER_ROUNDS[29], pa.field("enemy_damage_taken_by_targets", pa.float64()))
        for key in ("live_distinct_ultimate_payloads", "observed_site_index", "result_index", "score_award"):
            self.assertGreaterEqual(rounds.get_field_index(key), 42)

    def publish(self, src):
        out = src.parent / "match"
        code, stdout, stderr = run_cli(report.main, "--export-dir", src, "--out-dir", out)
        self.assertEqual((code, stderr), (0, ""))
        receipt = json.loads((out / "receipt.json").read_bytes())
        doc = json.loads((out / "match.json").read_bytes())
        self.assertEqual((doc["counts"], doc["coverage"]), (receipt["counts"], receipt["coverage"]))
        self.assertEqual([receipt["counts"], {}], list(map(json.loads, stdout.splitlines())))
        self.assertEqual(receipt["source_sha256"], expected_source_hashes(report.__file__))
        self.assertEqual(set(receipt["coverage"]), set(report.DIAGNOSTICS))
        self.assertEqual(receipt["input_sha256_before"], receipt["input_sha256_after"])
        self.assertEqual(set(receipt["output_sha256"]), {p.name for p in out.iterdir()} - {"receipt.json"})
        tables = {}
        for name, digest in receipt["output_sha256"].items():
            path = out / name
            self.assertEqual(hashlib.sha256(path.read_bytes()).hexdigest(), digest)
            if path.suffix == ".parquet":
                table = read_parquet(path)
                self.assertEqual(table.schema, getattr(report, path.stem.upper()))
                tables[path.stem] = table.to_pylist()
        self.assertEqual((tables["players"], tables["rounds"]), (doc["players"], doc["rounds"]))
        self.assertEqual(len(tables["player_rounds"]), len(doc["players"]) * len(doc["rounds"]))
        return doc, tables["player_rounds"]

    def test_exact_shared_streams_and_counter_provenance(self):
        src = source.fixture(self.tmp())
        doc, rows = self.publish(src)
        out, shared = src.parent / "match", src.parent / "engagements"
        extract_engagements.extract(src, shared)
        for name in extract_engagements.OUTPUTS:
            self.assertEqual((shared / f"{name}.ndjson").read_bytes(), (out / f"{name}.ndjson").read_bytes())
        red, blue = doc["teams"]
        self.assertEqual((doc["schema_version"], doc["played_rounds"], doc["confirmed_played_rounds"]), (1, 1, 1))
        self.assertEqual(doc["teams"], doc["confirmed_teams"])
        self.assertEqual(doc["players"][0]["score_per_confirmed_round"], 210.)
        self.assertEqual((red["opening_kills"], red["plants"], red["plant_wins"], red["opening_wins"]), (1, 1, 0, 0))
        self.assertEqual((blue["defense_wins"], blue["retakes"]), (1, 1))
        killer, victim, confirmed, unconfirmed = doc["players"]
        self.assertEqual((killer["last_kills"], killer["last_score"], killer["score_per_played_round"]), (1, 210, 210.))
        self.assertEqual((killer["team"], killer["rounds_with_body"], killer["attacking_rounds"]), ("Red", 1, 1))
        self.assertEqual(source.records()[killer["row_of_last_kills"]]["field_name"], "AggregateKills")
        self.assertEqual(source.records()[killer["row_of_last_score"]]["field_name"], "Score")
        self.assertEqual(killer["enemy_damage_taken_by_targets"], 80.)
        self.assertEqual(killer["clutch_awards"], 1)
        self.assertEqual((victim["last_deaths"], victim["penalized_rounds"]), (1, 1))
        self.assertIsNone(victim["last_kills"])
        self.assertIsNone(victim["score_per_played_round"])
        self.assertEqual((confirmed["confirmed_assists"], unconfirmed["confirmed_assists"]), (1, 0))
        self.assertEqual([r["team_won"] for r in rows], [False, True, None, None])
        self.assertEqual([r["body_at_buy_end"] for r in rows], [20, 80, None, None])
        self.assertEqual(doc["rounds"][0]["penalized_players"], [90])
        self.assertIsNone(doc["rounds"][0]["teams_on_match_point"])
        for r, player in zip(rows, doc["players"], strict=True):
            self.assertEqual([r[k] for k in report.METRICS], [player[k] for k in report.METRICS])

    def test_first_pair_and_retakes_expose_the_denominators_and_wire_times(self):
        doc, rows = self.publish(source.fixture(self.tmp()))
        red, blue = doc["teams"]
        self.assertEqual((red["attack_rounds"], blue["defense_rounds"], blue["plants_faced"]), (1, 1, 1))
        self.assertEqual((red["defense_rounds"], blue["attack_rounds"], red["plants_faced"]), (0, 0, 0))
        self.assertEqual((red["opening_kills"], red["openers_traded"], red["opening_wins"]), (1, 0, 0))
        row, = doc["rounds"]
        self.assertEqual((row["first_contact_ms"], row["opening_death_ms"]), (100, 94))
        self.assertEqual((row["first_contact_damager"], row["first_contact_victim"]), (30, 90))
        self.assertIs(row["first_contact_pair_opened"], True)
        self.assertIs(row["first_contact_damager_opened"], True)
        self.assertIsNone(row["opening_trade_delay_ms"])
        self.assertIsNone(row["attackers_at_plant"])
        self.assertIsNone(row["defenders_at_plant"])
        self.assertEqual(row["plant_lineup_gap"], "lineup")
        self.assertEqual((row["plant_site"], row["observed_site_index"], row["site_source"]),
                         (None, None, "incomplete"))
        self.assertEqual((rows[0]["first_damager_openings"], rows[1]["first_contacts_received"]), (1, 1))

    def test_plant_disadvantage_is_only_counted_with_a_complete_snapshot(self):
        planted = dict(winning_team="Blue", winning_role="defender", attacker_team="Red", plant_ms=5000,
                       opening_team="Red", opening_trade_player=5, opening_team_won=False,
                       post_plant_outcome="defender_defuse", attackers_at_plant=[1, 2], defenders_at_plant=[5])
        other = dict(planted, attackers_at_plant=None, defenders_at_plant=None, opening_team=None,
                     opening_trade_player=None, post_plant_outcome="defender_win")
        red, blue = report._teams([planted, other])
        self.assertEqual((red["plants"], red["openers_traded"], red["plant_wins"]), (2, 1, 0))
        self.assertEqual((blue["plants_faced"], blue["retakes"], blue["plants_faced_outnumbered"],
                          blue["retakes_outnumbered"]), (2, 1, 1, 1))
        red, blue = report._teams([dict(planted, attackers_at_plant=[], winning_team="Red",
                                        winning_role="attacker", post_plant_outcome="attacker_win")])
        self.assertEqual((red["plants_outnumbered"], red["plant_wins_outnumbered"]), (1, 1))
        self.assertEqual(blue["plants_faced_outnumbered"], 0)

    def test_later_component_binding_does_not_establish_an_earlier_score(self):
        rows = source.records()
        binding = next(r for r in rows if r["field_name"] == "PlayerScoreComponent")
        rows.remove(binding)
        rows.append(dict(binding, time_ms=550, packet_id=35))
        doc, _ = self.publish(source.fixture(self.tmp(), fields=rows))
        self.assertEqual(doc["coverage"]["score_without_prior_binding"], 1)
        self.assertIsNone(doc["players"][0]["last_score"])
        self.assertIsNone(doc["players"][0]["row_of_last_score"])
        self.assertIsNone(doc["players"][0]["score_per_played_round"])

    def test_physically_earlier_binding_cannot_lead_the_score_on_either_clock(self):
        for column, value in (("time_ms", 151), ("packet_id", 21)):
            with self.subTest(column=column):
                rows = source.records()
                binding = next(r for r in rows if r["field_name"] == "PlayerScoreComponent")
                binding[column] = value
                doc, _ = self.publish(source.fixture(self.tmp(), fields=rows))
                self.assertEqual(doc["coverage"]["score_without_prior_binding"], 1)
                self.assertIsNone(doc["players"][0]["last_score"])

    def test_an_explicit_zero_score_is_not_an_absent_score(self):
        fields = source.records()
        next(r for r in fields if r["field_name"] == "Score").update(raw_bits=bytes(4), value_i64=0)
        doc, _ = self.publish(source.fixture(self.tmp(), fields=fields))
        self.assertEqual(doc["players"][0]["score_per_played_round"], 0.)
        self.assertEqual(doc["coverage"]["players_without_score"], 3)

    def test_an_unplayed_award_is_excluded_from_both_round_denominators(self):
        fields = source.records()
        for t, name, value, label in source.result_rows(500, 1, "Blue", "defender", "surrendered"):
            fields.append(source.field_row(field_name=name, value_i64=value, value_str=label, time_ms=t, packet_id=30))
        doc, rows = self.publish(source.fixture(self.tmp(), fields=fields))
        self.assertEqual((doc["awarded_unplayed"], doc["played_rounds"]), (1, 1))
        self.assertEqual(len(rows), 4)
        self.assertEqual(doc["players"][0]["score_per_played_round"], 210.)
        self.assertEqual([t["played_round_wins"] for t in doc["teams"]], [0, 1])

    def test_the_first_surrender_award_can_share_a_started_index(self):
        fields = source.records()
        for field in fields:
            if field["field_name"] == "RoundResults[0].RoundResult":
                field["value_str"] = "surrendered"
        for t, name, value, label in source.result_rows(500, 1, "Blue", "defender", "surrendered"):
            fields.append(source.field_row(field_name=name, value_i64=value, value_str=label, time_ms=t, packet_id=30))
        doc, players = self.publish(source.fixture(self.tmp(), fields=fields))
        self.assertEqual((doc["started_rounds"], doc["played_rounds"], doc["awarded_unplayed"]), (1, 1, 1))
        self.assertEqual((doc["confirmed_played_rounds"], doc["score_awards"]), (0, 2))
        self.assertEqual(doc["counts"]["played_surrenders"], 1)
        self.assertEqual((doc["started_awards"], doc["unknown_results"]), (1, 0))
        self.assertEqual(doc["rounds"][0]["result_index"], 0)
        self.assertTrue(doc["rounds"][0]["score_award"])
        self.assertFalse(doc["rounds"][0]["has_played_result"])
        self.assertEqual([t["played_round_wins"] for t in doc["teams"]], [0, 1])
        self.assertEqual([t["played_round_wins"] for t in doc["confirmed_teams"]], [0, 0])
        self.assertEqual(len(players), 4)
        self.assertEqual([p["team_won"] for p in players], [False, True, None, None])
        self.assertTrue(all(p["confirmed_team_won"] is None and p["has_played_result"] is False for p in players))
        player = doc["players"][0]
        self.assertEqual((player["attacking_rounds"], player["confirmed_attacking_rounds"]), (1, 0))
        self.assertEqual(player["score_per_played_round"], 210.)
        self.assertIsNone(player["score_per_confirmed_round"])
        self.assertEqual(doc["rounds"][0]["post_plant_outcome"], "defender_defuse")
        self.assertIsNone(doc["rounds"][0]["confirmed_post_plant_outcome"])

    def test_missing_outcome_is_neither_played_nor_an_award(self):
        fields = [r for r in source.records() if r["field_name"] != "RoundResults[0].RoundResult"]
        doc, _ = self.publish(source.fixture(self.tmp(), fields=fields))
        self.assertEqual((doc["started_rounds"], doc["played_rounds"], doc["awarded_unplayed"]), (1, 1, 0))
        self.assertEqual((doc["confirmed_played_rounds"], doc["score_awards"]), (0, 0))
        self.assertEqual(doc["unknown_results"], 1)
        self.assertIsNone(doc["rounds"][0]["has_played_result"])
        self.assertIsNone(doc["rounds"][0]["score_award"])
        self.assertEqual(doc["players"][0]["score_per_played_round"], 210.)
        self.assertIsNone(doc["players"][0]["score_per_confirmed_round"])

    def test_mid_report_failure_and_input_change_cannot_leave_partial_tables(self):
        src = source.fixture(self.tmp())
        out = src.parent / "match"
        original = report.pq.write_table

        def replace_source(*args, **kwargs):
            original(*args, **kwargs)
            with (src / "manifest.json").open("ab") as f:
                f.write(b"\n")

        for fail in (OSError("busy"), replace_source):
            with mock.patch.object(report.pq, "write_table", side_effect=fail):
                result, stdout, stderr = run_cli(report.main, "--export-dir", src, "--out-dir", out)
            self.assertEqual((result, stdout), (1, ""))
            self.assertNotIn(str(src), stderr)
            self.assertEqual(list(src.parent.iterdir()), [src])


if __name__ == "__main__":
    unittest.main()
