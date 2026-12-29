"""Synthetic inputs only. Coaching packs must also work without site packages."""
from contextlib import closing
import csv
import json
import sqlite3
import subprocess
import sys
from unittest import mock
import xml.etree.ElementTree as ET

from support import TempDirTestCase, run_cli
from test_tactical_metrics import PUUID, REPLAY, SECRET, base, detail, game, hit, publish
import session_analytics as session


def save(path, data):
    path.write_text(json.dumps(data), encoding="utf-8")
    return path


def plant():
    return base(open_ms=0, plant_ms=1000, plant_x=0, plant_y=-400, plant_site=0, plant_site_source="both")


def snapshots():
    return [dict(round_number=0, player_state_net_guid=i, start_money=800,
                 start_loadout_value=0, end_money=0, subject=PUUID) for i in range(1, 11)]


class SessionTests(TempDirTestCase):
    def setUp(self):
        self.root = self.tmp()
        self.out = self.root / "pack"
        self.doc = game((1, 6, 300), rounds=[plant()])
        self.doc.update(map=SECRET, match_id=PUUID, path=str(self.root))
        self.input = save(self.root / REPLAY, self.doc)
        self.empty = save(self.root / "empty", game(rounds=[]))
        self.economy = save(self.root / "accounts", {"round_snapshots": snapshots()})

    def invoke(self, *args, success=True, out=None):
        status, stdout, stderr = run_cli(session.main, *args, "--output", out or self.out)
        self.assertEqual((status, stdout, bool(stderr)), (0, "", False) if success else (1, "", True))
        self.private(stderr.encode())

    def private(self, data):
        for canary in (SECRET, REPLAY, PUUID, str(self.root), "Traceback", "player_state_net_guid",
                       "actor_net_guid", "puuid", "subject", "match_id", "input_sha256"):
            self.assertNotIn(canary.encode(), data)

    def load(self, name="manifest.json"):
        return json.loads((self.out / name).read_bytes())

    def database(self):
        return self.enterContext(closing(sqlite3.connect(self.out / "export.sqlite")))

    def report(self):
        contact = hit()
        contact.update(damage_origin=[0, 500, 0], impact_location=[200, 200, 0], name=SECRET)
        return publish(self.root / PUUID, [detail([contact])], [contact])

    def test_pack_all_files_and_tables_are_anonymous(self):
        self.invoke(self.input, self.report(), "--lang", "ko", "--csv", "--ndjson",
                    "--economy", self.economy, "--economy", "-")
        self.assertEqual({p.name for p in self.out.iterdir()}, {
            "manifest.json", "summary_card.html", "summary_card.md", "tactical_metrics.json",
            "tactical_metrics.md", "export.sqlite", "csv", "ndjson", "diff.json",
            "heatmap_unknown_1.svg", "heatmap_unknown_2.svg"})
        for path in self.out.rglob("*"):
            self.private(path.name.encode())
            if path.is_file():
                self.private(path.read_bytes())
        self.assert_fields(self.load(), language="ko", matches=2, profiles=["gameplay", "match_report"],
                           heatmaps=2, economy_rows=10, anonymous=True, comparison=True)
        for suffix in (".json", ".sqlite", ".md", ".html", ".svg", ".vrf", ".csv", ".ndjson"):
            self.assertNotIn(suffix, json.dumps(self.load()))
        db = self.database()
        self.assertEqual(db.execute("PRAGMA foreign_key_check").fetchall(), [])
        self.assertEqual(db.execute("PRAGMA integrity_check").fetchone(), ("ok",))
        for table in session.export_formats.TABLES:
            expected = db.execute(f"SELECT count(*) FROM {table}").fetchone()[0]
            with (self.out / "csv" / (table + ".csv")).open(encoding="utf-8", newline="") as rows:
                self.assertEqual(len(list(csv.DictReader(rows))), expected)
            data = (self.out / "ndjson" / (table + ".ndjson")).read_bytes().splitlines()
            self.assertEqual(len([json.loads(line) for line in data]), expected)
        for name in ("v_player_kda", "v_round_summary", "v_site_outcomes"):
            self.assertTrue(db.execute("SELECT * FROM " + name).fetchall())
        for path in self.out.glob("*.svg"):
            self.assertTrue(ET.parse(path).getroot().tag.endswith("svg"))

    def test_cards_form_one_korean_document(self):
        self.invoke(self.input, self.empty, "--lang", "ko")
        html = (self.out / "summary_card.html").read_text(encoding="utf-8")
        self.assertEqual(html.count("<!doctype html>"), 1)
        self.assertEqual(html.count("</body></html>"), 1)
        self.assertIn('lang="ko"', html)
        for text in (html, (self.out / "summary_card.md").read_text(encoding="utf-8")):
            for i in (1, 2):
                self.assertIn(f"\uacbd\uae30 \uc694\uc57d ({i}/2)", text)

    def test_implicit_order_and_explicit_profiles(self):
        self.invoke("--match-report", self.report(), "--gameplay-json", self.input)
        self.assertEqual(self.load()["profiles"], ["match_report", "gameplay"])
        self.assertEqual(self.database().execute("SELECT profile FROM matches ORDER BY match_ordinal").fetchall(),
                         [("match_report",), ("gameplay",)])

    def test_wrong_profile_is_refused(self):
        self.invoke("--match-report", self.input, success=False)
        self.invoke("--gameplay-json", self.report(), success=False)

    def test_compact_summary_preserves_unknown_evidence(self):
        path = self.report() / "match.json"
        doc = json.loads(path.read_bytes())
        doc["rounds"][0].pop("players_at_buy_end")
        doc["counts"] = {"contacts": 1}
        self.invoke(save(path, doc))
        match = self.load("tactical_metrics.json")["matches"][0]
        self.assertEqual(match["rounds"]["eligible"], 1)
        self.assertIsNone(match["players"][0]["kast"]["pct"])
        self.assertIsNone(match["players"][0]["adr"]["value"])
        self.assertEqual(self.load()["heatmaps"], 0)

    def test_directory_verifies_streams(self):
        report = self.report()
        (report / "trades.ndjson").write_text("{}\n", encoding="utf-8")
        self.invoke(report, success=False)
        self.assertFalse(self.out.exists())

    def test_zero_denominators_and_no_spatial_inputs(self):
        self.invoke(self.empty)
        self.assertEqual(len(list(self.out.iterdir())), 6)
        self.assert_fields(self.load(), heatmaps=0, comparison=False, economy_rows=0, language="en")
        self.assertIsNone(self.load("tactical_metrics.json")["matches"][0]["teams"][0]["kast"]["pct"])

    def test_pool_known_maps_and_isolate_unknown(self):
        self.doc["map"] = {"name": "Ascent", "url": "/Game/Maps/Ascent/Ascent"}
        a = save(self.root / "a", self.doc)
        self.doc["map"] = "Pitt"
        b = save(self.root / "b", self.doc)
        self.invoke(a, a, b, self.input, self.input)
        self.assertEqual({p.name for p in self.out.glob("*.svg")}, {
            "heatmap_Ascent.svg", "heatmap_Pitt.svg", "heatmap_unknown_4.svg", "heatmap_unknown_5.svg"})
        self.assertIn("2 rounds", (self.out / "heatmap_Ascent.svg").read_text(encoding="utf-8"))

    def test_declare_map(self):
        self.doc.pop("map")
        save(self.input, self.doc)
        self.invoke(self.input, self.input, "--map", "Ascent", "--map", "Ascent")
        self.assertEqual(self.load()["heatmaps"], 1)
        self.assertTrue((self.out / "heatmap_Ascent.svg").exists())

    def test_level_conflict(self):
        self.doc["map"] = "Pitt"
        self.invoke(save(self.input, self.doc), "--map", "Ascent", success=False)

    def test_economy_end_values_do_not_imply_a_buy(self):
        data = snapshots()
        for entry in data:
            entry.update(start_money=None, start_loadout_value=None)
        self.invoke(self.input, "--economy", save(self.economy, data))
        self.assertEqual(self.load()["economy_rows"], 10)
        self.assertIn("Credits \u00b7 unavailable", (self.out / "summary_card.md").read_text(encoding="utf-8"))
        self.assertEqual(self.database().execute("SELECT sum(end_money) FROM economy").fetchone(), (0,))

    def test_complete_start_values_feed_metrics_and_summary(self):
        self.doc["rounds"][0]["pistol_round"] = True
        self.invoke(save(self.input, self.doc), "--economy", self.economy)
        team = self.load("tactical_metrics.json")["matches"][0]["teams"][0]
        self.assert_fields(team["economy"]["pistol"], eligible=1, observed=1, pct=100)
        self.assertIn("4000", (self.out / "summary_card.md").read_text(encoding="utf-8"))

    def test_null_buy_and_credit_fields_allow_external_snapshots(self):
        self.doc["economy"] = None
        self.doc["rounds"][0].update(starting_economy=None, credits=None, equipment=None)
        self.invoke(save(self.input, self.doc), "--economy", self.economy)
        self.assertIn("4000", (self.out / "summary_card.md").read_text(encoding="utf-8"))

    def test_report_economy_companion(self):
        report = self.report()
        save(report / "economy.json", {"round_snapshots": snapshots()})
        self.invoke(report, "--economy", self.economy, success=False)
        self.invoke(report)
        self.assertEqual(self.load()["economy_rows"], 10)

    def test_ndjson_and_partial_buy(self):
        path = self.root / "buy.ndjson"
        path.write_text(json.dumps(snapshots()[0]) + "\n", encoding="utf-8")
        self.invoke(self.input, "--economy", path)
        self.assertEqual(self.load()["economy_rows"], 1)
        self.assertIn("Equipment \u00b7 unavailable", (self.out / "summary_card.md").read_text(encoding="utf-8"))

    def test_wrong_economy_build_refused(self):
        self.doc["replay_build"] = "first"
        save(self.economy, dict(build="second", round_snapshots=snapshots()))
        self.invoke(save(self.input, self.doc), "--economy", self.economy, success=False)

    def test_diff_reports_attack_conversion(self):
        self.doc["rounds"][0].update(winning_team="Red", winning_role="defender")
        candidate = save(self.root / "candidate", self.doc)
        self.invoke(self.input, candidate)
        pair, = self.load("diff.json")["comparisons"]
        self.assertEqual(pair["baseline"]["attack_win_pct"], 100)
        self.assertEqual(pair["candidate"]["attack_win_pct"], 0)

    def test_duplicate_snapshots_refused(self):
        self.invoke(self.input, "--economy", save(self.economy, snapshots() * 2), success=False)

    def test_inline_starting_economy(self):
        self.doc["rounds"][0].update(starting_economy=snapshots(), pistol_round=True)
        self.invoke(save(self.input, self.doc))
        self.assertEqual(self.load()["economy_rows"], 10)

    def test_session_diff_pools_prior_inputs_without_identity_joins(self):
        self.invoke(self.input, "--baseline", self.empty, "--baseline", self.empty)
        report = self.load("diff.json")
        self.assertEqual(report["mode"], "sessions")
        pair, = report["comparisons"]
        self.assert_fields(pair["baseline"], matches=2, kast_pct=None)
        self.assert_fields(pair["candidate"], matches=1, rounds_eligible=1)
        self.assertFalse(pair["equivalent"])
        self.assertEqual(self.load()["matches"], 1)

    def test_prior_anonymous_pack_as_baseline(self):
        prior = self.root / SECRET
        self.invoke(self.empty, self.input, out=prior)
        self.input.unlink()
        self.invoke(self.empty, "--baseline", prior)
        pair, = self.load("diff.json")["comparisons"]
        self.assert_fields(pair["baseline"], matches=2, rounds_eligible=1)
        self.assert_fields(pair["candidate"], matches=1, rounds_eligible=0)
        self.private((self.out / "diff.json").read_bytes())

    def test_invalid_prior_pack_refused_before_publication(self):
        prior = self.root / "prior"
        self.invoke(self.empty, out=prior)
        save(prior / "manifest.json", dict(schema="vrfkit.session_analytics", matches=2, anonymous=True))
        self.invoke(self.empty, "--baseline", prior, success=False)
        self.assertFalse(self.out.exists())

    def test_adjacent_diff_includes_nulls(self):
        self.invoke(self.empty, self.empty, self.input)
        result = self.load("diff.json")
        self.assertEqual(result["mode"], "adjacent")
        same, changed = result["comparisons"]
        self.assertTrue(same["equivalent"])
        self.assert_fields(changed, baseline_match=2, candidate_match=3, equivalent=False)
        self.assertIsNone(changed["baseline"]["adr"])

    def test_cli_without_site_packages(self):
        process = subprocess.run([sys.executable, "-S", "-W", "error", session.__file__, self.input,
                                  self.report(), "-o", self.out, "--csv", "--ndjson", "--lang", "ko"],
                                 capture_output=True, cwd=self.root)
        self.assertEqual((process.returncode, process.stdout, process.stderr), (0, b"", b""))
        self.assertEqual(self.load()["matches"], 2)

    def test_no_private_diagnostics(self):
        for args in ([], [self.input, "--lang", SECRET], [self.input, "--map", SECRET],
                     [self.input, self.empty, "--economy", self.economy],
                     [self.input, "--match-report", self.empty], ["--bad", SECRET]):
            with self.assert_cli_rejected() as err:
                run_cli(session.main, *args, "-o", self.out)
            self.private(err.getvalue().encode())
        for raw in (b'{"a":1,"a":2}', b'{"secret":NaN}', b'\xff', b'{}', b'[1]'):
            self.input.write_bytes(raw)
            self.invoke(self.input, success=False)
        self.assertFalse(self.out.exists())

    def test_late_failure_removes_stage_and_preserves_empty_output(self):
        self.out.mkdir()
        files = set(self.root.iterdir())
        self.invoke(self.input, "--baseline", self.root / SECRET, success=False)
        self.assertEqual(set(self.root.iterdir()), files)
        self.assertEqual(list(self.out.iterdir()), [])

    def test_rename_failure_after_complete_staging(self):
        def fail(stage, out):
            self.assertTrue((stage / "manifest.json").is_file())
            self.assertTrue((stage / "export.sqlite").is_file())
            self.assertFalse(out.exists())
            raise OSError(SECRET)

        before = set(self.root.iterdir())
        with mock.patch.object(session.os, "replace", side_effect=fail) as rename:
            self.invoke(self.input, success=False)
        rename.assert_called_once()
        self.assertEqual(set(self.root.iterdir()), before)

    def test_table_failure_rolls_back(self):
        with mock.patch.object(session.export_formats, "write_tables", side_effect=OSError(SECRET)):
            self.invoke(self.input, "--csv", success=False)
        self.assertFalse(self.out.exists())

    def test_existing_pack_and_other_data_preserved(self):
        self.invoke(self.input)
        previous = {p.name: p.read_bytes() for p in self.out.iterdir()}
        self.invoke(self.empty, success=False)
        self.assertEqual({p.name: p.read_bytes() for p in self.out.iterdir()}, previous)
        self.invoke(self.empty, out=self.input, success=False)
        self.assertEqual(json.loads(self.input.read_bytes()), self.doc)

    def test_destination_inside_report_refused(self):
        report = self.report()
        self.invoke(report, out=report / "pack", success=False)
        self.assertFalse((report / "pack").exists())
