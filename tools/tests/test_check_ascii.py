import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
from unittest import mock
from support import REPO, TempDirTestCase, run_cli
import check_ascii


SCRIPT = REPO / "tools" / "check_ascii.py"
NESTED_WORKING_DIRECTORY = REPO / "crates" / "vrfkit"


def isolated_env():
    # A hook can point Git at an index or a different repository.
    return {k: v for k, v in os.environ.items() if not k.startswith("GIT_")} | {"PYTHONIOENCODING": "utf-8"}


def remove_repository(directory):
    # A Windows console can briefly retain its child's working directory.
    for delay in (0.02, 0.1, 0.5, 1.0):
        try:
            directory.cleanup()
            return
        except PermissionError as error:
            if getattr(error, "winerror", None) not in (5, 32):
                raise
        time.sleep(delay)
    directory.cleanup()


def stage_fixture(repository, *files):
    git = ["git", "-C", str(repository), "-c", "core.autocrlf=false"]
    for args in (["init", "--quiet"], ["add", "--", *files]):
        subprocess.run([*git, *args], env=isolated_env(), check=True)


class CheckAsciiTests(TempDirTestCase):
    def repository(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(remove_repository, temp)
        root = Path(temp.name).resolve()
        (root / "tools").mkdir()
        checker = root / "tools" / "check_ascii.py"
        shutil.copyfile(SCRIPT, checker)
        return root, checker

    def run_checker(self, *arguments: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [sys.executable, str(SCRIPT), *arguments],
            cwd=NESTED_WORKING_DIRECTORY,
            capture_output=True,
            text=True,
            encoding="utf-8", errors="strict",
            env=isolated_env(),
            check=False,
        )

    def test_inherited_repository_settings_do_not_redirect_a_temporary_git_index(self):
        with mock.patch.dict(os.environ, GIT_DIR="unrelated", GIT_INDEX_FILE="other"):
            self.assertFalse(any(key.startswith("GIT_") for key in isolated_env()))

    def test_repository_cleanup_retries_transient_locks_and_propagates_persistent_errors(self):
        for code, permanent in ((5, False), (32, False), (32, True), (None, True)):
            with self.subTest(code=code, permanent=permanent), mock.patch.object(time, "sleep") as wait:
                failure = PermissionError("locked repository")
                failure.winerror = code
                directory = mock.Mock()
                directory.cleanup.side_effect = failure if permanent else [failure, None]
                if permanent:
                    with self.assertRaises(PermissionError) as error:
                        remove_repository(directory)
                    self.assertIs(error.exception, failure)
                else:
                    remove_repository(directory)
                self.assertEqual(wait.called, code is not None)
                self.assertEqual(directory.cleanup.call_count, wait.call_count + 1)

    def test_failed_enumeration_and_reads_are_check_errors(self):
        missing = self.tmp() / "absent.rs"
        result = self.run_checker("--check", "--path", str(missing))
        self.assertEqual(result.returncode, 2)
        self.assertIn("missing Rust source", result.stderr)
        for error in (OSError(), subprocess.CalledProcessError(2, "git")):
            with self.subTest(error=error), mock.patch.object(
                    check_ascii, "tracked_rust_files", side_effect=error):
                code, out, err = run_cli(check_ascii.main, prog="check_ascii.py")
                self.assertEqual((code, out), (2, ""))
                self.assertIn("cannot enumerate tracked Rust files", err)
        with mock.patch.object(check_ascii, "tracked_rust_files", return_value=[missing]):
            code, out, err = run_cli(check_ascii.main, prog="check_ascii.py")
            self.assertEqual((code, out), (2, ""))
            self.assertIn("cannot read Rust source", err)

    def test_default_check_uses_full_repository_from_nested_directory(self):
        """Check the entire tracked Rust set from inside a crate."""
        tracked = subprocess.run(
            ["git", "-C", str(REPO), "ls-files", "-z", "*.rs"], env=isolated_env(),
            capture_output=True, text=True, encoding="utf-8", errors="strict", check=True,
        ).stdout.rstrip("\0").split("\0")
        self.assertGreater(len(tracked), 0, "no tracked Rust files found")

        result = self.run_checker("--check")

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            result.stdout,
            f"OK: {len(tracked)} tracked Rust file(s), ASCII only\n",
        )
        self.assertEqual(result.stderr, "")
        default = self.run_checker()
        self.assertEqual((default.returncode, default.stdout, default.stderr), (0, result.stdout, ""))

    def test_explicit_temporary_fixture_is_detected_from_nested_directory(self):
        directory = self.tmp()
        fixture = directory / "planted.rs"
        fixture.write_bytes(b"// planted: \xc3\xa9\n")

        without_check = self.run_checker("--path", str(fixture))
        self.assertEqual(without_check.returncode, 2)
        self.assertIn("--path requires --check", without_check.stderr)
        result = self.run_checker("--check", "--path", str(fixture))

        self.assertEqual(result.returncode, 1)
        self.assertEqual(result.stdout, "")
        self.assertEqual(
            result.stderr,
            f"{fixture.as_posix()}:1:13: non-ASCII byte 0xC3\n"
            f"{fixture.as_posix()}:1:14: non-ASCII byte 0xA9\n"
            "FAILED: 1 line(s), 2 byte(s)\n",
        )

    def test_an_empty_tracked_list_is_a_broken_measurement_not_a_clean_sweep(self):
        """An empty selection cannot establish that the repository is ASCII."""
        repository, copied_script = self.repository()
        (repository / "notes.md").write_bytes(b"no Rust here\n")
        stage_fixture(repository, "notes.md")

        result = subprocess.run(
            [sys.executable, str(copied_script), "--check"],
            cwd=NESTED_WORKING_DIRECTORY, capture_output=True, text=True, check=False,
            encoding="utf-8", errors="strict", env=isolated_env(),
        )

        self.assertEqual(result.returncode, 2, result.stdout)
        self.assertNotIn("OK:", result.stdout)
        self.assertIn("no tracked Rust files", result.stderr)

    def test_default_check_detects_tracked_fixture_outside_nested_directory(self):
        repository, copied_script = self.repository()
        nested_directory = repository / "nested"
        nested_directory.mkdir()
        (nested_directory / "local.rs").write_bytes(b"// ASCII\n")
        (repository / "planted.rs").write_bytes(b"// planted: \xc3\xa9\n")
        stage_fixture(repository, "nested/local.rs", "planted.rs")

        result = subprocess.run(
            [sys.executable, str(copied_script), "--check"],
            cwd=nested_directory,
            capture_output=True,
            text=True,
            encoding="utf-8", errors="strict",
            env=isolated_env(),
            check=False,
        )

        self.assertEqual(result.returncode, 1)
        self.assertEqual(result.stdout, "")
        self.assertEqual(
            result.stderr,
            "planted.rs:1:13: non-ASCII byte 0xC3\n"
            "planted.rs:1:14: non-ASCII byte 0xA9\n"
            "FAILED: 1 line(s), 2 byte(s)\n",
        )
