"""Invoke generated adapters in the isolated process shape used by the packer."""
import ast
import os
from pathlib import Path
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest

import pyarrow.parquet as pq

from tests.support.evidence import actor, event, export, field, ref
from vrfkit_tools.cli.bridge import REPO, SHIMS, check_shims, sync_shims
from vrfkit_tools.parquet.equippable_table import BOMB


class BridgeTests(unittest.TestCase):
    def setUp(self):
        reserve = TemporaryDirectory()
        self.addCleanup(reserve.cleanup)
        self.work = Path(reserve.name).resolve()
        self.root = export(self.work / "source", manifest={"players": [
            dict(actor_net_guid=8, character_net_guid=20, subject="slot-1")]},
            actors=[actor(12, BOMB)],
            fields=[field("Owner", 5, 12, 20, bits=ref(20), group=BOMB)],
            events=[event("roundStarted", 3, 0)])
        self.env = dict(os.environ, OPENBLAS_NUM_THREADS="1", OMP_NUM_THREADS="1", ARROW_NUM_THREADS="1")

    def run_view(self, view, *args, directory=False, base=REPO, reject=False):
        target = self.work / (view + ("" if directory else ".data"))
        command = [sys.executable, "-I", "-B", base / "tools" / f"extract_{view}.py",
                   "--export-dir" if directory else "--export", self.root,
                   "--out-dir" if directory else "--out", target, *args]
        result = subprocess.run(command, cwd=self.work, env=self.env, capture_output=True, timeout=60)
        if reject:
            self.assertNotEqual(result.returncode, 0)
            self.assertFalse(target.exists())
        else:
            self.assertEqual(result.returncode, 0, result.stderr.decode())
        return target

    def test_exact_names_and_no_import_edges(self):
        check_shims()
        self.assertEqual(len(SHIMS), 24)
        self.assertEqual({p.name for p in (REPO / "tools").iterdir()}, set(SHIMS))
        for name in SHIMS:
            tree = ast.parse((REPO / "tools" / name).read_bytes())
            imported = {n.module for n in ast.walk(tree) if isinstance(n, ast.ImportFrom)}
            imported.update(alias.name for n in ast.walk(tree) if isinstance(n, ast.Import) for alias in n.names)
            self.assertFalse({p + ".py" for p in imported} & set(SHIMS))

    def test_unrecognized_arguments_keep_private_values_out_of_diagnostics(self):
        sentinel = "synthetic-argument-marker"
        target = self.work / "result"
        result = subprocess.run(
            [sys.executable, "-I", "-B", REPO / "tools" / "extract_rounds.py",
             "--export", self.root, "--out", target, "--unknown", sentinel],
            cwd=self.work, env=self.env, capture_output=True, timeout=60)
        self.assertEqual(result.returncode, 2)
        self.assertNotIn(sentinel.encode(), result.stderr + result.stdout)
        self.assertNotIn(os.fsencode(self.root), result.stderr + result.stdout)
        self.assertFalse(target.exists())

    def test_parquet_views(self):
        for view, required in {"rounds": "winning_team", "spike_carrier": "carrier_pawn_guid",
                               "active_effects": "open_ms", "damage_events": "damager_player_state"}.items():
            with self.subTest(view=view):
                arguments = ("--tracks", self.work / "tracks") if view == "active_effects" else ()
                target = self.run_view(view, *arguments)
                with pq.ParquetFile(target) as table:
                    self.assertIn(required, table.schema_arrow.names)
                    if view == "spike_carrier":
                        self.assertEqual(table.read()[required].to_pylist(), [20])
        self.assertIn("packet_id", pq.read_schema(self.work / "tracks").names)

    def test_tamper_before_import_and_regeneration(self):
        copy = self.work / "copy"
        for folder in ("vrfkit_tools", "tools"):
            shutil.copytree(REPO / folder, copy / folder, ignore=shutil.ignore_patterns("__pycache__"))
        destination = copy / "vrfkit_tools" / "__init__.py"
        destination.write_text('open("unexpected", "w").close()\n', encoding="utf-8")
        self.run_view("rounds", base=copy, reject=True)
        self.assertFalse((self.work / "unexpected").exists())
        self.assertFalse(sync_shims(root=copy))
        shutil.copyfile(REPO / "vrfkit_tools" / "__init__.py", destination)
        for artifact in ("unused.bin", "example.pyc", "probe.so"):
            path = destination.parent / artifact
            path.write_bytes(b"tamper")
            self.run_view("rounds", base=copy, reject=True)
            path.unlink()
        (copy / "vrfkit_tools.py").touch()
        self.run_view("rounds", base=copy, reject=True)
        (copy / "vrfkit_tools.py").unlink()
        shim = copy / "tools" / SHIMS[0]
        shim.write_text("# stale\n", encoding="utf-8")
        self.assertFalse(sync_shims(root=copy))
        self.assertTrue(sync_shims(root=copy, write=True))
        self.assertTrue(check_shims(root=copy))
