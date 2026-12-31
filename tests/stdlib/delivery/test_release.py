"""Check reproducibility, provenance, transactional publication and tampering."""

from __future__ import annotations

import argparse
import hashlib
import io
import json
import struct
import tempfile
import unittest
import zipfile
from contextlib import nullcontext, redirect_stderr, redirect_stdout
from pathlib import Path
from unittest.mock import patch

from vrfkit_tools.ops import release


def image() -> bytes:
    data = bytearray(160)
    data[:2] = b"MZ"
    struct.pack_into("<I", data, 60, 96)
    struct.pack_into("<4sH", data, 96, b"PE\0\0", 0x8664)
    struct.pack_into("<H", data, 120, 0x20B)
    return bytes(data)


def elf() -> bytes:
    loader = b"/lib64/ld-linux-x86-64.so.2\0"
    data = bytearray(120)
    data[:7] = b"\x7fELF\x02\x01\x01"
    struct.pack_into("<HHI", data, 16, 3, 62, 1)
    struct.pack_into("<Q", data, 32, 64)
    struct.pack_into("<HH", data, 54, 56, 1)
    struct.pack_into("<IIQQQQ", data, 64, 3, 0, 120, 0, 0, len(loader))
    return bytes(data) + loader


class Release(unittest.TestCase):
    tag = "v1.23.0-rc.3+ci.42"
    commit = "ab" * 20

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.exe = self.root / "build.exe"
        self.exe.write_bytes(image())
        self.dist = self.root / "package \ud55c\uae00 \U0001f310"
        (self.root / "Cargo.toml").write_bytes(b'[workspace.package]\nversion = "1.23.0-rc.3+build.1"\n')
        (self.root / "LICENSE").write_bytes(b"project\r\n")
        (self.root / "NOTICE.md").write_bytes(b"notice\n")

    def create(self, destination=None, **kwargs):
        return release.create_package(self.exe, destination or self.dist, self.tag, self.commit,
                                      repository=self.root, **kwargs)

    def verify(self, **kwargs):
        return release.verify_package(self.dist, self.tag, self.commit, repository=self.root, **kwargs)

    @staticmethod
    def rehash(archive):
        digest = hashlib.sha256(archive.read_bytes()).hexdigest()
        archive.with_suffix(".zip.sha256").write_bytes(f"{digest}  {archive.name}\n".encode())
        return digest

    def test_reproducible_zip_and_exact_contents(self):
        first = self.create()
        second = self.create(self.root / "second")
        self.assertEqual(first.name, "vrfkit-" + self.tag + "-windows-x64.zip")
        self.assertEqual(first.read_bytes(), second.read_bytes())
        digest = hashlib.sha256(first.read_bytes()).hexdigest()
        self.assertEqual(self.verify(expected_sha256=digest), first)
        self.assertEqual(first.with_suffix(".zip.sha256").read_bytes(), f"{digest}  {first.name}\n".encode())
        with zipfile.ZipFile(first) as bundle:
            self.assertEqual(bundle.namelist(), ["LICENSE", "NOTICE.md", "build-info.json", "vrfkit.exe"])
            self.assertEqual(bundle.read("LICENSE"), b"project\n")
            self.assertEqual(bundle.read("NOTICE.md"), b"notice\n")
            self.assertEqual(bundle.read("vrfkit.exe"), image())
            self.assertEqual(json.loads(bundle.read("build-info.json")), {
                "tag": self.tag, "commit": self.commit, "target": "x86_64-pc-windows-msvc",
                "executable_sha256": hashlib.sha256(image()).hexdigest(),
            })
            for item in bundle.infolist():
                self.assertEqual(item.date_time, (1980, 1, 1, 0, 0, 0))
                self.assertEqual(item.external_attr >> 16, 0o100644)
                self.assertEqual(item.compress_type, zipfile.ZIP_DEFLATED)

    def test_expected_hash_checked_before_archive_and_execution(self):
        path = self.create()
        with patch.object(release, "_read_zip", side_effect=AssertionError), \
                patch("vrfkit_tools.ops.smoke.smoke_executable", side_effect=AssertionError):
            for value in ("", "a" * 64, "wrong"):
                with self.subTest(value=value), self.assertRaisesRegex(ValueError, "producer"):
                    self.verify(expected_sha256=value, smoke=True)
        self.assertTrue(path.is_file())

    def test_smoke_only_executes_verified_bytes_then_removes_copy(self):
        self.create()
        observed = []

        def inspect(path, version):
            self.assertEqual(version, "1.23.0-rc.3+build.1")
            self.assertEqual(path.read_bytes(), image())
            observed.append(path)

        with patch("vrfkit_tools.ops.smoke.smoke_executable", side_effect=inspect):
            self.verify(smoke=True)
        self.assertEqual(len(observed), 1)
        self.assertFalse(observed[0].parent.exists())

    def test_public_smoke_runs_both_exports_from_the_verified_program(self):
        self.create()
        replay = self.root / "example.vrf"
        with patch("vrfkit_tools.ops.smoke.public_fixture", return_value=nullcontext(replay)) as fetch, \
                patch("vrfkit_tools.ops.smoke.smoke_executable") as executable, \
                patch("vrfkit_tools.ops.smoke.smoke_replay") as play, \
                patch("vrfkit_tools.ops.smoke.smoke_exports") as export:
            self.verify(smoke=True, public=True)
        program, version = executable.call_args.args
        fetch.assert_called_once_with("12.10", parent=program.parent)
        play.assert_called_once_with(program, replay, version)
        export.assert_called_once_with(program, replay, "12.10")
        self.assertFalse(program.exists())

    def test_wrong_target_empty_docs_and_preexisting_destination(self):
        for bad in (b"", b"MZ", elf(), image()[:119], image().replace(b"\x64\x86", b"\x4c\x01"),
                    image().replace(b"\x0b\x02", b"\x0b\x01")):
            self.exe.write_bytes(bad)
            with self.assertRaises(ValueError):
                self.create()
            self.assertFalse(self.dist.exists())
        self.exe.write_bytes(image())
        (self.root / "NOTICE.md").write_bytes(b" \r\n")
        with self.assertRaises(ValueError):
            self.create()
        (self.root / "NOTICE.md").write_bytes(b"restored")
        self.dist.mkdir()
        marker = self.dist / "existing"
        marker.write_bytes(b"keep")
        with self.assertRaises(FileExistsError):
            self.create()
        self.assertEqual(marker.read_bytes(), b"keep")

    def test_failed_verification_never_publishes(self):
        before = set(self.root.iterdir())
        with patch.object(release, "verify_package", side_effect=KeyboardInterrupt), self.assertRaises(KeyboardInterrupt):
            self.create()
        self.assertEqual(set(self.root.iterdir()), before)

    def test_changed_metadata_executable_or_document_even_with_new_sidecar(self):
        archive = self.create()
        with zipfile.ZipFile(archive) as z:
            files = {entry: z.read(entry) for entry in z.namelist()}
        for key, value in (
            ("LICENSE", b"different"), ("NOTICE.md", b""), ("vrfkit.exe", image() + b"x"),
            ("build-info.json", files["build-info.json"].replace(b"{", b'{"tag":"forged",', 1)),
            ("build-info.json", files["build-info.json"].replace(self.commit.encode(), b"f" * 40)),
        ):
            archive.unlink()
            release._write(archive, {**files, key: value})
            digest = self.rehash(archive)
            with self.subTest(key=key), self.assertRaises(ValueError):
                self.verify(expected_sha256=digest)

    def test_missing_extra_traversal_duplicate_and_link(self):
        archive = self.create()
        raw = archive.read_bytes()
        with zipfile.ZipFile(archive) as z:
            items = [(entry, z.read(entry)) for entry in z.infolist()]
        for variant in ("missing", "extra", "traversal", "repeated", "symlink", "timestamp", "order"):
            with self.subTest(variant=variant):
                with zipfile.ZipFile(archive, "w") as output:
                    for i, (old, contents) in enumerate(reversed(items) if variant == "order" else items):
                        if variant == "missing" and i == 0:
                            continue
                        entry = zipfile.ZipInfo(old.filename, old.date_time)
                        entry.external_attr = old.external_attr
                        if i == 0 and variant == "symlink":
                            entry.external_attr = 0o120777 << 16
                        if i == 0 and variant == "timestamp":
                            entry.date_time = (2000, 1, 1, 0, 0, 0)
                        output.writestr(entry, contents, compress_type=zipfile.ZIP_DEFLATED)
                    if variant == "repeated":
                        with self.assertWarns(UserWarning):
                            output.writestr("LICENSE", b"twice")
                    if variant in {"extra", "traversal"}:
                        output.writestr("other" if variant == "extra" else "../outside", b"x")
                self.rehash(archive)
                with self.assertRaises(ValueError):
                    self.verify()
                self.assertFalse((self.root / "outside").exists())
        for malformed in (raw + b"\0", raw[:-15], b"prefix" + raw):
            archive.write_bytes(malformed)
            self.rehash(archive)
            with self.assertRaises(ValueError):
                self.verify()

    def test_sidecar_and_download_directory_are_closed(self):
        archive = self.create()
        path = archive.with_suffix(".zip.sha256")
        correct = path.read_bytes()
        for bad in (correct.replace(b"  ", b" "), correct[:-1], correct.replace(b"\n", b"\r\n"), correct * 2):
            path.write_bytes(bad)
            with self.assertRaises(ValueError):
                self.verify()
        path.write_bytes(correct)
        (self.dist / "stale").touch()
        with self.assertRaises(ValueError):
            self.verify()

    def test_semver_policy_and_version_binding(self):
        for tag in ("v1.2.3", "v0.0.0+metadata-has-dash", "v0.1.0+ci.01"):
            self.assertFalse(release.validate_identity(tag, self.commit))
        for tag in (self.tag, "v1.0.0-alpha.1", "v1.2.3-0", "v0.1.0-X001"):
            self.assertTrue(release.validate_identity(tag, self.commit))
        for tag in ("v1.0.0-01", "v01.2.3", "v1.0.0+a..b", "v1.2.3/", "v1.2.3\n", "not-a-version", "../escape"):
            with self.subTest(tag=tag), self.assertRaises(ValueError):
                release.validate_identity(tag, self.commit)
        for commit in (self.commit.upper(), self.commit[:-1], "g" * 40):
            with self.assertRaises(ValueError):
                release.validate_identity(self.tag, commit)
        for tag in ("v1.23.0", "v1.23.0-rc.4"):
            with self.assertRaises(ValueError):
                release.require_workspace_version(tag, self.root)

    def test_opt_in_linux_formats_still_deterministic(self):
        self.exe.write_bytes(elf())
        for suffix in ("zip", "tar.gz"):
            opts = {"target": release.LINUX, "archive_format": suffix}
            folder = self.root / suffix
            archive = self.create(folder, **opts)
            self.assertTrue(archive.name.endswith("-linux-x64." + suffix))
            self.assertEqual(archive.read_bytes(), self.create(self.root / ("again-" + suffix), **opts).read_bytes())
        with self.assertRaises(ValueError):
            release.archive_name(self.tag, release.WINDOWS, "tar.gz")

    def test_registration_exit_codes_and_no_path_disclosure(self):
        parser = argparse.ArgumentParser()
        release.register(parser.add_subparsers())
        args = parser.parse_args(["release", "version"])
        with redirect_stdout(io.StringIO()) as out:
            self.assertEqual(args.func(args), 0)
        self.assertEqual(out.getvalue().strip(), release.workspace_version())
        with redirect_stderr(io.StringIO()) as errors:
            args = parser.parse_args(["release", "verify", "--tag", "v" + release.workspace_version(),
                                      "--commit", self.commit, "--directory", str(self.dist)])
            self.assertEqual(args.func(args), 1)
            self.assertNotIn(str(self.root), errors.getvalue())
            with self.assertRaises(SystemExit) as failure:
                parser.parse_args(["release", "create"])
            self.assertEqual(failure.exception.code, 2)
