"""Snapshots, catalog gates, independent witnesses and private native staging."""

from __future__ import annotations

import hashlib
import io
import json
import os
import subprocess
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

from tests.stdlib.patch_fixture import (
    BRANCHES,
    PARAMETERS,
    catalog,
    document,
    group,
    groups,
)
from vrfkit_tools import cli, ops
from vrfkit_tools.cli.patch import drift_markdown, markdown
from vrfkit_tools.core.errors import InvalidInput, UsageError
from vrfkit_tools.core.privacy import RELEASE_PREFIX


class RouteTests(unittest.TestCase):
    def setUp(self):
        self.catalog = catalog()

    def compare(self, old, new):
        return ops.compare_patch(old, new, catalog=self.catalog)

    def test_unregistered_future_and_regional_never_admitted(self):
        before = document()
        for target in (BRANCHES[2], RELEASE_PREFIX + "13.12", RELEASE_PREFIX + "13.11-test"):
            with self.subTest(target=target):
                data = self.compare(before, document(target))
                self.assertTrue(all(row["verdict"] == "HOLD" for row in data["routes"].values()))
                self.assertEqual(data["decision"], "HOLD")
                self.assertFalse(data["scaffold"]["admit"])
                for proposal in data["scaffold"]["proposed_routes"].values():
                    self.assertFalse(proposal["enabled"])
                    self.assertIsNone(proposal["reviewed_profile"])
        future = document(RELEASE_PREFIX + "14.00")
        future["net_field_export_groups"][0]["fields"][0]["compatible_checksum"] = 45
        data = self.compare(before, future)
        self.assertEqual(data["scaffold"]["proposed_routes"]["motion"]["change_indices"], [0])
        self.assertIn("UNKNOWN_FUTURE_BUILD_HOLD", data["routes"]["motion"]["reasons"])

    def test_handle_crc_and_complete_witness(self):
        before = document()
        ready = self.compare(before, document(BRANCHES[1]))
        self.assertEqual(ready["routes"]["motion"]["verdict"], "READY")
        self.assertEqual(ready["routes"]["motion"]["witnesses"], ["checkpoint", "main"])
        self.assertEqual(ready["routes"]["closed"]["verdict"], "HOLD")
        for key, value, verdict in (
            ("handle", 3, "HANDLE_SHIFTED"),
            ("compatible_checksum", 7, "CRC_CHANGED"),
            ("field_type", "Raw", "CRC_CHANGED"),
        ):
            candidate = document()
            candidate["checkpoint_export_groups"][0]["fields"][0][key] = value
            result = self.compare(before, candidate)
            self.assertEqual(result["routes"]["motion"]["verdict"], verdict)
            self.assertEqual(result["changes"][0]["stream"], "checkpoint")
        incomplete = document()
        incomplete["net_field_export_groups"].pop()
        incomplete["checkpoint_export_groups"].pop(0)
        self.assertEqual(self.compare(incomplete, incomplete)["routes"]["motion"]["verdict"], "UNOBSERVED")
        del incomplete["checkpoint_export_groups"]
        result = self.compare(before, incomplete)
        self.assertTrue(all(r["stream"] != "checkpoint" for r in result["changes"]))
        self.assertNotEqual(result["routes"]["motion"]["verdict"], "READY")

    def test_loss_enum_and_new_raw_signatures(self):
        before = document()
        for update, reason in (
            ({"replay_changelist": 42}, "same_branch_changelist_changed"),
            ({"quality": {"sink": {"movement_rpc_errors": 2}}}, "observation_issue"),
            ({"quality": {"net": {"rpc_stream_failures": 1}}}, "observation_issue"),
            ({"replaced_export_groups": 1}, "observation_issue"),
            ({"enum_codes": [{"checksum": 5, "code": 1}]}, "unseen_enum_code"),
            (
                {"unparsed": [{"group_path": PARAMETERS, "field_name": "flag", "handle": 2}]},
                "new_raw_signature",
            ),
        ):
            result = self.compare(before, before | update)
            self.assertIn(reason, result["routes"]["motion"]["reasons"])
            self.assertEqual(result["routes"]["motion"]["verdict"], "HOLD")
        for invalid in (True, "0", -5, 0.0, 1 << 32):
            target = document()
            target["net_field_export_groups"][0]["fields"][0]["handle"] = invalid
            with self.subTest(value=invalid), self.assertRaises(InvalidInput):
                self.compare(before, target)

    def test_repeated_names_are_paired_by_identity_first(self):
        before, after = document(), document()
        before["net_field_export_groups"] = [group("owner", (1, "dup", 20), (2, "dup", 30), (3, "gone", 3))]
        after["net_field_export_groups"] = [group("owner", (2, "dup", 20), (1, "dup", 30), (3, "new", 4))]
        result = self.compare(before, after)
        self.assertEqual(
            result["schema_counts"]["main"],
            {"HANDLE_SHIFTED": 2, "NEW_FIELD": 1, "REMOVED_FIELD": 1, "EXACT": 0},
        )
        after["net_field_export_groups"][0]["fields"].reverse()
        self.assertEqual(self.compare(before, after), result)

    def test_no_private_text_in_either_format(self):
        private = "CANARY_/sample#marker"
        candidate = dict(
            document(),
            replay_build=private,
            replay_version=private,
            source_file=private,
            net_field_export_groups=[group(private, (2, private, 1))],
            class_paths=[private],
            level_names_and_times=[{"name": private}],
            unparsed=[{"group_path": private, "field_name": private, "handle": 2}],
        )
        candidate["net_field_export_groups"][0]["fields"][0]["field_type"] = private
        data = self.compare(document(), candidate)
        for text in (json.dumps(data), markdown(data)):
            self.assertNotIn("CANARY", text)
            self.assertIn("ref-", text)
        self.assertIsNone(data["target"]["branch"])

    def test_unavailable_catalog_cannot_open_a_gate(self):
        from vrfkit_tools.core.catalog import CatalogUnavailable

        with patch("vrfkit_tools.ops.patch.load_catalog", side_effect=CatalogUnavailable):
            result = ops.compare_patch(document(), document())
        self.assertFalse(result["routes"])
        self.assertIn("route_catalog", result["target"]["missing"])
        self.assertFalse(result["scaffold"]["admit"])


class MatrixTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(TemporaryDirectory())).resolve()
        self.files = [self.write(str(i), document(key)) for i, key in enumerate(BRANCHES)]
        self.catalog = catalog()

    def write(self, name, doc):
        path = self.root / name
        path.write_text(json.dumps(doc), encoding="utf-8")
        return path

    def matrix(self, paths, **options):
        return ops.patch_drift_matrix(paths, catalog=self.catalog, **options)

    def test_regional_order_parallel_determinism_and_binding(self):
        result = self.matrix(self.files + [self.files[0]])
        self.assertEqual(result, self.matrix(self.files[::-1], jobs=2))
        self.assertEqual(result["samples"], 3)
        self.assertEqual([r["kind"] for r in result["transitions"]], ["adjacent", "regional"])
        self.assertEqual(result["ready_cross_checks"], 1)
        report = ops.compare_patch(*self.files[:2], catalog=self.catalog)
        raw = json.dumps(report, sort_keys=True, separators=(",", ":")).encode()
        self.assertEqual(result["transitions"][0]["report_sha256"], hashlib.sha256(raw).hexdigest())
        self.assertIn("13.11 \u2192 china-13.11", drift_markdown(result))
        with self.assertRaises(InvalidInput):
            self.matrix(self.files, require_historical=True)
        with self.assertRaises(UsageError):
            self.matrix(self.files, jobs=True)

    def test_no_combined_witness_between_independent_inputs(self):
        paths = []
        for i, branch in enumerate(BRANCHES[:2]):
            for j in (0, 1):
                data = dict(
                    document(branch), net_field_export_groups=[groups()[j]], checkpoint_export_groups=[]
                )
                paths.append(self.write(f"part-{i}-{j}", data))
        result = self.matrix(paths)
        self.assertEqual(result["transitions"][0]["routes"]["motion"]["verdict"], "UNOBSERVED")

    def test_discovery_ignores_unpublished_siblings_and_stops_at_manifest(self):
        for label in (
            "first",
            "second",
            ".working-12345678",
            ".one.vrfkit-staging-1-2",
            ".one.vrfkit-previous-1-2",
        ):
            folder = self.root / label
            folder.mkdir()
            self.write(folder / "manifest.json", document(BRANCHES[int(label == "second")]))
            (folder / "example.vrf").touch()
        self.assertEqual(self.matrix([self.root])["samples"], 2)

    def test_native_header_only_preserves_unknowns_and_cleans_scratch(self):
        source = self.write("synthetic.vrf", {})
        header = {
            "header": {
                "replay_version": {
                    "branch": BRANCHES[1],
                    "major": 5,
                    "minor": 3,
                    "patch": 2,
                    "changelist": 40,
                }
            }
        }
        output = []

        def run(command, **options):
            if command[1] == "inspect":
                self.assertIn("--redact-identifiers", command)
                return subprocess.CompletedProcess(command, 0, stdout=json.dumps(header).encode())
            output.append(Path(command[command.index("--out") + 1]))
            self.assertEqual(options["stderr"], subprocess.DEVNULL)
            self.assertIn("--checkpoints", command)
            return subprocess.CompletedProcess(command, 1)

        with patch.object(subprocess, "run", side_effect=run):
            data = ops.patch_onboard(self.files[0], source, executable="program", catalog=self.catalog)
        self.assertIn("export_unavailable", data["target"]["issues"])
        self.assertFalse(output[0].parent.exists())
        self.assertEqual(data["changes"], [])

    def test_dispatch_and_paired_rollback(self):
        destination = self.root / "public"
        options = ["--format", "both", "--out", str(destination)]
        onboard = ["patch", "onboard", "--baseline", str(self.files[0]), "--target", str(self.files[1])]
        drift = ["patch", "drift", *map(str, self.files), "--progress", "--jobs", "2"]
        with (
            patch("vrfkit_tools.ops.patch.load_catalog", return_value=self.catalog),
            redirect_stdout(io.StringIO()) as stdout,
            redirect_stderr(io.StringIO()) as stderr,
        ):
            self.assertEqual(cli.main(onboard + options), 0)
            first, second = destination.with_suffix(".json"), destination.with_suffix(".md")
            before = first.read_bytes(), second.read_bytes()
            self.assertIn(b"## Route review", before[1])
            replace = os.replace

            def fail(source, target):
                if target == second:
                    raise OSError("CANARY")
                return replace(source, target)

            with patch.object(os, "replace", fail):
                self.assertEqual(cli.main(drift + options), 4)
            self.assertEqual((first.read_bytes(), second.read_bytes()), before)
            self.assertEqual(cli.main(drift), 0)
            self.assertEqual(json.loads(stdout.getvalue())["samples"], 3)
            self.assertEqual(cli.main(onboard + ["--out", str(self.files[0])]), 2)
        self.assertIn("3/3", stderr.getvalue())
        self.assertNotIn("CANARY", stderr.getvalue())
        self.assertNotIn(str(self.root), stdout.getvalue() + stderr.getvalue())


class ScopeTests(unittest.TestCase):
    def test_same_route_can_have_distinct_physical_declarations(self):
        from tests.stdlib.test_core import snapshot
        from vrfkit_tools.core.catalog import load_catalog

        spec = snapshot()
        spec["builds"] = list(BRANCHES)
        spec["routes"] = []
        for branch in BRANCHES:
            for scope, crc in (("main", 5), ("checkpoint", 8)):
                entry = {"group": PARAMETERS, "name": "flag", "handle": 2, "crc": crc, "kind": "Property"}
                watch = {"group": PARAMETERS, "name": "switch", "handle": 3, "crc": 10, "kind": "Member"}
                spec["routes"].append(
                    {
                        "branch": branch,
                        "scope": scope,
                        "enabled": True,
                        "name": "motion",
                        "profile": "same_label",
                        "required": [entry],
                        "watch": [watch],
                    }
                )
        verified = load_catalog(spec)
        before = dict(document(), checkpoint_export_groups=[group(PARAMETERS, (2, "flag", 8))])
        after = dict(before, replay_build=BRANCHES[1])
        result = ops.compare_patch(before, after, catalog=verified)
        for scope in ("main", "checkpoint"):
            row = result["routes"]["motion_" + scope]
            self.assertEqual(row["verdict"], "READY")
            self.assertEqual(row["witnesses"], [scope])

        after["checkpoint_export_groups"] = [group(PARAMETERS, (2, "flag", 5), (3, "switch", 11))]
        result = ops.compare_patch(before, after, catalog=verified)
        self.assertEqual(result["routes"]["motion_main"]["verdict"], "READY")
        self.assertEqual(result["routes"]["motion_checkpoint"]["verdict"], "CRC_CHANGED")
        self.assertEqual(result["routes"]["motion_checkpoint"]["witnesses"], [])
