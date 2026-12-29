"""Control the provenance, voting, award, reload and purchase joins independently."""
import hashlib
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

from tests.support.evidence import export, field
from tests.support.isolated import ROOT, invoke
from tests.support.observations import gear_export, request_export, results_export, timeout_export
from vrfkit_tools.extract import match_observations, write_view
from vrfkit_tools.parquet import Export
from vrfkit_tools.wire import InputError, WireError


class MatchTests(unittest.TestCase):
    def setUp(self):
        folder = TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name) / "evidence"

    def read(self, factory, **kwargs):
        root = factory(self.root, **kwargs)
        return match_observations.build(Export.open(root), with_checkpoints=factory is results_export)

    def test_review_input_and_adapter_digests(self):
        root = results_export(self.root)
        doc = json.loads(invoke("match_observations", root, directory=False).read_bytes())
        provenance = doc["provenance"]
        file = ROOT / "tools" / "extract_match_observations.py"
        self.assertEqual(provenance["source_sha256"], {file.name: hashlib.sha256(file.read_bytes()).hexdigest()})
        self.assertEqual(provenance["input_sha256"], {name: hashlib.sha256((root / name).read_bytes()).hexdigest()
                         for name in ("manifest.json", "actors.parquet", "fields.parquet", "net_guids.parquet", "events.parquet")})
        self.assertEqual(doc["completion"]["evidence"], "surrender_awards")

    def test_changed_input_blocks_publication(self):
        root = results_export(self.root)
        target = root.parent / "report.json"
        target.write_bytes(b"prior")
        real = match_observations.build

        def changed(source):
            data = real(source)
            (root / "manifest.json").write_bytes(b"{}")
            return data

        with patch.object(match_observations, "build", changed), self.assertRaises(InputError):
            write_view(root, out=target, view="match_observations")
        self.assertEqual(target.read_bytes(), b"prior")

    def test_no_evidence_is_unknown(self):
        data = self.read(export)
        self.assertIsNone(data["voting"])
        self.assertIsNone(data["completion"])
        self.assertEqual(data["round_results"], [])
        self.assertEqual(len(data["quality_gaps"]), 4)

    def test_component_must_be_distinct_and_keep_its_actor(self):
        original = field("CurrentEquippable", 5, 2, 12, group="AresInventory", object_net_guid=10)
        for rows in ([dict(original, object_net_guid=2)], [original, dict(original, actor_net_guid=4)]):
            with self.subTest(size=len(rows)), self.assertRaises(InputError):
                self.read(export, fields=rows)

    def test_surrender_uses_the_opposing_team_and_post_state_tally(self):
        data = self.read(results_export, resend=True)
        summary = data["completion"]
        self.assertEqual(summary["played"], {"Blue": 1, "Red": 0})
        self.assertEqual(summary["awarded"], {"Blue": 1, "Red": 0})
        self.assertTrue(summary["points_match_played"])
        self.assertFalse(summary["points_match_including_awards"])
        self.assertEqual(len(data["round_results"][0]["resends"]), 1)
        self.assertEqual(data["round_results"][1]["team_results"][1]["role"], "defender")
        self.assertTrue(data["result_snapshots"][0]["matches_through_frame"])
        vote, = data["voting"]["histories"]
        self.assertEqual(vote["team"], "Red")
        self.assertTrue(vote["tally_rows"]["affirmative"]["after_state"])
        self.assertTrue(data["voting"]["completion_vote"]["decision_before_awards"])

    def test_older_layout_preserves_eliminations(self):
        data = self.read(results_export, classic=True)
        entry = data["round_results"][0]
        self.assertIsNone(entry["team_results"])
        self.assertEqual(entry["eliminated_teams"], [dict(index=0, team="Red", component_net_guid=20)])

    def test_draw_needs_two_sides(self):
        data = self.read(results_export, kind="draw")
        self.assertEqual(data["completion"]["evidence"], "tied_without_winner")
        self.assertEqual(data["voting"]["completion_vote"]["kind"], "draw")
        self.assertIsNone(data["voting"]["histories"][0]["team"])
        data = self.read(results_export, kind="draw", with_team=False)
        self.assertIsNone(data["voting"]["completion_vote"])

    def test_insufficient_tally_refuses_link(self):
        for options in (dict(yes=2), dict(threshold=0), dict(threshold=2), dict(with_team=False)):
            with self.subTest(options=options):
                data = self.read(results_export, **options)
                self.assertIsNone(data["voting"]["completion_vote"])
                self.assertEqual(data["completion"]["evidence"], "surrender_awards")
                self.assertEqual(bool(data["voting"]["surrender_award_vote"]), options == {"threshold": 0})

    def test_conflicting_projection_rejected(self):
        def mutate(rows):
            next(r for r in rows if r["field_name"].endswith(".WinningTeam"))["value_str"] = "Red"

        with self.assertRaisesRegex(WireError, "result_projection"):
            self.read(results_export, mutate=mutate)

    def test_timeout_requires_sequence_and_measured_build(self):
        for flags, linked in (({}, 10), (dict(complete=False), None), (dict(measured=False), None)):
            data = self.read(timeout_export, **flags)
            self.assertEqual(data["voting"]["timeouts"][0]["vote_actor_net_guid"], linked)
            self.assertIs(data["voting"]["timer_pauses"][0]["value"], True)

    def test_reload_is_censored_at_round_reset(self):
        report = self.read(gear_export)
        interval, = report["reload_intervals"]
        self.assertEqual(interval["duration_ms"], 180)
        self.assertEqual(interval["magazine_increase_count"], 1)
        self.assertEqual(report["reload_magazine_increases"][0]["delta"], 7)
        self.assertEqual(report["ammo_decrease_weapon_rpc_within_300ms"]["unique"], 1)
        reset = self.read(gear_export, split=True)
        self.assertIsNone(reset["reload_intervals"][0]["duration_ms"])
        self.assertTrue(reset["reload_intervals"][0]["reset_boundary_crossed"])
        self.assertEqual(reset["reload_magazine_increases"], [])

    def test_strict_occupancy_defuse_and_reset_barriers(self):
        report = self.read(gear_export)
        self.assertEqual([r["end_boundary"] for r in report["equip_intervals"]],
                         ["ambiguous_same_packet", "untyped_value", "actor_close"])
        self.assertEqual(report["ambiguous_same_packet_counts"]["inventory"], 1)
        self.assertEqual(report["nonfinite_value_counts"]["defuse_progress"], 1)
        transition, = report["defuse_progress_transitions"]
        self.assertFalse(transition["authoritative_completion"])
        self.assertEqual(report["defuse_completions"][0]["time_ms"], 990)
        self.assertEqual(report["money_decreases_in_team_switch_window"][0]["amount"], 100)
        transaction, = report["transaction_snapshots"]
        self.assertEqual(transaction["nearest_money_decrease_amount"], 600)
        self.assertEqual(transaction["nearby_money_decrease_count_2s"], 1)

    def test_binding_disagreement_and_global_zero_suppression(self):
        report = self.read(gear_export)
        self.assertEqual(report["round_balances"][0]["player_link"], "both")
        self.assertTrue(report["team_loadouts"][0]["average_times_five_matches_total"])
        conflict = self.read(gear_export, conflict=True, zero=True)
        self.assertEqual(conflict["suppressed_zero_round_starts"], 1)
        balance, = conflict["round_balances"]
        self.assertEqual(balance["player_link"], "conflict")
        self.assertIsNone(balance["player_state_guid"])

    def test_request_pair_unique_purchase_and_independent_debit(self):
        data = self.read(request_export)["gun_requests"]
        self.assertEqual(data["counts"]["exact_purchase"], 1)
        request = data["calls"][-1]
        self.assertEqual(request["purchase"]["component_registry"], "verified")
        self.assertEqual(request["same_time_debits"][0]["amount"], 800)
        for opts in (dict(bad_crc=True), dict(foreign=True), dict(missing_cancel=True)):
            data = self.read(request_export, **opts)["gun_requests"]
            self.assertEqual(data["counts"]["exact_purchase"], 0)
            self.assertIsNone(data["calls"][-1]["purchase"])
            self.assertEqual(data["calls"][-1]["same_time_debits"][0]["amount"], 800)
