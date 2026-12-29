"""View routes, option scopes, cancellation and evidence withholding."""
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

import pyarrow.parquet as pq

from tests.support.commands import dispatch
from tests.support.tactics import tactical_export


class ExtractCommands(unittest.TestCase):
    def setUp(self):
        workspace = TemporaryDirectory()
        self.addCleanup(workspace.cleanup)
        self.base = Path(workspace.name)
        self.root = tactical_export(self.base / "source")
        self.out = self.base / "result"

    def test_supported_view_spellings(self):
        self.assertEqual(dispatch("extract", self.root, "--view", "rounds", "-o", self.out)[0], 0)
        self.assertEqual(pq.read_table(self.out).num_rows, 1)
        self.assertEqual(dispatch("extract", "match-observations", "--export", self.root, "--out", self.out)[0], 0)
        self.assertIn("provenance", json.loads(self.out.read_bytes()))
        self.assertEqual(dispatch("extract", "combat", self.root, "--out-dir", self.base / "combat")[0], 0)
        self.assertTrue((self.base / "combat" / "receipt.json").is_file())
        self.assertEqual(dispatch("audit", "shims", "--check")[0], 0)

    def test_invalid_view_and_ambiguous_paths(self):
        for args in [("round", self.root), ("rounds", self.root, "--tracks", self.out),
                     ("rounds", self.root, "--with-checkpoints"), ("rounds", self.root, "--export", self.root),
                     ("rounds",), ("--export", self.root), (self.root, "--view", "lives", "--strict")]:
            status, _, err = dispatch("extract", *args, "--out", self.out)
            self.assertEqual(status, 2)
            self.assertNotIn(str(self.base), err)
            self.assertFalse(self.out.exists())

    def test_match_report_cancelled_and_success(self):
        signal = self.base / "stop"
        signal.touch()
        status, _, err = dispatch("match-report", self.root, "--out", self.out, "--cancel-file", signal)
        self.assertEqual(status, 1)
        self.assertIn("cancelled", err)
        self.assertFalse(self.out.exists())
        signal.unlink()
        self.assertEqual(dispatch("match-report", "--export-dir", self.root,
                                  "--out-dir", self.out, "--cancel-file", signal)[0], 0)
        self.assertTrue((self.out / "match.json").is_file())

    def test_match_report_withheld(self):
        self.assertEqual(dispatch("match-report", tactical_export(self.root, bad=True), "-o", self.out)[0], 1)
        self.assertFalse((self.out / "match.json").exists())
        receipt = json.loads((self.out / "receipt.json").read_bytes())
        self.assertEqual(receipt["counts"]["analysis_withheld"], 1)
