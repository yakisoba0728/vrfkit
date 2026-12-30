"""Adversarial controls for package isolation, in-flight drift and final publication."""
from __future__ import annotations

import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

from tests.support.isolated import invoke, typed
from tests.support.match import balance_export
from vrfkit_tools.cli.bridge import REPO, SHIMS, check_shims, sync_shims
from vrfkit_tools.extract import _publish, write_view
from vrfkit_tools.extract._model import Report
from vrfkit_tools.wire import InputError


class ProvenanceTests(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.work = Path(tmp.name).resolve()
        self.root = balance_export(self.work / "export")
        self.target = self.work / "result"
        self.copy = self.work / "isolated"
        self.package = self.copy / "vrfkit_tools"
        self.shims = self.copy / "tools"

    def isolate(self):
        shutil.copytree(REPO / "vrfkit_tools", self.package, ignore=shutil.ignore_patterns("__pycache__"))
        self.assertTrue(sync_shims(root=self.copy, write=True))

    def test_exact_pin_framing_and_relocated_snapshot(self):
        self.isolate()
        entry = self.package / "contracts" / "synthetic.txt"
        entry.write_bytes(b"audited runtime data")
        self.assertFalse(sync_shims(root=self.copy))
        sync_shims(root=self.copy, write=True)
        seal = hashlib.sha256()
        for file in sorted(self.package.rglob("*"), key=lambda p: p.relative_to(self.package).as_posix()):
            if file.is_file():
                for part in (file.relative_to(self.package).as_posix().encode(), file.read_bytes()):
                    seal.update(len(part).to_bytes(8, "big"))
                    seal.update(part)
        for shim in SHIMS:
            self.assertIn(f'_PIN = "{seal.hexdigest()}"', (self.shims / shim).read_text("utf-8"))
        (self.work / "vrfkit_tools.py").write_text("raise SystemExit(27)\n", "utf-8")
        invoke("ultimate_balance", self.root, package=self.copy, destination=self.target)
        info = json.loads((self.target / "receipt.json").read_bytes())
        adapter = self.shims / "extract_ultimate_balance.py"
        self.assertEqual(info["source_sha256"], {adapter.name: hashlib.sha256(adapter.read_bytes()).hexdigest()})

    def test_edited_shim_rejected_before_output(self):
        self.isolate()
        script = self.shims / "extract_rounds.py"
        with script.open("ab") as handle:
            handle.write(b"# unrelated modification\n")
        self.assertFalse(sync_shims(root=self.copy))
        invoke("rounds", self.root, package=self.copy, destination=self.target, directory=False, exit_code=1)
        self.assertFalse(self.target.exists())

    def test_cached_bytecode_never_selected_or_imported(self):
        self.isolate()
        directory = self.package / "__pycache__"
        directory.mkdir()
        (directory / "unused.pyc").write_bytes(b"stale")
        self.assertTrue(check_shims(root=self.copy))
        typed("ability_lineage", source=self.root, package=self.copy,
              probe="""
assert bridge._DATA["__init__.py"] is not None
try:
    bridge._DATA["__init__.py"] = b""
except TypeError:
    pass
else:
    raise AssertionError("mutable snapshot")
""")
        (directory / "unused.py").write_text("raise SystemExit(13)\n", encoding="utf-8")
        with self.assertRaises(ValueError):
            check_shims(root=self.copy)
        typed("ability_lineage", source=self.root, package=self.copy, probe="", expect_failure=True)

    def test_preloaded_shadow_and_links_rejected(self):
        self.isolate()
        proc = subprocess.run(
            [sys.executable, "-I", "-B", "-c",
             "import sys, types\nsys.modules['vrfkit_tools'] = types.ModuleType('vrfkit_tools')\n"
             "sys.path.insert(0, sys.argv[1])\nimport ability_lineage", self.shims],
            cwd=self.work, capture_output=True, timeout=30)
        self.assertNotEqual(proc.returncode, 0)
        self.assertIn(b"preloaded package shadow", proc.stderr)
        original = self.package / "__init__.py"
        link = self.package / "shadow.py"
        os.link(original, link)
        with self.assertRaises(ValueError):
            sync_shims(root=self.copy, write=True)
        link.unlink()
        try:
            link.symlink_to(original)
        except OSError:
            return
        with self.assertRaises(ValueError):
            sync_shims(root=self.copy, write=True)
        typed("ability_lineage", source=self.root, package=self.copy, probe="", expect_failure=True)

    def test_typed_rechecks_package_before_return(self):
        self.isolate()
        proc = typed("ability_lineage", source=self.root, package=self.copy, expect_failure=True, probe="""
def moving(*args, **kwargs):
    (bridge._PACKAGE / 'added').write_bytes(b'changed')
    return 32
bridge.build_typed = moving
bridge.build(root)
""")
        self.assertIn(b"adapter or package changed", proc.stderr)
        self.assertTrue((self.package / "added").exists())

    def test_recheck_validates_later_blocks_and_exact_length_of_unimported_data(self):
        self.isolate()
        entry = self.package / "contracts" / "synthetic.bin"
        entry.write_bytes(b"a" * (512 * 1024) + b"end")
        self.assertTrue(sync_shims(root=self.copy, write=True))
        typed("ability_lineage", source=self.root, package=self.copy, probe="""
entry = bridge._PACKAGE / "contracts" / "synthetic.bin"
original = entry.read_bytes()
for changed in (original[:-3] + b"new", original[:-1], original + b"x"):
    bridge._verify()
    entry.write_bytes(changed)
    try:
        bridge._verify()
    except ValueError:
        pass
    else:
        raise AssertionError("accepted a changed package file")
    entry.write_bytes(original)
bridge._verify()
""")

    def test_cli_rechecks_template_before_commit(self):
        self.isolate()
        proc = typed("extract_match_observations", source=self.root, package=self.copy, expect_failure=True, probe="""
from vrfkit_tools.extract import match_observations
build = match_observations.build
def moving(*args, **kwargs):
    result = build(*args, **kwargs)
    with bridge._FILE.open('ab') as output:
        output.write(b'# edit')
    return result
match_observations.build = moving
args = ['--export', str(root), '--out', str(root.parent / 'result')]
raise SystemExit(bridge.bridge_main("match_observations", verify=bridge._verify, argv=args,
                                    sources={bridge._FILE.name: bridge._SELF}))
""")
        self.assertIn(b"FAILED", proc.stderr)
        self.assertTrue((self.shims / "extract_match_observations.py").read_bytes().endswith(b"# edit"))
        self.assertFalse(self.target.exists())

    def test_input_rewrite_rejected_at_final_verification(self):
        for name in ("match_observations", "ultimate_balance"):
            def change():
                with (self.root / "manifest.json").open("ab") as handle:
                    handle.write(b"\n")
            with self.assertRaisesRegex(InputError, "evidence changed"):
                write_view(self.root, view=name, out=self.target, _verify=change)
            self.assertFalse(self.target.exists())

    def test_malformed_receipt_or_extra_stream_prevents_rename(self):
        for name in ("receipt.json", "additional.ndjson", "writes.ndjson"):
            def change(filename=name):
                stage, = self.work.glob(".vrfkit-*/result")
                (stage / filename).write_bytes(b'{"x":5,"x":6}')
            with self.assertRaises(InputError):
                write_view(self.root, view="ultimate_balance", out=self.target, _verify=change)
            self.assertFalse(self.target.exists())

    def test_nested_receipts_share_the_final_input_snapshot(self):
        report = Report({}, {}, nested={"effects": Report({"writes": [{}]}, {})})
        with patch("vrfkit_tools.extract.ultimate_balance.build", return_value=report), \
                patch.object(_publish, "hashes", wraps=_publish.hashes) as snapshots:
            publication = write_view(self.root, view="ultimate_balance", out=self.target)
        self.assertEqual(snapshots.call_count, 2)
        parent = json.loads((self.target / "receipt.json").read_bytes())
        child = json.loads((self.target / "effects" / "receipt.json").read_bytes())
        self.assertEqual(parent["effect_receipt_sha256"], publication.output_sha256["effects/receipt.json"])
        self.assertEqual(parent["input_sha256_before"], child["input_sha256_after"])
        self.assertEqual(parent["input_sha256_before"], parent["input_sha256_after"])

    def test_replaced_nested_directory_is_not_given_a_receipt(self):
        report = Report({}, {}, nested={"effects": Report({}, {})})

        def replace():
            stage, = self.work.glob(".vrfkit-*/result")
            child = stage / "effects"
            child.rename(stage / "prior")
            child.mkdir()

        with patch("vrfkit_tools.extract.ultimate_balance.build", return_value=report), \
                patch.object(_publish, "write_document", wraps=_publish.write_document) as writer, \
                self.assertRaisesRegex(InputError, "directory changed"):
            write_view(self.root, view="ultimate_balance", out=self.target, _verify=replace)
        writer.assert_not_called()
        self.assertFalse(self.target.exists())

    def test_input_rewrite_while_sealing_receipts_refuses_publication(self):
        write = _publish.write_document

        def change(*args):
            digest = write(*args)
            with (self.root / "manifest.json").open("ab") as handle:
                handle.write(b"\n")
            return digest

        with patch.object(_publish, "write_document", change), self.assertRaisesRegex(InputError, "evidence changed"):
            write_view(self.root, view="ultimate_balance", out=self.target)
        self.assertFalse(self.target.exists())

    def test_wrong_stream_count_does_not_publish(self):
        for records, count in (([{}], 2), ([{}], True), ([0], 1)):
            with patch("vrfkit_tools.extract.ultimate_balance.build",
                       return_value=Report({"writes": records}, {"writes": count})):
                with self.assertRaises(InputError):
                    write_view(self.root, view="ultimate_balance", out=self.target)
                self.assertFalse(self.target.exists())

    def test_json_rewrite_during_write_is_not_trusted(self):
        original = _publish.write_document

        def replace(path, data):
            digest = original(path, data)
            path.write_bytes(b'{"schema_version":1, "provenance":{}}')
            return digest

        self.target.write_bytes(b"existing")
        with patch.object(_publish, "write_document", replace), self.assertRaises(InputError):
            write_view(self.root, view="match_observations", out=self.target)
        self.assertEqual(self.target.read_bytes(), b"existing")
