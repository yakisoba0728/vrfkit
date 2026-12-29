"""Release assets must fail verification when their bytes or identity change."""
import contextlib
import gzip
import hashlib
import io
import json
import os
import re
from pathlib import Path
import struct
import subprocess
import tarfile
import unittest
from unittest.mock import patch
import zipfile

from support import DEEP_JSON, TempDirTestCase, run_cli
import package_release as release


def pe_image():
    data = bytearray(256)
    data[:2] = b"MZ"
    struct.pack_into("<I", data, 60, 128)
    data[128:132] = b"PE\0\0"
    struct.pack_into("<H", data, 132, 0x8664)
    struct.pack_into("<H", data, 152, 0x20B)
    return bytes(data)


def write_cargo(root, version):
    (root / "Cargo.toml").write_text(
        f'[workspace]\nmembers = []\n\n[workspace.package]\nversion = "{version}"\n',
        encoding="utf-8")


def run_release(*argv, encoding=None):
    def main(args):
        try:
            return release.main(args)
        except SystemExit as error:
            return error.code
    return run_cli(main, *argv, encoding=encoding)


class WorkspaceVersionTests(TempDirTestCase):
    def check(self, tag, version):
        root = self.tmp()
        write_cargo(root, version)
        release.require_workspace_version(tag, root)

    def test_tag_must_name_the_workspace_version(self):
        for tag, version in (("v0.6.0", "0.6.0"), ("v0.6.0-rc.1", "0.6.0-rc.1"),
                             ("v0.6.0+build.5", "0.6.0"), ("v0.6.0-rc.1+ci.abc", "0.6.0-rc.1"),
                             ("v0.6.0", "0.6.0+meta")):
            with self.subTest(tag=tag, version=version):
                self.check(tag, version)
        for tag, version in (("v0.5.2", "0.6.0"), ("v0.6.0-rc.1", "0.6.0"),
                             ("v0.6.0", "0.6.0-rc.1"), ("v0.6.0-rc.2", "0.6.0-rc.1"),
                             ("v0.6.1+0.6.0", "0.6.0"), ("v1.6.0", "0.6.0")):
            with self.subTest(tag=tag, version=version):
                with self.assertRaisesRegex(ValueError, "does not name the Cargo workspace version"):
                    self.check(tag, version)

    def test_missing_version_or_wrong_shaped_workspace_is_an_error(self):
        workspace_version = release.workspace_version
        for text in ("[workspace]\nmembers = []\n", 'workspace = "x"\n',
                     '[workspace]\npackage = "x"\n', '[[workspace]]\n'):
            with self.subTest(text=text):
                root = self.tmp()
                (root / "Cargo.toml").write_text(text, encoding="utf-8")
                with self.assertRaisesRegex(ValueError, r"no \[workspace.package\] version"):
                    release.require_workspace_version("v0.6.0", root)
                with patch.object(release, "workspace_version", lambda: workspace_version(root)):
                    code, _, err = run_release("version")
                self.assertEqual(code, 1)
                self.assertIn("release package:", err)

    def test_version_command_prints_this_repository_version(self):
        # Read independently of the tool: a regex, not tomllib.
        text = (release.REPO / "Cargo.toml").read_text(encoding="utf-8")
        section = text.split("[workspace.package]", 1)[1].split("\n[", 1)[0]
        expected = re.search(r'(?m)^version\s*=\s*"([^"]+)"', section)[1]
        with contextlib.redirect_stdout(io.StringIO()) as out:
            self.assertEqual(release.main(["version"]), 0)
        self.assertEqual(out.getvalue(), expected + "\n")


class ReleaseIdentityTests(unittest.TestCase):
    def test_release_and_prerelease_tags(self):
        for tag, expected in (("v0.1.0", False), ("v1.2.3+build-4", False),
                              ("v1.2.3-rc.1", True), ("v1.2.3-0+build.4", True)):
            with self.subTest(tag=tag):
                self.assertEqual(release.validate_identity(tag, "a" * 40), expected)

    def test_unsafe_and_non_semver_tags_are_rejected(self):
        for tag in ("v1", "1.2.3", "v01.2.3", "v1.2.3-01", "v1.2.3-rc..1",
                    "v1.2.3+", "v1.2.3\n", "v1.2.3/../file", "v1.2.3;echo bad",
                    "v1.2.3$(echo bad)", "v1.2.3\"", "v1.2.3-\u00e9"):
            with self.subTest(tag=tag), self.assertRaises(ValueError):
                release.validate_identity(tag, "a" * 40)

    def test_commit_must_be_a_complete_git_sha(self):
        for commit in ("a" * 7, "A" * 40, "g" * 40, "a" * 40 + "\n", ""):
            with self.subTest(commit=commit), self.assertRaises(ValueError):
                release.validate_identity("v1.2.3", commit)

    def test_wrong_or_truncated_pe_architecture_is_rejected(self):
        bad = [b"", b"MZ", pe_image()[:153]]
        for offset, value in ((0, b"NO"), (60, b"\xff" * 4), (128, b"NO\0\0"),
                              (132, b"\x4c\x01"), (132, b"\x64\xaa"), (152, b"\x0b\x01")):
            image = bytearray(pe_image())
            image[offset:offset + len(value)] = value
            bad.append(bytes(image))
        for image in bad:
            with self.subTest(image=image[:4]), self.assertRaises(ValueError):
                release.require_windows_x64(image)


class ReleasePackageTests(TempDirTestCase):
    TAG = "v1.2.3-rc.1"
    COMMIT = "a" * 40
    VERBS = ("inspect", "validate", "gameplay", "vrfview", "diag", "export")
    HELP = "\r\n".join("    vrfkit\t" + command + "  <file.vrf>" for command in VERBS)

    def setUp(self):
        self.root = self.tmp()
        self.exe = self.root / "source.exe"
        self.exe.write_bytes(pe_image())
        for name in ("LICENSE", "NOTICE.md"):
            (self.root / name).write_text("Notice for " + name, encoding="utf-8")
        write_cargo(self.root, self.TAG[1:])
        self.output = self.root / "output"

    def verify(self, tag, commit, **kwargs):
        return release.verify_package(self.output, tag, commit, repository=self.root, **kwargs)

    def execute(self, args, **kwargs):
        extracted = Path(args[0])
        self.assertNotEqual(extracted, self.exe)
        self.assertEqual(extracted.read_bytes(), self.exe.read_bytes())
        self.assertEqual((extracted.parent, kwargs["timeout"]), (Path(kwargs["cwd"]), 30))
        if args[1:] == ["--version"]:
            return subprocess.CompletedProcess(args, 0, f"vrfkit {self.TAG[1:]}\n", "")
        if "--sample-hz" in args:
            return subprocess.CompletedProcess(args, 1, "", "error: --sample-hz requires an integer in 0..=1000")
        if any("smoke-canary" in arg for arg in args):
            message = "surplus argument" if args[-1].endswith("-extra") else "I/O error"
            return subprocess.CompletedProcess(args, 1, "", f"error: {message}\n")
        if args[-1] == "--help":
            return subprocess.CompletedProcess(args, 0, self.HELP, "")
        command, = args[1:]
        self.assertIn(command, self.VERBS)
        return subprocess.CompletedProcess(args, 1, "", f"error: {command} requires <file.vrf>\r\n")

    def create(self, directory=None):
        with patch.object(release.subprocess, "run", side_effect=self.execute) as run:
            archive = release.create_package(self.exe, directory or self.output,
                                             self.TAG, self.COMMIT, repository=self.root)
        calls = [call.args[0][1:] for call in run.call_args_list]
        for verb in self.VERBS:
            self.assertIn([verb, "--help"], calls)
            self.assertIn([verb], calls)
        return archive

    def rewrite(self, edit):
        archive = self.output / release.archive_name(self.TAG)
        with zipfile.ZipFile(archive) as bundle:
            entries = {name: bundle.read(name) for name in bundle.namelist()}
        edit(entries)
        with zipfile.ZipFile(archive, "w") as bundle:
            for name, data in entries.items():
                bundle.writestr(name, data)
        self.recompute_checksum(archive)

    def recompute_checksum(self, archive):
        checksum = hashlib.sha256(archive.read_bytes()).hexdigest()
        archive.with_suffix(".zip.sha256").write_text(f"{checksum}  {archive.name}\n", encoding="ascii", newline="\n")

    def test_independent_build_digest_binds_zip_even_after_sidecar_is_updated(self):
        archive = self.create()
        digest = hashlib.sha256(archive.read_bytes()).hexdigest()
        self.assertEqual(self.verify(self.TAG, self.COMMIT, expected_sha256=digest), archive)
        self.rewrite(lambda entries: entries.update({"NOTICE.md": b"changed"}))
        with self.assertRaisesRegex(ValueError, "build SHA-256"):
            self.verify(self.TAG, self.COMMIT, expected_sha256=digest)

    def test_empty_or_malformed_build_digest_cannot_disable_verification(self):
        archive = self.create()
        digest = hashlib.sha256(archive.read_bytes()).hexdigest()
        for value in ("", "abc", digest + "\n", digest.upper()):
            with self.subTest(value=value), self.assertRaisesRegex(ValueError, "build SHA-256"):
                self.verify(self.TAG, self.COMMIT, expected_sha256=value)

    def test_a_checksum_file_sha256sum_would_refuse_is_refused(self):
        archive = self.create()
        sidecar = archive.with_suffix(".zip.sha256")
        sidecar.write_bytes(sidecar.read_bytes().replace(b"\n", b"\r\n"))
        with self.assertRaisesRegex(ValueError, "checksum"):
            self.verify(self.TAG, self.COMMIT)

    def test_round_trip_verifies_provenance_and_required_files(self):
        archive = self.create()
        self.assertEqual(self.verify(self.TAG, self.COMMIT), archive)
        with zipfile.ZipFile(archive) as bundle:
            self.assertEqual(set(bundle.namelist()), release.CONTENTS)
            metadata = json.loads(bundle.read("build-info.json"))
            self.assertEqual(metadata["commit"], self.COMMIT)
            self.assertEqual(metadata["tag"], self.TAG)
            self.assertEqual(bundle.read("LICENSE"), (self.root / "LICENSE").read_bytes())

    def test_archive_is_reproducible_across_source_timestamp_changes(self):
        first = self.create()
        os.utime(self.exe, (1_600_000_000, 1_600_000_000))
        second = self.create(self.root / "second")
        self.assertEqual(first.read_bytes(), second.read_bytes())

    def test_existing_output_is_never_overwritten(self):
        archive = self.create()
        original = archive.read_bytes()
        with self.assertRaises(FileExistsError):
            release.create_package(self.exe, self.output, self.TAG, self.COMMIT, repository=self.root)
        self.assertEqual(archive.read_bytes(), original)

    def test_a_failure_after_the_directory_exists_removes_it_so_a_rerun_works(self):
        with patch.object(release, "verify_package", side_effect=ValueError("smoke failed")):
            with self.assertRaises(ValueError):
                release.create_package(self.exe, self.output, self.TAG, self.COMMIT,
                                       repository=self.root)
        self.assertFalse(self.output.exists())
        # The same command, rerun, now succeeds instead of hitting FileExistsError.
        self.assertTrue(self.create().is_file())

    def test_cleanup_never_removes_a_directory_it_did_not_create(self):
        self.output.mkdir()
        keep = self.output / "keep.txt"
        keep.write_text("mine", encoding="utf-8")
        with self.assertRaises(FileExistsError):
            release.create_package(self.exe, self.output, self.TAG, self.COMMIT, repository=self.root)
        self.assertEqual(keep.read_text(encoding="utf-8"), "mine")

    def test_missing_notice_fails_before_creating_output(self):
        (self.root / "NOTICE.md").unlink()
        with self.assertRaises(FileNotFoundError):
            release.create_package(self.exe, self.output, self.TAG, self.COMMIT, repository=self.root)
        self.assertFalse(self.output.exists())

    def test_changed_archive_fails_checksum_verification(self):
        archive = self.create()
        archive.write_bytes(archive.read_bytes() + b"changed")
        with self.assertRaisesRegex(ValueError, "checksum"):
            self.verify(self.TAG, self.COMMIT)

    def test_checksum_cannot_refer_to_a_different_filename(self):
        archive = self.create()
        checksum = archive.with_suffix(".zip.sha256")
        checksum.write_text(checksum.read_text(encoding="ascii").replace(archive.name, "other.zip"), encoding="ascii")
        with self.assertRaisesRegex(ValueError, "filename"):
            self.verify(self.TAG, self.COMMIT)

    def test_package_cannot_be_reused_for_another_commit(self):
        self.create()
        with self.assertRaisesRegex(ValueError, "provenance"):
            self.verify(self.TAG, "b" * 40)

    def test_changed_metadata_is_rejected_even_with_a_matching_zip_checksum(self):
        self.create()
        self.rewrite(lambda entries: entries.update({"build-info.json": b'{}'}))
        with self.assertRaisesRegex(ValueError, "provenance"):
            self.verify(self.TAG, self.COMMIT)

    def test_changed_binary_is_rejected_even_with_a_matching_zip_checksum(self):
        self.create()
        self.rewrite(lambda entries: entries.update({"vrfkit.exe": pe_image() + b"changed"}))
        with self.assertRaisesRegex(ValueError, "provenance"):
            self.verify(self.TAG, self.COMMIT)

    def test_extra_path_in_zip_is_rejected_before_extraction(self):
        self.create()
        self.rewrite(lambda entries: entries.update({"../extra.exe": pe_image()}))
        with self.assertRaisesRegex(ValueError, "entries"):
            self.verify(self.TAG, self.COMMIT, smoke=True)

    def test_missing_zip_entry_is_rejected(self):
        self.create()
        self.rewrite(lambda entries: entries.pop("LICENSE"))
        with self.assertRaisesRegex(ValueError, "entries"):
            self.verify(self.TAG, self.COMMIT)

    def test_unreadable_zip_entries_are_cli_errors(self):
        self.TAG = "v" + release.workspace_version()
        write_cargo(self.root, self.TAG[1:])
        archive = self.create()
        original = archive.read_bytes()
        # First central directory record, and start of the first deflated member.
        directory = original.index(b"PK\x01\x02")
        member = 30 + sum(struct.unpack_from("<HH", original, 26))
        for label, offset, value in (("method", directory + 10, 99), ("encrypted", directory + 8, 1),
                                     ("broken deflate", member, 7)):
            with self.subTest(label=label):
                archive.write_bytes(original[:offset] + bytes([value]) + original[offset + 1:])
                self.recompute_checksum(archive)
                code, _, err = run_release("verify", "--tag", self.TAG, "--commit", self.COMMIT,
                                           "--directory", self.output)
                self.assertEqual(code, 1)
                self.assertIn("release package:", err)

    def test_malformed_or_ambiguous_build_info_is_rejected(self):
        with zipfile.ZipFile(self.create()) as archive:
            original = archive.read("build-info.json")
        for prefix in (b'{"tag": "wrong",', b'{"extra":' + DEEP_JSON.encode() + b","):
            with self.subTest(prefix=prefix[:12]):
                self.rewrite(lambda entries: entries.update({"build-info.json": prefix + original[1:]}))
                with self.assertRaises(ValueError):
                    self.verify(self.TAG, self.COMMIT)

    def test_empty_notice_is_rejected(self):
        self.create()
        self.rewrite(lambda entries: entries.update({"NOTICE.md": b" \n"}))
        with self.assertRaisesRegex(ValueError, "empty"):
            self.verify(self.TAG, self.COMMIT)

    def test_failed_or_incomplete_help_cannot_pass_smoke_test(self):
        self.create()
        for result in (subprocess.CompletedProcess([], 1, self.HELP, "failure"),
                       subprocess.CompletedProcess([], 0, "vrfkit inspect", "")):
            with self.subTest(result=result), patch.object(release.subprocess, "run", return_value=result):
                with self.assertRaisesRegex(ValueError, "smoke"):
                    self.verify(self.TAG, self.COMMIT, smoke=True)

    def test_smoke_requires_every_usage_pair_as_complete_leading_tokens(self):
        self.create()
        for command in self.VERBS:
            for replacement in ("", f"vrfkit {command}er <file.vrf>", f"See vrfkit {command} <file.vrf>",
                                f"altvrfkit {command} <file.vrf>", f"vrfkit {command} <file.vrf>extra"):
                lines = [replacement if line.split()[1] == command else line for line in self.HELP.splitlines()]
                run = subprocess.CompletedProcess([], 0, "\n".join(lines), self.HELP)
                with self.subTest(command=command, replacement=replacement), \
                        patch.object(release.subprocess, "run", return_value=run), \
                        self.assertRaisesRegex(ValueError, "--help smoke"):
                    self.verify(self.TAG, self.COMMIT, smoke=True)

    def test_advertised_but_disabled_commands_fail_the_extracted_binary_check(self):
        self.create()
        for verb in self.VERBS:
            expected = f"error: {verb} requires <file.vrf>"
            for case in [(1, "", f"error: {verb} is not available"), (1, "", "error: other requires <file.vrf>"),
                         (0, "", expected), (1, expected, ""), (1, "", expected + "\nunexpected")]:
                def execute(args, **kwargs):
                    if args[1:] == [verb]:
                        return subprocess.CompletedProcess(args, *case)
                    return self.execute(args, **kwargs)
                with self.subTest(verb=verb, case=case), patch.object(release.subprocess, "run", side_effect=execute), \
                        self.assertRaisesRegex(ValueError, verb + " smoke"):
                    self.verify(self.TAG, self.COMMIT, smoke=True)

    def test_smoke_timeout_is_not_success(self):
        self.create()
        with patch.object(release.subprocess, "run", side_effect=subprocess.TimeoutExpired("vrfkit", 30)):
            with self.assertRaises(subprocess.TimeoutExpired):
                self.verify(self.TAG, self.COMMIT, smoke=True)

    def test_cli_verification_failure_exits_nonzero(self):
        # The repository's own version, so the failure is the missing package.
        tag = "v" + release.workspace_version()
        with self.assertRaises(SystemExit) as raised, contextlib.redirect_stderr(io.StringIO()) as err:
            release.main(["verify", "--tag", tag, "--commit", self.COMMIT,
                          "--directory", str(self.output)])
        self.assertEqual(raised.exception.code, 1)
        self.assertNotIn("workspace version", err.getvalue())

    def test_missing_directory_with_unencodable_path_reports_under_cp1252(self):
        tag = "v" + release.workspace_version()
        code, _, err = run_release("verify", "--tag", tag, "--commit", self.COMMIT,
                                   "--directory", self.root / "missing\ufffd", encoding="cp1252")
        self.assertEqual(code, 1)
        self.assertIn("release package:", err)
        self.assertIn(r"\ufffd", err)
        self.assertNotIn("Traceback", err)

    def test_mismatched_tag_is_refused_before_creating_output(self):
        write_cargo(self.root, "1.2.4")
        with self.assertRaisesRegex(ValueError, "workspace version 1.2.4"):
            self.create()
        self.assertFalse(self.output.exists())

    def test_verification_rejects_a_package_whose_tag_is_not_the_workspace_version(self):
        self.create()
        self.assertTrue(self.verify(self.TAG, self.COMMIT))
        write_cargo(self.root, "1.2.3")
        with self.assertRaisesRegex(ValueError, "workspace version 1.2.3"):
            self.verify(self.TAG, self.COMMIT)

    def test_create_and_verify_cli_without_identity_is_a_usage_error(self):
        for command in ("create", "verify"):
            with self.subTest(command=command), contextlib.redirect_stderr(io.StringIO()):
                with self.assertRaises(SystemExit) as raised:
                    release.main([command])
                self.assertEqual(raised.exception.code, 2)

    def test_changed_source_documents_are_rejected_after_rehash(self):
        self.create()
        for document in ("LICENSE", "NOTICE.md"):
            with self.subTest(document=document):
                self.rewrite(lambda data: data.update({document: b"substitute"}))
                with self.assertRaisesRegex(ValueError, "differs from source"):
                    self.verify(self.TAG, self.COMMIT)
                self.rewrite(lambda data: data.update({document: (self.root / document).read_bytes()}))

    def test_crlf_checkout_verifies_on_lf_publisher(self):
        (self.root / "NOTICE.md").write_bytes(b"notice\r\n")
        self.create()
        (self.root / "NOTICE.md").write_bytes(b"notice\n")
        self.verify(self.TAG, self.COMMIT)

    def test_version_help_rate_and_canary_regressions_fail(self):
        self.create()
        for marker in ("--version", "vrfview", "1001", "smoke-canary", "smoke-canary-extra"):
            def broken(args, **kwargs):
                if (marker == "vrfview" and args[1:] == ["vrfview", "--help"]
                        or marker in args[2:] or marker == args[1] == "--version"
                        or marker == "smoke-canary" and args[-1].endswith(".vrf")):
                    return subprocess.CompletedProcess(args, 1, "", "I/O error: surplus argument smoke-canary")
                return self.execute(args, **kwargs)
            with self.subTest(marker=marker), patch.object(release.subprocess, "run", side_effect=broken):
                with self.assertRaisesRegex(ValueError, "smoke"):
                    self.verify(self.TAG, self.COMMIT, smoke=True)

    def test_sidecar_requires_exact_lowercase_spacing_and_lf(self):
        archive = self.create()
        path = archive.with_suffix(".zip.sha256")
        original = path.read_bytes()
        for changed in (original.upper(), original.rstrip(), original.replace(b"  ", b" "), original + b"\n"):
            path.write_bytes(changed)
            with self.assertRaisesRegex(ValueError, "checksum"):
                self.verify(self.TAG, self.COMMIT)

    def test_linux_round_trips_include_executable_mode_and_are_reproducible(self):
        self.exe.write_bytes(elf_image())
        for fmt in ("zip", "tar.gz"):
            with self.subTest(fmt=fmt), patch.object(release.subprocess, "run", side_effect=self.execute):
                options = dict(repository=self.root, target=release.LINUX, archive_format=fmt)
                first, second = [release.create_package(self.exe, self.root / (fmt + suffix),
                                                       self.TAG, self.COMMIT, **options)
                                 for suffix in ("1", "2")]
                self.assertEqual(first.name, f"vrfkit-{self.TAG}-linux-x64.{fmt}")
                self.assertEqual(first.read_bytes(), second.read_bytes())
                if fmt == "zip":
                    with zipfile.ZipFile(first) as archive:
                        self.assertEqual(archive.getinfo("vrfkit").external_attr >> 16, 0o100755)
                else:
                    with tarfile.open(first) as archive:
                        self.assertEqual(archive.getmember("vrfkit").mode, 0o755)
                digest = hashlib.sha256(first.read_bytes()).hexdigest()
                release.verify_package(first.parent, self.TAG, self.COMMIT, expected_sha256=digest, **options)
                data = release.read_archive(first, "vrfkit")
                self.assertEqual(json.loads(data["build-info.json"])["target"], release.LINUX)
                self.assertEqual(data["vrfkit"], self.exe.read_bytes())

    def test_linux_rejects_nonexecutable_and_link_members(self):
        for fmt in ("zip", "tar.gz"):
            path = self.root / release.archive_name(self.TAG, release.LINUX, fmt)
            names = ("LICENSE", "NOTICE.md", "build-info.json", "vrfkit")
            if fmt == "zip":
                with zipfile.ZipFile(path, "w") as bundle:
                    for name in names:
                        bundle.writestr(name, b"data")
            else:
                with tarfile.open(path, "w:gz") as bundle:
                    for name in names:
                        member = tarfile.TarInfo(name)
                        if name == "vrfkit":
                            member.type = tarfile.SYMTYPE
                            member.mode = 0o755
                        bundle.addfile(member)
            with self.assertRaisesRegex(ValueError, "mode"):
                release.read_archive(path, "vrfkit")


def elf_image():
    loader = b"/lib64/ld-linux-x86-64.so.2\0"
    image = bytearray(120)
    image[:7] = b"\x7fELF\x02\x01\x01"
    struct.pack_into("<HHI", image, 16, 3, 62, 1)
    struct.pack_into("<Q", image, 32, 64)
    struct.pack_into("<HH", image, 54, 56, 1)
    struct.pack_into("<IIQQQQ", image, 64, 3, 4, 120, 0, 0, len(loader))
    return bytes(image) + loader


class ConsumerTests(unittest.TestCase):
    def test_linux_rejects_wrong_machine_interpreter_and_truncation(self):
        good = elf_image()
        release.require_linux_x64(good)
        for bad in (pe_image(), good[:63], good[:100], good[:-1], good.replace(b"linux", b"muslx"),
                    good[:18] + b"\xb7" + good[19:], good[:64] + b"\1" + good[65:]):
            with self.assertRaises(ValueError):
                release.require_linux_x64(bad)
        with self.assertRaises(ValueError):
            release.archive_name("v1.0.0", release.WINDOWS, "tar.gz")
        self.assertTrue(release.archive_name("v1.0.0", release.LINUX).endswith(".tar.gz"))

    def test_anonymous_gzip_rejects_metadata_extra_members_trailing_bytes_and_corruption(self):
        plain = b'{"example":true}\n'
        good = compress(plain)
        release.check_gzip(plain, good)
        for bad in (good + compress(b""), good + b"\0", good[:-1], good[:-8] + bytes(8), b"",
                    good[:3] + b"\x08" + good[4:], good[:4] + b"\1" + good[5:],
                    good[:9] + b"\3" + good[10:], compress(plain.rstrip()), compress(plain * 2)):
            with self.assertRaisesRegex(ValueError, "gzip"):
                release.check_gzip(plain, bad)

    def viewer(self, rate=4):
        return {"format": "vrfview", "version": 1, "players": [{"id": 1, "label": "Player 1"}],
                "tracks": [{"p": 1, "samples": [0] * 6}], "provenance": {"source": "vrfkit", "projection": "native",
                                                     "vrfkitVersion": "1", "redacted": True, "sampleHz": rate}}

    def test_viewer_requires_typed_provenance_local_identity_and_coverage(self):
        for key, value in (("version", True), ("players", []), ("tracks", None), ("redacted", 1),
                           ("sampleHz", False), ("source", "unknown"), ("projection", None),
                           ("vrfkitVersion", "other"), ("players", [{"id": 1, "label": "foreign"}]),
                           ("players", [{"id": 1, "label": "Player 1", "name": "user"}]),
                           ("tracks", [{}]), ("tracks", [{"p": 1, "samples": [0]}]),
                           ("tracks", [{"p": 2, "samples": [0] * 6}]),
                           ("tracks", [{"p": 1, "samples": [0] * 6, "subject": "user"}])):
            doc = self.viewer(0)
            (doc if key in doc else doc["provenance"])[key] = value
            with self.subTest(key=key), self.assertRaises(ValueError):
                release.check_viewer(json.dumps(doc).encode(), 0, "1")

    def test_replay_probe_runs_every_rate_and_binary_gzip(self):
        rates = []

        def execute(args, **kwargs):
            self.assertNotIn("text", kwargs)
            if args[1] == "inspect":
                raw = b'{"replay_info":{"friendly_name":null,"timestamp_ticks":null},"header":{"guid":null}}'
            else:
                hz = int(args[4]) if "--sample-hz" in args else None
                rates.append((hz, "--gzip" in args))
                raw = json.dumps(self.viewer(12 if hz is None else hz)).encode()
                if "--gzip" in args:
                    raw = compress(raw)
            return subprocess.CompletedProcess(args, 0, raw, b"")

        with patch.object(release.subprocess, "run", side_effect=execute):
            release.smoke_replay(Path("vrfkit"), Path("match.vrf"), "1")
        self.assertEqual(rates, [(0, False), (4, False), (4, True), (12, False), (None, False), (1000, False)])

    def test_replay_probe_requires_explicit_null_identifiers(self):
        for result in (b'{}', b'{"header":{"guid":1},"replay_info":{"friendly_name":null,"timestamp_ticks":null}}'):
            with patch.object(release.subprocess, "run", return_value=subprocess.CompletedProcess([], 0, result, b"")):
                with self.assertRaisesRegex(ValueError, "redaction"):
                    release.smoke_replay(Path("vrfkit"), Path("match.vrf"), "1")


def compress(plain):
    out = io.BytesIO()
    with gzip.GzipFile(filename="", fileobj=out, mode="wb", mtime=0) as stream:
        stream.write(plain)
    return out.getvalue()
