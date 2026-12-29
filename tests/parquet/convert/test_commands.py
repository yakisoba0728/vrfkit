"""Reversible JSONL and valplay package commands."""
import json
from pathlib import Path
import tempfile
import unittest

from tests.support.commands import dispatch
from tests.support.valplay import tied


class ConversionCommands(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.base = Path(work.name)
        self.root = tied(self.base / "input")
        self.out = self.base / "output"

    def test_ci_event_projection_and_field_order(self):
        status, message, error = dispatch("jsonl", self.root, "--table", "events", "--out", self.out)
        self.assertEqual((status, error), (0, ""))
        self.assertIn("2 rows", message)
        header, *events = map(json.loads, self.out.read_bytes().splitlines())
        self.assertEqual(header["table"], "events.parquet")
        self.assertEqual(header["rows"], len(events))
        self.assertEqual(events[0]["values"]["time1"], 100)
        self.assertEqual(dispatch("jsonl", "--export", self.root, "--output", self.out, "--batch-size", 1,
                                  "--columns", "field_name", "time_ms")[0], 0)
        header, first, *_ = map(json.loads, self.out.read_bytes().splitlines())
        self.assertEqual(header["table"], "fields.parquet")
        self.assertEqual(list(first["values"]), ["field_name", "time_ms"])

    def test_valplay_output_and_verbosity(self):
        status, message, error = dispatch("valplay", self.root, "-o", self.out, "-v")
        self.assertEqual((status, error), (0, ""))
        self.assertIn("movement rows", message)
        info = json.loads((self.out / "manifest.json").read_bytes())
        self.assertEqual(info["bundle_schema_version"], 2)
        self.assertEqual(dispatch("valplay", "--export-dir", self.root, "--out-dir", self.out), (0, "", ""))

    def test_wrong_cli_and_invalid_input_have_separate_codes(self):
        for opts in [(), (self.root, "--batch-size", 0), (self.root, "--export", self.root)]:
            self.assertEqual(dispatch("jsonl", *opts, "--out", self.out)[0], 2)
        for command in ("jsonl", "valplay"):
            status, out, err = dispatch(command, self.base / "missing", "--out", self.out)
            self.assertEqual((status, out), (1, ""))
            self.assertNotIn(str(self.base), err)
        self.assertFalse(self.out.exists())
