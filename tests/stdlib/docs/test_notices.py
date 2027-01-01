"""Golden checks use the tracked license texts and locks, with no registry or Cargo access."""

from __future__ import annotations

import hashlib
import io
import json
import subprocess
import tarfile
import tomllib
import unittest
import zipfile
from pathlib import Path
from unittest.mock import patch

from tests.stdlib.docs.support import Checkout, run
from vrfkit_tools.ops import notices


class Ledger(unittest.TestCase):
    def test_all_cargo_registry_rows_have_exactly_one_review(self):
        root = notices.ROOT
        review = notices._review(root)
        graph = notices._resolution(root, review)
        notice = (root / "NOTICE.md").read_text(encoding="utf-8")
        sources = set()
        for lock in [root / "Cargo.lock", *root.glob("crates/*/Cargo.lock"),
                     root / "dev/ci/oozextract.lock"]:
            for entry in tomllib.loads(lock.read_text(encoding="utf-8"))["package"]:
                if "source" not in entry:
                    continue
                pair = entry["name"], entry["version"]
                sources.add(pair)
                self.assertEqual(entry["checksum"], review.packages[pair][0])
                self.assertEqual(notice.count("| " + " | ".join(pair) + " |"), 1)
        self.assertEqual(set().union(*graph.locked.values()) & review.packages.keys(), sources)
        self.assertGreater(len(sources), 0)
        self.assertEqual(notice.count("| zstd-sys | "), 1)

    def test_origins_and_additional_terms_match_preserved_bytes(self):
        root = notices.ROOT
        data = (root / "NOTICE.md").read_bytes()
        for key in ("valorant-replay-parser", "valorant-replay-parser-cn", "vrfkit-mit",
                    "napi-rs", "libloading", "convert-case", "arrow-chronoutil", "arrow-notice",
                    "libm", "bindgen-glue", "rust-compiler-builtins", "zstd-legacy", "zstd-native"):
            expected = (root / notices.LEDGER / "texts" / (key + ".txt")).read_bytes()
            self.assertIn(expected, data)
        self.assertIn((root / "vendor/oozextract/LICENSE").read_bytes(), data)
        for text in ("Michel Giehl", "df428f6ca4ce050589f77ff0cbb545787440f341",
                     "PR #27", "PR #28", "PR #29", "BakaFT/vrfkit", "Monesy696/ValorantReplayParser-CN",
                     "b51d6742", "oozextract 0.5.4", "Windows ZIP"):
            self.assertIn(text.encode(), data)
        mit = (root / notices.LEDGER / "texts/valorant-replay-parser.txt").read_bytes()
        self.assertEqual(hashlib.sha256(mit).hexdigest(),
                         "c497ed2c068105b5733ee6f3f70770ebad9be700738e3a0386eb1476bab93800")

    def test_targets_are_distinct_and_portable(self):
        root = notices.ROOT
        resolution = notices._resolution(root, notices._review(root))
        snapshot, targets = notices._targets(root, resolution, live=False)
        self.assertNotIn(str(root), snapshot)
        names = {tag: {name for name, version in pairs} for tag, pairs in targets.items()}
        self.assertIn("windows-link", names["win"])
        self.assertNotIn("windows-link", names["linux"])
        self.assertIn("parquet", names["linux"])
        self.assertNotIn("parquet", names["core"])
        self.assertNotIn("flate2", names["browser"])
        self.assertIn("wasm-bindgen", names["browser"])
        for tag in ("node-win", "node-linux"):
            self.assertLessEqual({"napi", "napi-build", "napi-derive", "flate2"}, names[tag])
            self.assertNotIn("parquet", names[tag])
        self.assertEqual(resolution.graphs["core"].flags(), ["--no-default-features"])
        self.assertEqual(resolution.graphs["gzip"].flags()[-1], "vrfview-gzip")
        self.assertNotIn("flate2", names["view"])

    def test_cargo_tree_parsing_is_pinned_and_rejects_unrecognized_lines(self):
        raw = b"vrfkit v0.9.0 (project)\nsyn v2.0.119 (proc-macro)\nsyn v2.0.119 (*)\n"
        graph = notices.Graph("root", "vrfkit", notices.LINUX, "core")
        with patch.object(subprocess, "run") as launch:
            launch.return_value.stdout = raw
            pairs = notices._cargo_tree(notices.ROOT, graph)
            self.assertEqual(pairs, {("vrfkit", "0.9.0"), ("syn", "2.0.119")})
            args = launch.call_args.args[0]
            self.assertEqual(args[:4], ["cargo", "+1.86.0", "tree", "--locked"])
            self.assertIn("--no-default-features", args)
            self.assertIn("normal,build", args)
            self.assertTrue(launch.call_args.kwargs["check"])
            launch.return_value.stdout = b"unexpected-line"
            with self.assertRaises(notices.NoticeError):
                notices._cargo_tree(notices.ROOT, graph)

    def test_windows_inventory_adds_only_cross_host_build_dependencies(self):
        graph = notices.Graph("root", "vrfkit", notices.WINDOWS)

        def resolve(args, **kwargs):
            self.assertIn("--locked", args)
            if args[2] == "tree":
                return subprocess.CompletedProcess(args, 0, b"vrfkit v1\ntool v1\nhelper v1\nwin v1\n")
            self.assertEqual(args[2], "metadata")
            host = args[args.index("--filter-platform") + 1]
            self.assertIn(host, (notices.LINUX, notices.WINDOWS))
            platform = "unix" if host == notices.LINUX else "win"
            # Only the active build tool's host-specific input should be added.
            edges = {
                "vrfkit": [("tool", "build"), ("inactive", "build"), (platform + "-runtime", None)],
                "tool": [("helper", None), (platform + "-test", "dev")],
                "helper": [(platform, None), ("common", None)],
                "inactive": [(platform + "-extra", None)],
            }
            names = set(edges) | {p for deps in edges.values() for p, _ in deps}
            nodes = [{"id": n, "deps": [{"pkg": p, "dep_kinds": [{"kind": k}]}
                                         for p, k in edges.get(n, [])]} for n in names]
            data = {"packages": [{"id": n, "name": n, "version": "1"} for n in names],
                    "resolve": {"nodes": nodes}}
            return subprocess.CompletedProcess(args, 0, json.dumps(data).encode())

        with patch.object(notices.sys, "platform", "win32"), patch.object(subprocess, "run", resolve):
            self.assertEqual(notices._cargo_tree(notices.ROOT, graph),
                             {(name, "1") for name in ("vrfkit", "tool", "helper", "win", "unix")})


class Mismatch(Checkout):
    def graph_reader(self):
        resolution = notices._resolution(self.root, notices._review(self.root))
        _, graphs = notices._targets(self.root, resolution, live=False)
        return {resolution.graphs[key]: value for key, value in graphs.items()}

    def test_generate_restores_outputs_only_after_validation(self):
        trees = self.graph_reader()
        snapshot = self.root / notices.TARGETS
        notice = self.root / "NOTICE.md"
        expected = snapshot.read_bytes(), notice.read_bytes()
        snapshot.unlink()
        notice.unlink()
        with patch.object(notices, "_cargo_tree", side_effect=lambda _, graph: trees[graph]):
            self.assertEqual(run("notices", "generate")[0], 0)
            self.assertEqual(run("notices", "check", "--trees")[0], 0)
        self.assertEqual((snapshot.read_bytes(), notice.read_bytes()), expected)
        with patch.object(notices, "_cargo_tree", side_effect=subprocess.CalledProcessError(1, ["cargo"])):
            self.assertEqual(run("notices", "generate")[0], 1)
        self.assertEqual((snapshot.read_bytes(), notice.read_bytes()), expected)

    def test_detects_live_graph_mismatch(self):
        trees = self.graph_reader()
        trees[next(iter(trees))].add(("unknown", "0.0.0"))
        with patch.object(notices, "_cargo_tree", side_effect=lambda _, graph: trees[graph]):
            self.assertEqual(run("notices", "check", "--trees")[0], 1)

    def test_standalone_packages_join_their_own_locked_graphs(self):
        review = notices._review(self.root)
        trees = self.graph_reader()
        manifest = self.root / "crates/vrfkit-ffi/Cargo.toml"
        manifest.write_bytes(manifest.read_bytes() + b"\n")
        self.assertEqual(run("notices", "check")[0], 1)
        with patch.object(notices, "_cargo_tree", side_effect=lambda _, graph: trees[graph]):
            self.assertEqual(run("notices", "generate")[0], 0)
            notices.check(self.root, trees=True)
            notices.check(self.root)
            final = notices._resolution(self.root, review)
            self.assertTrue(set(notices.STANDALONE) <= final.locked.keys())
            for tag in ("py-win", "py-linux", "ffi-win", "ffi-linux", "node-win", "node-linux"):
                self.assertIn(tag, final.graphs)
                self.assertIn(f"| {tag} | ", (self.root / "NOTICE.md").read_text(encoding="utf-8"))
            python = final.graphs["py-linux"]
            for missing in ("pyo3", "flate2"):
                with self.subTest(package=missing), self.assertRaises(notices.NoticeError):
                    original = trees[python]
                    trees[python] = {pair for pair in original if pair[0] != missing}
                    notices.generate(self.root)
                trees[python] = original
            notices.check(self.root)
        for role in notices.STANDALONE:
            lock = self.root / "crates" / role / "Cargo.lock"
            snapshot = lock.read_bytes()
            lock.unlink()
            with self.subTest(role=role), self.assertRaises(notices.NoticeError):
                notices.check(self.root)
            lock.write_bytes(snapshot)

    def test_generation_requires_every_standalone_workspace(self):
        for role in notices.STANDALONE:
            directory = self.root / "crates" / role
            hidden = directory.rename(self.root / role)
            try:
                with self.subTest(role=role), patch.object(notices, "_cargo_tree") as cargo:
                    self.assertEqual(run("notices", "generate")[0], 1)
                    cargo.assert_not_called()
            finally:
                hidden.rename(directory)

    def test_unused_registry_review_is_rejected(self):
        review = notices._review(self.root)
        review.packages["pyo3", "0.0.0"] = next(iter(review.packages.values()))
        with self.assertRaisesRegex(notices.NoticeError, "stale"):
            notices._resolution(self.root, review)

    def test_ledger_and_text_drift_never_self_approve(self):
        for name in (
            "dev/licenses/texts.tsv", "dev/licenses/registry.tsv", "dev/licenses/sources.md",
            "dev/licenses/texts/valorant-replay-parser.txt", "dev/licenses/texts/bytes.txt",
            "vendor/oozextract/LICENSE", "vendor/oozextract/README.md", "LICENSE",
        ):
            source = self.root / name
            original = source.read_bytes()
            source.write_bytes(original + b"\n")
            with self.subTest(name=name), patch.object(notices, "_cargo_tree") as cargo:
                self.assertEqual(run("notices", "check")[0], 1)
                self.assertEqual(run("notices", "generate")[0], 1)
                cargo.assert_not_called()
            source.unlink()
            self.assertEqual(run("notices", "check")[0], 1)
            source.write_bytes(original)
        (self.root / "dev/licenses/texts/unreviewed.txt").write_bytes(b"terms\n")
        self.assertEqual(run("notices", "check")[0], 1)

    def test_package_version_origin_checksum_and_duplicates(self):
        path = self.root / "Cargo.lock"
        raw = path.read_bytes()
        package = next(item for item in tomllib.loads(raw.decode())["package"] if "source" in item)
        first = raw.decode().split("[[package]]")[1]
        for key, value in (("checksum", "f" * 64), ("version", "999.1.0"),
                           ("name", "unknown"), ("source", "unreviewed")):
            self.replace("Cargo.lock", f'{key} = "{package[key]}"', f'{key} = "{value}"')
            with self.subTest(key=key), self.assertRaisesRegex(notices.NoticeError, "unreviewed"):
                notices._resolution(self.root, notices._review(self.root))
            path.write_bytes(raw)
        path.write_bytes(raw + b"\n[[package]]" + first.encode())
        with self.assertRaisesRegex(notices.NoticeError, "duplicate"):
            notices._resolution(self.root, notices._review(self.root))

    def test_missing_standalone_lock_extra_lock_and_local_package(self):
        directory = self.root / "crates/vrfkit-ffi"
        directory.mkdir(exist_ok=True)
        (directory / "Cargo.toml").write_bytes(b'[package]\nname = "vrfkit-ffi"\nversion = "1.0.0"\n')
        (directory / "Cargo.lock").unlink(missing_ok=True)
        with self.assertRaisesRegex(notices.NoticeError, "missing"):
            notices.check(self.root)
        (directory / "Cargo.lock").write_bytes(b'version = 4\n[[package]]\nname = "alien"\nversion = "0"\n')
        with self.assertRaisesRegex(notices.NoticeError, "local"):
            notices.check(self.root)
        (self.root / "crates/vrfkit/Cargo.lock").write_bytes(b"unexpected\n")
        with self.assertRaisesRegex(notices.NoticeError, "unexpected"):
            notices.check(self.root)

    def test_manifest_snapshot_and_stale_notice(self):
        for name in ("Cargo.toml", "Cargo.lock", "dev/ci/oozextract.lock", "crates/vrfkit/Cargo.toml",
                     "dev/licenses/targets.tsv", "NOTICE.md"):
            path = self.root / name
            raw = path.read_bytes()
            path.write_bytes(raw + b"\n")
            with self.subTest(name=name):
                self.assertEqual(run("notices", "check")[0], 1)
            path.write_bytes(raw)
        self.assertEqual(run("notices", "check")[0], 0)

    def test_redacted_input_error(self):
        self.replace("dev/licenses/review.toml", "version = 1", "version = PRIVATE_TEST_TOKEN")
        status, output, error = run("notices", "check")
        self.assertEqual((status, output), (1, ""))
        self.assertNotIn("PRIVATE_TEST_TOKEN", error)
        self.assertNotIn(str(self.root), error)


class Distribution(Checkout):
    def setUp(self):
        super().setUp()
        self.pair = {name: (self.root / name).read_bytes() for name in ("NOTICE.md", "LICENSE")}

    def zip(self, name, contents):
        path = self.root / name
        with zipfile.ZipFile(path, "w") as archive:
            for key, data in contents.items():
                archive.writestr(key, data)
        return path

    def tar(self, contents):
        path = self.root / "browser.tgz"
        with tarfile.open(path, "w:gz") as archive:
            for name, data in contents.items():
                item = tarfile.TarInfo(name)
                item.size = len(data)
                archive.addfile(item, io.BytesIO(data))
        return path

    def test_license_directory_is_created_once(self):
        out = self.root / "legal"
        self.assertEqual(run("notices", "generate", "--bundle", str(out))[0], 0)
        self.assertEqual({file.name: file.read_bytes() for file in out.iterdir()}, self.pair)
        self.assertEqual(run("notices", "check", "--artifact", str(out))[0], 0)
        self.assertEqual(run("notices", "generate", "--bundle", str(out))[0], 1)
        (out / "NOTICE.md").unlink()
        self.assertEqual(run("notices", "check", "--artifact", str(out))[0], 1)

    def test_windows_zip_exact_pair_and_layout(self):
        expected = self.pair | {"vrfkit.exe": b"synthetic", "build-info.json": b"{}"}
        archive = self.zip("windows.zip", expected)
        notices.verify_artifact(archive, self.root)
        for additions in ({"NOTICE.md": b"obsolete"}, {"extra": b"unexpected"},
                          {"other/LICENSE": b"duplicate"}, {"../escape": b"unsafe"}):
            with self.subTest(entries=len(additions)), self.assertRaises(notices.NoticeError):
                notices.verify_artifact(self.zip("windows.zip", expected | additions), self.root)

    def test_wheel_requires_the_abi_and_license_location(self):
        contents = {f"vrfkit_py.dist-info/licenses/{key}": value for key, value in self.pair.items()}
        for item in ("__init__.py", "__init__.pyi", "dataframes.py", "py.typed", "_native.abi3.so"):
            contents[f"vrfkit/{item}"] = b"source"
        notices.verify_artifact(self.zip("sdk.whl", contents), self.root)
        for key in contents:
            incomplete = contents.copy()
            del incomplete[key]
            with self.subTest(key=key), self.assertRaises(notices.NoticeError):
                notices.verify_artifact(self.zip("sdk.whl", incomplete), self.root)

    def test_browser_tar_needs_glue_wasm_and_notices(self):
        members = {f"package/{name}": value for name, value in self.pair.items()}
        members.update({f"package/{name}": b"synthetic" for name in (
            "vrfkit_wasm.js", "vrfkit_wasm_bg.wasm", "package.json", "THIRD-PARTY-NOTICES.md"
        )})
        vendor = "package/vendor/oozextract/LICENSE"
        members[vendor] = (self.root / "vendor/oozextract/LICENSE").read_bytes()
        notices.verify_artifact(self.tar(members), self.root)
        for key in members:
            incomplete = members.copy()
            del incomplete[key]
            with self.subTest(missing=key), self.assertRaises(notices.NoticeError):
                notices.verify_artifact(self.tar(incomplete), self.root)
        for changes in ({vendor: b"stale"}, {"package/other/LICENSE": b"duplicate"},
                        {"package/THIRD-PARTY-NOTICES.md": b""}):
            with self.subTest(changes=changes), self.assertRaises(notices.NoticeError):
                notices.verify_artifact(self.tar(members | changes), self.root)
        self.assertFalse((self.root / "package").exists())
