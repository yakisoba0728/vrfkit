"""Verify complete, withheld and interrupted match report publications."""
from concurrent.futures import CancelledError
import hashlib
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import threading
import unittest
from unittest.mock import patch

import pyarrow as pa
import pyarrow.parquet as pq

from tests.support.tactics import tactical_export
from vrfkit_tools.analytics import aggregate_matches, load_match
from vrfkit_tools.core.errors import ConflictError
from vrfkit_tools.extract import _match_report as report, match_report
from vrfkit_tools.parquet._io import MAIN, PACKAGE
from vrfkit_tools.wire import InputError


class MatchReportTests(unittest.TestCase):
    def setUp(self):
        folder = TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.base = Path(folder.name).resolve()
        self.root = tactical_export(self.base / "source")
        self.out = self.base / "result"

    def test_full_report_and_canonical_source_map(self):
        result = match_report(str(self.root), out=str(self.out))
        self.assertFalse(result.problems)
        self.assertEqual(result.view, "match_report")
        receipt = json.loads((self.out / "receipt.json").read_bytes())
        doc = json.loads((self.out / "match.json").read_bytes())
        self.assertEqual(doc["coverage"], receipt["coverage"])
        self.assertEqual(receipt["input_sha256_before"], receipt["input_sha256_after"])
        self.assertEqual(set(receipt["input_sha256_before"]), set(MAIN))
        self.assertEqual(len(receipt["output_sha256"]), 11)
        self.assertEqual(result.output_sha256, {p.name: hashlib.sha256(p.read_bytes()).hexdigest() for p in self.out.iterdir()})
        self.assertEqual(receipt["output_sha256"], {k: v for k, v in result.output_sha256.items() if k != "receipt.json"})
        self.assertEqual(list(receipt["source_sha256"]), sorted(receipt["source_sha256"]))
        for name, seal in receipt["source_sha256"].items():
            self.assertFalse(Path(name).is_absolute())
            self.assertNotIn("__pycache__", name)
            self.assertEqual(seal, hashlib.sha256((PACKAGE / name).read_bytes()).hexdigest())
        self.assertIn("extract/_match_report.py", receipt["source_sha256"])
        for key in ("players", "rounds"):
            self.assertEqual(doc[key], pq.read_table(self.out / f"{key}.parquet").to_pylist())
        table = pq.read_table(self.out / "player_rounds.parquet")
        self.assertEqual(table.column("first_contacts").type, pa.int64())
        self.assertEqual(table.column("round_number").type, pa.int32())
        self.assertEqual(table.column("team_won").to_pylist(), [True, False])
        self.assertEqual(table.column("enemy_damage_taken_by_targets").to_pylist(), [55., 0.])
        self.assertEqual(table.column("penalized_rounds").to_pylist(), [0, 1])
        self.assertEqual(doc["confirmed_played_rounds"], 1)
        self.assertEqual(doc["teams"], doc["confirmed_teams"])

    def test_missing_result_retains_distinct_denominators(self):
        match_report(tactical_export(self.root, with_result=False), out=self.out)
        doc = json.loads((self.out / "match.json").read_bytes())
        self.assertEqual(doc["played_rounds"], 1)
        self.assertEqual(doc["confirmed_played_rounds"], 0)
        self.assertEqual(doc["players"][0]["confirmed_attacking_rounds"], 0)
        self.assertEqual(doc["players"][0]["attacking_rounds"], 1)
        self.assertIsNone(doc["players"][0]["last_score"])
        self.assertEqual(doc["coverage"]["unknown_round_winner"], 1)

    def test_published_receipt_can_be_pooled_without_relaxing_the_schema(self):
        match_report(self.root, out=self.out)
        source = self.out / "receipt.json"
        receipt = json.loads(source.read_bytes())
        self.assertNotIn("with_checkpoints", receipt)
        totals = aggregate_matches([self.out, load_match(self.out)])["totals"]
        self.assertEqual((totals["confirmed"], totals["distinct"], totals["duplicates"]), (1, 1, 1))
        receipt["with_checkpoints"] = False
        source.write_text(json.dumps(receipt), encoding="utf-8")
        with self.assertRaises(ConflictError):
            aggregate_matches(self.out)

    def test_withholding_preserves_only_diagnostic_streams(self):
        result = match_report(tactical_export(self.root, bad=True), out=self.out)
        self.assertTrue(result.problems)
        self.assertEqual(result.counts["analysis_withheld"], 1)
        self.assertEqual(len(list(self.out.iterdir())), 8)
        self.assertFalse((self.out / "match.json").exists())
        self.assertFalse(list(self.out.glob("*.parquet")))
        self.assertEqual((self.out / "rounds.ndjson").stat().st_size, 0)
        self.assertEqual(json.loads((self.out / "rejections.ndjson").read_bytes())["source"], "damage")

    def test_cancellation_marker_before_read(self):
        flag = self.base / "stop"
        flag.touch()
        with self.assertRaises(CancelledError):
            match_report(self.root, out=self.out, cancel_file=flag)
        self.assertFalse(self.out.exists())

    def test_interrupt_during_parquet_write_removes_staging(self):
        stop = threading.Event()
        original = report.write_table

        def interrupt(path, records, layout):
            original(path, records, layout)
            stop.set()

        with patch.object(report, "write_table", interrupt), self.assertRaises(CancelledError):
            match_report(self.root, out=self.out, cancel=stop)
        self.assertEqual(list(self.base.iterdir()), [self.root])
        self.assertFalse(match_report(self.root, out=self.out).problems)

    def test_change_after_receipt_refuses_publication(self):
        original = report._directory

        def mutate(path, *args, **kwargs):
            prepare = original(path, *args, **kwargs)

            def seal(after):
                files = prepare(after)
                (path / "player_rounds.parquet").write_bytes(b"corrupt")
                return files

            return seal

        with patch.object(report, "_directory", mutate), self.assertRaises(InputError):
            match_report(self.root, out=self.out)
        self.assertEqual(list(self.base.iterdir()), [self.root])

    def test_changed_implementation_refuses_publication(self):
        with patch.object(report, "source_hashes", side_effect=({"one.py": "1"}, {"one.py": "2"})):
            with self.assertRaisesRegex(InputError, "implementation"):
                match_report(self.root, out=self.out)
        self.assertFalse(self.out.exists())
