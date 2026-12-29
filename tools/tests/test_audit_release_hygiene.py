"""Synthetic privacy canaries and independent mutations of the tracked notices."""
import contextlib
import io
import json
import subprocess
import tomllib
import unittest
from unittest.mock import patch

from support import REPO, TempDirTestCase
import audit_release_hygiene as audit


class PrivacyTests(TempDirTestCase):
    def check(self, rule, *examples):
        for example in examples:
            with self.subTest(rule=rule):
                problems = audit.scan_file("notes.md", ("first\n" + example).encode())
                self.assertIn((rule, 2), problems)

    def test_uuid_replay_and_account_identifiers(self):
        self.check("uuid", "-".join("a" * n for n in (8, 4, 4, 4, 12)), "A1" * 16)
        self.check("replay", "some-session" + ".VRF", "sample-other" + ".vrf")
        self.check("account", '"pu' + 'uid": ' + '"fake-value"', "account_" + "id = " + "1" * 20)
        self.check("puuid", "Ab_98-" * 13)
        self.check("riot-tag", "Example" + "#NA1")

    def test_email_and_escaped_or_unescaped_user_paths(self):
        self.check("email", "user+" + "test@" + "example.invalid")
        self.check("user-path", "/home" + "/tester/file", "/Users" + "/tester/file",
                   "C:" + r"\Users\tester\file", "D:" + r"\\Users\\tester\\file", "c:" + "/Users" + "/tester")

    def test_tokens_and_private_keys(self):
        self.check("token", "ghp_" + "x" * 32, "RGAPI-" + "0" * 36, "Bearer " + "a" * 30,
                   "-----BEGIN " + "OPENSSH PRIVATE KEY-----", "password=" + "x" * 16,
                   "api_key = " + '"some-synthetic-value"')

    def test_harmless_placeholders_digests_and_apache_headers(self):
        values = ["match.vrf", "<file.vrf>", "a" * 64, "f" * 40,
                  "// SPDX-License-" + "Identifier: Apache-2.0", "token = get_token()"]
        self.assertEqual(audit.scan_file("a.rs", "\n".join(values).encode()), [])

    def test_rejects_conflicting_header(self):
        self.check("license-header", "// SPDX-License-" + "Identifier: MIT",
                   "# SPDX-License-" + "Identifier: Apache-2.0 OR MIT")

    def test_binary_blobs_and_text_dumps(self):
        for data in (b"\xff", b"ELF\0", b"MZdata", b"glTFdata"):
            self.assertIn(("binary", 0), audit.scan_file("notes.md", data))
        self.check("binary-dump", "0xaa," * 40, r"\xaa" * 40, "aBcd" * 100,
                   "version https://" + "git-lfs.github.com/spec/v1")

    def test_artifact_names_ignore_case_and_nesting(self):
        for name in ("X." + "VrF", "a.WASM", "file.glb", "client.uasset", "logs/archive.zip",
                     "x/fields.parquet", "tmp/output.csv", "nested/__pycache__/entry", "a/.cache/any",
                     ".env", "target/debug/vrfkit", "a/exports/manifest.json", "report.jsonl", "a.dmp",
                     "report.ndjson", "exported/manifest.json", ".DS_Store", "file.txt~"):
            with self.subTest(name=name):
                self.assertIn(("artifact", 0), audit.scan_file(name, b""))

        fixture = "tools/fixtures/checksum_export/manifest.json"
        data = (REPO / fixture).read_bytes()
        self.assertEqual(audit.scan_file(fixture, data), [])
        self.assertIn(("artifact", 0), audit.scan_file(fixture, data + b" "))

    def test_reviewed_matches_cannot_be_copied_or_augmented(self):
        path = "fixture.txt"
        value = "test-session" + ".vrf"
        with patch.dict(audit.REVIEWED, {path: audit.fingerprint(audit.hits(value))}):
            self.assertEqual(audit.scan_file(path, value.encode()), [])
            self.assertTrue(audit.scan_file("elsewhere.txt", value.encode()))
            self.assertTrue(audit.scan_file(path, (value + "\n" + value).encode()))
            self.assertTrue(audit.scan_file(path, (value + "\n" + "b" * 32).encode()))

    def test_output_omits_sensitive_file_names_and_values(self):
        root = self.tmp().resolve()
        path = "unlisted" + "@" + "example.invalid"
        (root / path).write_bytes(b"ghp_" + b"z" * 32)
        err, out = io.StringIO(), io.StringIO()
        with patch.object(audit, "tracked", return_value=[path]), patch.object(audit, "ROOT", root), \
                contextlib.redirect_stderr(err), contextlib.redirect_stdout(out):
            self.assertEqual(audit.main([]), 1)
        self.assertIn("sensitive-path", err.getvalue())
        self.assertIn("token", err.getvalue())
        for value in (path, "ghp_", str(root)):
            self.assertNotIn(value, err.getvalue() + out.getvalue())

    def test_index_rejects_symlinks_submodules_conflicts_and_empty_results(self):
        for output in (b"", b"120000 sha 0\tlink\0", b"160000 sha 0\tmodule\0", b"100644 sha 2\tconflict\0"):
            with patch.object(subprocess, "run", return_value=subprocess.CompletedProcess([], 0, output)):
                with self.assertRaises(ValueError):
                    audit.tracked(REPO)


class LicenseTests(unittest.TestCase):
    def setUp(self):
        self.files = {path.relative_to(REPO).as_posix(): path.read_text(encoding="utf-8")
                      for pattern in ("Cargo.toml", "Cargo.lock", "LICENSE", "NOTICE.md",
                                      "crates/*/Cargo.toml", "crates/*/Cargo.lock", "crates/*/NOTICE.md",
                                      "crates/*/LICENSE", "tools/*/Cargo.toml", "dev/*/Cargo.toml",
                                      "vendor/*/Cargo.toml", "vendor/*/LICENSE")
                      for path in REPO.glob(pattern)}

    def test_current_notices_and_local_manifests_agree(self):
        self.assertEqual(audit.licenses(self.files), [])

    def test_standalone_locks_must_match_local_packages_and_manifest_roots(self):
        self.assertEqual(len(audit.STANDALONE_ROOTS), 4)
        for directory in sorted(audit.STANDALONE_ROOTS):
            key = directory + "/Cargo.lock"
            with self.subTest(directory=directory):
                self.assertIn("local-lock", audit.licenses({k: v for k, v in self.files.items() if k != key}))
                changed = self.files[key].replace('name = "vrfkit"', 'name = "stale-reader"')
                self.assertIn("local-lock", audit.licenses({**self.files, key: changed}))
                extra = self.files[key] + '\n[[package]]\nname = "unknown"\nversion = "1.0.0"\n'
                self.assertIn("local-lock", audit.licenses({**self.files, key: extra}))
        extra = {**self.files, "crates/unexpected/Cargo.lock": self.files["Cargo.lock"]}
        self.assertIn("local-lock", audit.licenses(extra))

    def test_graph_resolves_every_lock_and_rejects_cargo_drift(self):
        def metadata(command, *, cwd, capture_output):
            self.assertTrue(capture_output)
            self.assertIn("--locked", command)
            self.assertIn("--all-features", command)
            key = (cwd / "Cargo.lock").relative_to(REPO).as_posix()
            rows = tomllib.loads(self.files[key])["package"]
            data = {"packages": rows, "workspace_root": str(cwd), "workspace_members": ["member"]}
            return subprocess.CompletedProcess(command, 0, json.dumps(data).encode())

        with patch.object(subprocess, "run", side_effect=metadata) as cargo:
            self.assertEqual(audit.check_locks(REPO, self.files), [])
            self.assertEqual({call.kwargs["cwd"] for call in cargo.call_args_list},
                             {REPO} | {REPO / d for d in audit.STANDALONE_ROOTS})
            key = "crates/vrfkit-py/Cargo.lock"
            changed = self.files[key].replace('name = "pyo3"', 'name = "unresolved"')
            self.assertEqual(audit.check_locks(REPO, {**self.files, key: changed}), ["locked-dependency-graph"])
        with patch.object(subprocess, "run", return_value=subprocess.CompletedProcess([], 1)):
            self.assertEqual(audit.check_locks(REPO, self.files), ["locked-dependency-graph"])

    def test_license_and_source_notice_changes_fail(self):
        for key in ("LICENSE", "crates/vrfkit/LICENSE", "crates/vrfkit/NOTICE.md", "vendor/oozextract/LICENSE"):
            with self.subTest(key=key):
                self.assertTrue(audit.licenses({**self.files, key: self.files[key] + "changed"}))

    def test_wrong_inherited_and_vendor_licenses_fail(self):
        for key, original in (("Cargo.toml", 'license = "Apache-2.0"'),
                              ("crates/vrfkit/Cargo.toml", "license.workspace = true"),
                              ("vendor/oozextract/Cargo.toml", 'license = "MIT"')):
            with self.subTest(key=key):
                self.assertTrue(audit.licenses({**self.files, key: self.files[key].replace(original, 'license = "other"')}))

    def test_simd_requires_complete_mit_text(self):
        notice = self.files["NOTICE.md"]
        changed = notice.replace("Marvin Countryman", "omitted")
        self.assertIn("simd-adler32-mit", audit.licenses({**self.files, "NOTICE.md": changed}))

    def test_registry_drift_including_checksum_is_detected(self):
        lock = self.files["Cargo.lock"]
        for changed in (lock.replace('name = "flate2"', 'name = "unknown"'),
                        lock.replace('checksum = "', 'checksum = "0', 1)):
            self.assertIn("registry-review", audit.licenses({**self.files, "Cargo.lock": changed}))

    def test_missing_duplicate_or_relabelled_notice_rows_fail(self):
        notice = self.files["NOTICE.md"]
        row = next(line for line in notice.splitlines() if line.startswith("| flate2 |"))
        for replacement in ("", row + "\n" + row, row.replace("both", "other"), row.replace("MIT", "unknown")):
            changed = notice.replace(row, replacement)
            self.assertIn("registry-review", audit.licenses({**self.files, "NOTICE.md": changed}))

    def test_target_specific_graph_disagreement_is_reported(self):
        notice = "| demo | 1 | Linux | MIT |\n"
        with patch.object(subprocess, "run", return_value=subprocess.CompletedProcess([], 0, b"demo v1\n")):
            self.assertEqual(audit.check_graph(REPO, notice), ["Windows-dependency-graph"])
