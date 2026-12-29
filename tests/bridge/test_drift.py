"""Exercise both source checks while the real adapters run in disposable trees."""

import shutil
import subprocess
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

from vrfview_bridge import review_adapter, review_receipts

from tests.bridge.support import ROOT, bridge_env, isolated
from tests.support.evidence import BUILD
from tests.support.match import balance_export

# Edit a disposable source exactly when the CLI reads its staged document
# back, or when a typed producer starts reading the export. No timing race.
PROBE = """
from pathlib import Path
import runpy
import sys

change, *command = sys.argv[1:]
init = Path("copy/vrfkit_tools/__init__.py").resolve()
manifest = Path("source/manifest.json").resolve()
typed = Path(command[0]).name == "review_adapter.py"

def observe(event, args):
    global change
    if event == "exec" and Path(args[0].co_filename) == init:
        Path("imported").touch()
    if event != "open" or not change or not isinstance(args[0], str):
        return
    path = Path(args[0])
    staged = path.name == "result" and path.parent.name.startswith(".vrfkit-") and args[1] == "r"
    if (typed and path == manifest) or (not typed and staged):
        target, change = Path(change), ""
        with target.open("ab") as handle:
            handle.write(b"\\n")
        Path("changed").touch()

sys.addaudithook(observe)
sys.argv = command
runpy.run_path(command[0], run_name="__main__")
"""


class DriftTests(unittest.TestCase):
    def setUp(self):
        self.work = Path(self.enterContext(TemporaryDirectory())).resolve()
        self.root = balance_export(self.work / "source")
        self.package = self.work / "copy" / "vrfkit_tools"
        shutil.copytree(ROOT / "vrfkit_tools", self.package, ignore=shutil.ignore_patterns("__pycache__"))
        self.tools = self.package.with_name("tools")
        self.tools.mkdir()
        self.shim = self.tools / "extract_match_observations.py"
        shutil.copyfile(ROOT / "tools" / self.shim.name, self.shim)
        self.out = self.work / "result.json"
        self.cli = (self.shim, "--export", self.root, "--out", self.out)

    def test_stale_package_data_or_shim_never_imports_the_package(self):
        isolated(self.work, "-c", PROBE, "", *self.cli)
        imported = self.work / "imported"
        self.assertTrue(imported.exists())
        imported.unlink()
        self.out.unlink()
        for file, reason in (
            (self.package / "__init__.py", b"differs from adapter pin"),
            (self.package / "contracts" / "routes.v1.json", b"differs from adapter pin"),
            (self.shim, b"differs from the generated template"),
        ):
            with self.subTest(file=file.name):
                original = file.read_bytes()
                file.write_bytes(original + b"\n")
                try:
                    result = isolated(self.work, "-c", PROBE, "", *self.cli, expected=1)
                    self.assertIn(reason, result.stderr)
                    self.assertFalse(imported.exists())
                    self.assertFalse(self.out.exists())
                finally:
                    file.write_bytes(original)

    def test_in_flight_edits_preserve_prior_output(self):
        self.out.write_bytes(b"prior")
        for target in (self.shim, self.package / "cli" / "bridge.py"):
            with self.subTest(file=target.name):
                original = target.read_bytes()
                try:
                    result = isolated(self.work, "-c", PROBE, target, *self.cli, expected=1)
                    self.assertIn(b"match_observations rejected", result.stderr)
                    self.assertEqual(target.read_bytes(), original + b"\n")
                    self.assertEqual(self.out.read_bytes(), b"prior")
                    self.assertFalse(list(self.work.glob(".vrfkit-*")))
                finally:
                    target.write_bytes(original)

    def test_typed_producer_rechecks_before_returning_a_receipt(self):
        script = self.tools / "ability_lineage.py"
        shutil.copyfile(ROOT / "tools" / script.name, script)
        result = isolated(self.work, "-c", PROBE, script, review_adapter.__file__,
                          "ability_lineage", self.tools, self.root, self.out, expected=1)
        self.assertTrue((self.work / "changed").exists())
        self.assertIn(b"differs from the generated template", result.stderr)
        self.assertFalse(self.out.exists())

    def test_consumer_rejects_a_source_change_after_successful_exit(self):
        provenance = {"build": BUILD, "extractors": {}}
        reports = review_receipts.ReviewReports(self.root, self.tools, provenance)
        run = subprocess.run

        def change_after_exit(*args, **kwargs):
            proc = run(*args, **kwargs, timeout=90)
            self.assertEqual(proc.returncode, 0)
            with self.shim.open("ab") as file:
                file.write(b"\n")
            return proc

        with patch.object(subprocess, "run", side_effect=change_after_exit) as child:
            data = reports.run(bridge_env())
        child.assert_called_once()
        self.assertEqual(provenance["extractors"]["match_observations"], {"status": "invalid"})
        self.assertNotIn("match_observations", data)
