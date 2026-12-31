"""Keep event identities and main/checkpoint scopes independent in the ultimate ledger."""
from __future__ import annotations

import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest

from tests.support.evidence import actor, export, write
from tests.support.match import IDENTITY, STATE, balance_export, observed, pair, points, snapshot
from vrfkit_tools.cli.bridge import REPO
from vrfkit_tools.extract import write_view
from vrfkit_tools.extract.ultimate_balance import build
from vrfkit_tools.parquet import Export
from vrfkit_tools.parquet.events import event_issue
from vrfkit_tools.parquet.ultimate_points import History, steps
from vrfkit_tools.wire import WireError


class BalanceTests(unittest.TestCase):
    def setUp(self):
        reserve = TemporaryDirectory()
        self.addCleanup(reserve.cleanup)
        self.work = Path(reserve.name)
        self.root = self.work / "raw"

    def test_review_envelope_and_operands(self):
        balance_export(self.root)
        target = self.work / "out"
        script = REPO / "tools" / "extract_ultimate_balance.py"
        proc = subprocess.run([sys.executable, "-I", "-B", script, "--export-dir", self.root, "--out-dir", target],
                              cwd=self.work, env=dict(os.environ, OPENBLAS_NUM_THREADS="1"), capture_output=True, timeout=60)
        self.assertEqual(proc.returncode, 0, proc.stderr)
        receipt = json.loads((target / "receipt.json").read_bytes())

        def digest(path):
            return hashlib.sha256(path.read_bytes()).hexdigest()

        def records(key):
            return [json.loads(line) for line in (target / (key + ".ndjson")).read_bytes().splitlines()]

        inputs = ["manifest.json", "actors.parquet", "fields.parquet", "events.parquet", "net_guids.parquet"]
        self.assertEqual(receipt["input_sha256_before"], {name: digest(self.root / name) for name in inputs})
        self.assertEqual(receipt["input_sha256_after"], receipt["input_sha256_before"])
        self.assertEqual(receipt["source_sha256"], {script.name: digest(script)})
        keys = ("writes", "balances", "uses", "spans", "snapshots")
        expected = {name + ".ndjson": digest(target / (name + ".ndjson")) for name in keys}
        self.assertEqual(receipt["output_sha256"], expected)
        self.assertEqual([receipt["counts"][name] for name in keys], [7, 3, 2, 1, 0])
        counts = receipt["counts"]
        self.assertEqual((counts["grants"], counts["removed"], counts["last_held"]), (9, 9, 0))
        self.assertEqual((counts["first_write_grants"], counts["first_write_removed"]), (6, 9))
        self.assertEqual((counts["half_near_switch"], counts["repeated_debit"]), (1, 1))
        self.assertEqual(counts["distinct_payload_repeated_debit"], 0)
        a, b = records("uses")
        self.assertEqual([a["payload_index"], b["payload_index"]], [0, 1])
        self.assertEqual((a["phase"], a["player_state_net_guid"]), (4, 6))
        self.assertEqual(a["evidence"]["true_row_ordinals"], [records("writes")[3]["physical_row_ordinal"]])
        self.assertEqual(a["evidence"]["held_decrease_row_ordinals"], [records("writes")[5]["physical_row_ordinal"]])
        span, = records("spans")
        self.assertEqual((span["event_row_ordinals"], span["active_event_row_ordinals"]), ([2, 3], []))
        self.assertIsNone(records("balances")[0]["first_write"]["grant"])

    def test_counter_scope_and_suppression(self):
        rows = [points(201, 3, 300), points(202, 3, 300), points(200, True, 650), points(200, False, 700)]
        report = build(Export.open(balance_export(self.root, fields=rows)))
        event = report.streams["uses"][0]
        self.assertTrue(event["evidence"]["prior_flag"])
        self.assertFalse(event["evidence"]["corroborated"])
        self.assertEqual(report.streams["spans"][0]["active_event_row_ordinals"], [])
        rows += [points(201, 2, 800), points(201, 1, 800)]
        report = build(Export.open(balance_export(self.root, fields=rows)))
        self.assertIn("timestamp_collision", report.problems)
        self.assertEqual(report.counts["timestamp_collision"], 1)
        self.assertEqual(report.counts["players"], 0)
        self.assertEqual(sum(report.metadata["rejection_reasons"].values()), report.counts["rejected"])

    def test_checkpoint_one_ms_and_duplicate_controls(self):
        def load(saved):
            cp = snapshot(IDENTITY, saved, [actor(6, STATE)])
            return build(Export.open(balance_export(self.root, **cp)), with_checkpoints=True)

        report = load([points(201, 0, 729)])
        row, = report.streams["snapshots"]
        self.assertEqual(row["result"], "cp_next_one")
        self.assertFalse(row["through_equal"])
        self.assertTrue(row["next_one_equal"])
        self.assertTrue(load([points(201, 3, 729)]).streams["snapshots"][0]["overshoot"])
        self.assertIn("cp_duplicate", load([points(201, 3, 728)] * 2).problems)
        self.assertIn("cp_gap", load([points(201, 2, 740)]).problems)

    def test_clock_refusals_and_stale_links(self):
        marker = observed("characterUltimateUsed", 700, 8)
        for key, value, reason in [("word0", 0, "payload_words"), ("payload_tag", True, "payload_tag"),
                                   ("payload_size", 2, "payload_size"), ("time2", 699, "payload_time")]:
            self.assertEqual(event_issue({**marker, key: value}, marker["group"]), reason)
        changed = pair(state=6, pawn=12, stamp=700)[0]
        report = build(Export.open(balance_export(self.root, fields=[changed])))
        self.assertEqual(report.metadata["rejection_reasons"], {"ultimate_body": 2})
        write(self.root, "events", [observed("roundStarted", 100, 1)])
        with self.assertRaisesRegex(WireError, "ability_round"):
            build(Export.open(self.root))

    def test_pair_adjacency_and_order(self):
        rows = [dict(r, physical_row_ordinal=i, status="decoded", value=r["value_i64"])
                for i, r in enumerate([points(201, 3, 300), points(202, 3, 300), points(201, 1, 400)])]
        self.assertEqual(list(steps(rows))[1]["removed"], 2)
        rows[1]["physical_row_ordinal"] = 3
        self.assertEqual(next(steps(rows))["status"], "nonadjacent_pair")
        rows[2]["time_ms"] = 150
        self.assertEqual(len(History(rows, steps(rows)).unordered), 1)

    def test_all_streams_present_when_empty(self):
        out = self.work / "out"
        write_view(export(self.root), view="ultimate_balance", out=out)
        self.assertEqual(len(list(out.glob("*.ndjson"))), 5)
        self.assertFalse(any(p.stat().st_size for p in out.glob("*.ndjson")))
