"""Anonymous, closed gameplay and report graphs for the pooling service."""

from __future__ import annotations

import hashlib
import io
import json
import os
import unittest
from contextlib import redirect_stderr
from fractions import Fraction
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

from vrfkit_tools import cli
from vrfkit_tools.analytics import aggregate, aggregate_matches, load_match, schema
from vrfkit_tools.core.errors import ConflictError, InputOutputError, LimitError, UsageError

BUILD = "++Ares-Core+release-13.11"


def gameplay(*changes):
    document = {name: [] for name in schema.G_ARRAYS}
    document.update(
        schema_version=1,
        replay_build=BUILD,
        counts=dict.fromkeys(schema.G_COUNTS, 0),
        coverage={
            "block_verdict": "passed",
            "skipped_checkpoints": 0,
            "partial_rows": 0,
            "decode_errors": 0,
            "unknown_events": 0,
            "team_reports_supported": True,
            "kill_data_supported": True,
            "kill_data_parents": 0,
        },
    )
    for i, extra in enumerate(changes):
        start = (i + 1) * 1000
        row = dict.fromkeys(schema.G_ROUND)
        row.update(
            round_ordinal=i,
            round_number=i,
            reset_ms=start,
            open_ms=start,
            start_ms=start + 20,
            native_start_ms=start + 20,
            buy_end_ms=start + 100,
            post_round_ms=start + 950,
            result="elimination",
            winning_team="Blue",
            winning_role="attacker",
            attacker_team="Blue",
            switch_events=0,
        )
        row.update(extra)
        if document["rounds"]:
            document["rounds"][-1]["next_open_ms"] = start
        document["rounds"].append(row)
    document["counts"]["played"] = len(changes)
    return document


def digest(data):
    return hashlib.sha256(data).hexdigest()


def report(root, evidence=b"evidence"):
    # A confirmed round without a plant, witnessed by a buy phase and participant update.
    counts = dict.fromkeys(schema.REPORT_COUNTS, 0)
    counts.update(rounds=1, signals=1)
    shared = dict.fromkeys(schema.SHARED)
    shared.update(
        round_number=0,
        start_ms=10,
        buy_end_ms=30,
        post_round_ms=400,
        winning_team="Blue",
        attacker_team="Blue",
        winning_role="attacker",
        result="elimination",
        has_played_result=True,
        score_award=False,
        result_index=0,
        unlinked_live_death=False,
        live_deaths=0,
        live_enemy_kills=0,
        trades=0,
        live_ultimate_true_runs=0,
        live_ultimate_rises=0,
        live_ultimate_matches=0,
        live_ultimate_events=0,
        live_distinct_ultimate_payloads=0,
    )
    detail = dict.fromkeys(schema.DETAIL_ONLY) | shared
    detail.update(
        round_ordinal=0,
        start_event_ordinal=1,
        objective_event_ordinals={"plant_ms": None, "defuse_ms": None, "explode_ms": None},
        penalty_updates=[],
        players_at_buy_end=[],
        buy_end_row_ordinal=9,
    )
    signals = {"first_row_ordinal": 9, "name": "MulticastSetPhase", "value": 4, "time_ms": 30}
    common = {
        "team": "Red",
        "played_round_wins": 0,
        "attack_rounds": 0,
        "defense_rounds": 1,
        "attack_wins": 0,
        "defense_wins": 0,
        "opening_kills": 0,
        "opening_wins": 0,
        "openers_traded": 0,
        "plants": 0,
        "plants_faced": 0,
        "plant_wins": 0,
        "retakes": 0,
        "plants_outnumbered": 0,
        "plant_wins_outnumbered": 0,
        "plants_faced_outnumbered": 0,
        "retakes_outnumbered": 0,
    }
    teams = [
        common,
        dict(common, team="Blue", attack_rounds=1, defense_rounds=0, played_round_wins=1, attack_wins=1),
    ]
    header = {
        "schema_version": 1,
        "replay_build": BUILD,
        "counts": counts,
        "coverage": dict.fromkeys(schema.COVERAGE, 0),
    }
    match = dict(
        header,
        played_rounds=1,
        started_rounds=1,
        started_awards=0,
        confirmed_played_rounds=1,
        score_awards=0,
        awarded_unplayed=0,
        unknown_results=0,
        teams=teams,
        confirmed_teams=teams,
        players=[],
        rounds=[dict.fromkeys(schema.COMPACT_ONLY) | shared],
    )
    for key in schema.TABLES:
        (root / key).write_bytes(b"table")
    for key in schema.STREAMS:
        entry = {"signals": signals, "rounds": detail}.get(key)
        (root / (key + ".ndjson")).write_text(json.dumps(entry) + "\n" if entry else "", encoding="utf-8")
    (root / "match.json").write_text(json.dumps(match), encoding="utf-8")
    source = dict.fromkeys(schema.SOURCE_COUNTS, 0)
    source.update(played_rounds=1, started_rounds=1, participant_updates=1, phases=1)
    participants = dict.fromkeys(schema.PARTICIPANTS, 0)
    participants.update(updates=1, round_events=1, round_numbers=1)
    inputs = dict.fromkeys(schema.INPUTS, digest(evidence))
    manifest = dict(
        header,
        trade_window_ms=5000,
        ultimate_window_ms=100,
        source_counts=source,
        participant_counts=participants,
        input_sha256_before=inputs,
        input_sha256_after=inputs,
        source_sha256={"producer.py": digest(b"producer")},
        rejection_reasons={},
        output_sha256={key: digest((root / key).read_bytes()) for key in schema.OUTPUTS},
    )
    (root / "receipt.json").write_text(json.dumps(manifest), encoding="utf-8")
    return digest(aggregate.canonical(manifest["source_sha256"]))


class AggregateTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(TemporaryDirectory())).resolve()
        self.source = self.root / "canary-input"
        self.output = self.root / "result"
        self.doc = gameplay(
            {
                "plant_ms": 1200,
                "result": "defuse",
                "winning_team": "Red",
                "winning_role": "defender",
                "defuse_ms": 1600,
                "defuse_reached_half": True,
            },
            {"plant_ms": 2300},
            {},
        )
        self.write()

    def write(self):
        self.source.write_text(json.dumps(self.doc), encoding="utf-8")

    def test_denominators_and_duplicate_recording(self):
        summary = aggregate_matches([self.source, str(self.source)], output=self.output)
        self.assertEqual(self.output.read_bytes(), aggregate.canonical(summary) + b"\n")
        if os.name == "posix":
            self.assertEqual(self.output.stat().st_mode & 0o777, 0o600)
        self.assertEqual(summary["totals"]["duplicates"], 1)
        self.assertEqual(summary["totals"]["confirmed"], 3)
        rates = {item["key"]: item for item in summary["cells"]}
        self.assertEqual(aggregate.percentage(rates["plant"]), Fraction(200, 3))
        self.assertEqual(aggregate.percentage(rates["retake"]), 50)
        self.assertEqual(rates["half"]["reasons"], {"missing_section": 1})
        self.assertEqual(rates["half"]["excluded"], 1)
        self.assertNotIn(self.source.name, json.dumps(summary))
        with self.assertRaises(ConflictError):
            aggregate_matches([self.source] * 2, duplicates="error")
        with self.assertRaises(ConflictError):
            aggregate_matches([self.source] * 2, teams={1: "Blue", 2: "Red"})

    def test_shared_catalog_columns_do_not_pool_distinct_regional_branches(self):
        inputs = []
        for label in ("13.10", "china-13.10"):
            self.doc["replay_build"] = "++Ares-Core+release-" + label
            source = self.root / label
            source.write_text(json.dumps(self.doc), encoding="utf-8")
            inputs.append(source)
        summary = aggregate_matches(inputs)
        self.assertEqual({row["build"] for row in summary["cells"]}, {"13.10", "china-13.10"})
        self.doc["replay_build"] = "++Ares-Core+release-china-13.07"
        self.write()
        with self.assertRaises(ConflictError):
            aggregate_matches(self.source)

    def test_duplicate_whole_measurements_do_not_change_source_or_team_selection(self):
        self.doc["rounds"][0].update(plant_x=1, plant_y=0, plant_z=2)
        self.write()
        self.doc["rounds"][0].update(plant_x=1.0, plant_y=-0.0)
        equivalent = self.root / "equivalent"
        equivalent.write_text(json.dumps(self.doc), encoding="utf-8")
        original = json.dumps(self.doc)
        for source in (equivalent, load_match(equivalent), load_match(self.doc)):
            totals = aggregate_matches([self.source, source])["totals"]
            self.assertEqual((totals["distinct"], totals["duplicates"]), (1, 1))
            with self.assertRaises(ConflictError):
                aggregate_matches([self.source, source], teams={1: "Red", 2: "Blue"})
        self.assertEqual(json.dumps(self.doc), original)
        self.doc["rounds"][0]["plant_x"] = 1.125
        self.assertEqual(aggregate_matches([self.source, load_match(self.doc)])["totals"]["distinct"], 2)

    def test_scope_and_witness(self):
        options = {"format": "compare", "role": "attack", "metrics": "plant,win", "teams": {1: "Blue"}}
        first = aggregate_matches(self.source, **options)
        self.doc["rounds"][1]["plant_ms"] = None
        self.write()
        second = aggregate_matches(self.source, **options)
        self.assertEqual(aggregate.delta(first, second, "plant"), Fraction(-100, 3))
        self.doc["counts"]["unplaced_spike_events"] = 1
        self.write()
        missing = aggregate_matches(self.source, **options)
        self.assertIsNone(aggregate.delta(first, missing, "plant"))
        self.assertEqual(missing["metrics"]["plant"]["unknown"], 3)
        self.assertEqual(missing["metrics"]["win"]["eligible"], 3)
        with self.assertRaises(UsageError):
            aggregate_matches(self.source, format="compare")
        with self.assertRaises(UsageError):
            aggregate_matches(self.source, output=self.source)

    def test_graph_errors_fail_closed(self):
        row = self.doc["rounds"][0]
        for key, value in (
            ("round_number", 1),
            ("round_ordinal", True),
            ("next_open_ms", None),
            ("buy_end_ms", 900),
            ("plant_custody_index", 1),
            ("plant_ms", 2000),
            ("winning_team", "Blue"),
            ("plant_site", 9),
            ("defuse_reached_half", 1),
        ):
            with self.subTest(key=key), patch.dict(row, {key: value}):
                self.write()
                with self.assertRaises(ConflictError):
                    aggregate_matches(self.source, output=self.output)
                self.assertFalse(self.output.exists())

    def test_changed_evidence_and_competing_output(self):
        check = aggregate.unchanged

        def change(checks):
            self.source.write_bytes(b"{}")
            check(checks)

        with patch.object(aggregate, "unchanged", change), self.assertRaises(ConflictError):
            aggregate_matches(self.source, output=self.output)
        self.write()
        self.assertFalse(self.output.exists())
        link = os.link

        def collide(src, dest):
            Path(dest).write_bytes(b"preserve")
            link(src, dest)

        with patch.object(os, "link", collide), self.assertRaises(InputOutputError):
            aggregate_matches(self.source, output=self.output)
        self.assertEqual(self.output.read_bytes(), b"preserve")
        self.assertEqual(set(self.root.iterdir()), {self.source, self.output})

    def test_byte_budget_covers_all_members_of_each_report_separately(self):
        sources = [self.root / name for name in ("first", "second")]
        sizes = []
        for directory in sources:
            directory.mkdir()
            approved = report(directory, directory.name.encode())
            sizes.append(sum(path.stat().st_size for path in directory.iterdir()))
        with patch.object(aggregate, "_source_digests", return_value={approved}):
            with patch.object(aggregate, "MAX_INPUT", max(sizes) + 1):
                totals = aggregate_matches(sources)["totals"]
                self.assertEqual((totals["confirmed"], totals["duplicates"]), (2, 0))
            with patch.object(aggregate, "MAX_INPUT", max(sizes) - 1), self.assertRaises(LimitError):
                aggregate_matches(sources)

    def test_receipt_binds_signal_table_and_producer(self):
        approved = report(self.root)
        with self.assertRaises(ConflictError):
            aggregate_matches(self.root)
        with patch.object(aggregate, "_source_digests", return_value={approved}):
            self.assertEqual(aggregate_matches(self.root)["totals"]["confirmed"], 1)
            for name in ("signals.ndjson", "player_rounds.parquet", "rounds.ndjson"):
                path = self.root / name
                raw = path.read_bytes()
                path.write_bytes(raw + b"\n")
                with self.subTest(name=name), self.assertRaises(ConflictError):
                    aggregate_matches(self.root)
                path.write_bytes(raw)
            receipt = json.loads((self.root / "receipt.json").read_bytes())
            receipt["source_counts"]["phases"] = 2
            (self.root / "receipt.json").write_text(json.dumps(receipt), encoding="utf-8")
            with self.assertRaises(ConflictError):
                aggregate_matches(self.root)

    def test_cli_codes_and_redaction(self):
        def run(expected):
            with redirect_stderr(io.StringIO()) as err:
                status = cli.main(
                    ["aggregate", "--gameplay-json", str(self.source), "--output", str(self.output)]
                )
            self.assertEqual(status, expected)
            self.assertNotIn(self.source.name, err.getvalue())
            self.assertNotIn(str(self.root), err.getvalue())

        with patch.object(aggregate, "MAX_DOCUMENT", 1):
            run(4)
        run(0)
        run(4)
        self.output.unlink()
        for bad in (b'{"x":0,"x":1}', b'{"n":1e-999}', b'{"n":Infinity}', b"{}"):
            self.source.write_bytes(bad)
            run(3)
        self.source.unlink()
        run(4)

    def test_installed_producer_receipt_includes_runtime_contract(self):
        from vrfkit_tools.core.domain_report import package_hashes

        package = self.root / "package"
        (package / "extract").mkdir(parents=True)
        (package / "extract" / "_match_report.py").write_bytes(b"from .. import helpers\n")
        (package / "helpers.py").write_bytes(b"")
        contract = package / "contract.json"
        contract.write_bytes(b"{}")
        reports = self.root / "reports"
        reports.mkdir()
        report(reports)
        receipt = reports / "receipt.json"
        manifest = json.loads(receipt.read_bytes())
        manifest["source_sha256"] = package_hashes(package)
        receipt.write_text(json.dumps(manifest), encoding="utf-8")
        with patch.object(aggregate.io, "PACKAGE", package):
            with patch.object(aggregate, "source_files", side_effect=AssertionError("unexpected import scan")):
                self.assertEqual(aggregate_matches(reports)["totals"]["confirmed"], 1)
            contract.write_bytes(b'{"schema_version":1}')
            with self.assertRaises(ConflictError):
                aggregate_matches(reports)

    def test_scoped_producer_is_checked_once_per_pool_and_rechecked_on_next_read(self):
        package = self.root / "package"
        (package / "extract").mkdir(parents=True)
        (package / "extract" / "_match_report.py").write_bytes(b"from .. import helpers\n")
        helper = package / "helpers.py"
        helper.write_bytes(b"VALUE = 1\n")
        (package / "other.py").write_bytes(b"")
        directory = self.root / "reports"
        directory.mkdir()
        report(directory)
        receipt = directory / "receipt.json"
        manifest = json.loads(receipt.read_bytes())
        manifest["source_sha256"] = {
            name: hashlib.sha256((package / name).read_bytes()).hexdigest()
            for name in ("extract/_match_report.py", "helpers.py")
        }
        receipt.write_text(json.dumps(manifest), encoding="utf-8")
        with patch.object(aggregate.io, "PACKAGE", package):
            with patch.object(aggregate, "source_files", wraps=aggregate.source_files) as discover:
                result = aggregate_matches([directory, directory])
                self.assertEqual(result["totals"]["duplicates"], 1)
                self.assertEqual(discover.call_count, 1)
            helper.write_bytes(b"VALUE = 2\n")
            with self.assertRaises(ConflictError):
                aggregate_matches(directory)

    def test_failed_link_preserves_substituted_staging_file(self):
        temporary = []

        def replace_stage(source, destination):
            stage = Path(source)
            temporary.append(stage)
            stage.rename(self.root / "moved")
            stage.write_bytes(b"foreign")
            raise OSError

        with (
            patch.object(os, "link", replace_stage),
            redirect_stderr(io.StringIO()) as err,
            self.assertRaises(InputOutputError),
        ):
            aggregate_matches(self.source, output=self.output)
        self.assertFalse(self.output.exists())
        self.assertEqual(temporary[0].read_bytes(), b"foreign")
        self.assertIn("cleanup failed", err.getvalue())
        self.assertNotIn(str(self.root), err.getvalue())
