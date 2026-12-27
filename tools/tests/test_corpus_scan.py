"""Guards for the shared `.vrf` corpus discovery: top level by default, the
subdirectory files it leaves out always counted, case-insensitive suffixes."""
import errno
import os
import stat
import subprocess
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

from support import TempDirTestCase, denied_listing, denied_stat, try_symlink
import atomic_io
import corpus_scan


class DiscoverTests(TempDirTestCase):
    def setUp(self):
        self.root = self.tmp()
        for name in ("a.vrf", "b.vrf", "old/c.vrf", "old/d.vrf", "old/e.vrf", "notes.txt"):
            (self.root / name).parent.mkdir(exist_ok=True)
            (self.root / name).write_bytes(b"")

    def test_top_level_only_by_default_with_the_rest_counted(self):
        scan = corpus_scan.discover(self.root, recursive=False)
        self.assertEqual([p.name for p in scan.files], ["a.vrf", "b.vrf"])
        self.assertEqual((scan.excluded, scan.recursive), (3, False))

    def test_stat_or_listing_failure_cannot_hide_a_replay(self):
        for target in (self.root, self.root / "old", self.root / "a.vrf"):
            deny = denied_stat if target.suffix else denied_listing
            with self.subTest(target=target.name), deny(target):
                for recursive in (False, True):
                    with self.subTest(recursive=recursive), self.assertRaises(PermissionError):
                        corpus_scan.discover(self.root, recursive)
                with self.assertRaises(PermissionError):
                    corpus_scan.find_replays(self.root, recursive=True)
                if target.name == "old":
                    self.assertEqual(len(corpus_scan.find_replays(self.root, recursive=False)), 2)

    def test_unresolvable_replay_does_not_disappear_from_an_otherwise_complete_scan(self):
        with (mock.patch.object(corpus_scan, "is_link", return_value=False),
              denied_stat(self.root / "a.vrf", error=OSError(errno.ELOOP, "Link cycle"))):
            for find in (corpus_scan.discover, corpus_scan.find_replays):
                with self.subTest(find=find.__name__), self.assertRaises(OSError):
                    find(self.root, recursive=True)

    def test_missing_root_or_file_is_not_a_corpus(self):
        for root in (self.root / "absent", self.root / "a.vrf"):
            with self.subTest(root=root.name):
                self.assertEqual(corpus_scan.find_replays(root, True), [])

    def test_directories_are_excluded_and_directory_links_are_not_followed(self):
        directory = self.root / "dir.vrf"
        directory.mkdir()
        (directory / ".hidden.VrF").touch()
        (self.root / ".vrf").touch()
        expected = ["a.vrf", "b.vrf", ".hidden.VrF", "c.vrf", "d.vrf", "e.vrf", "link.vrf"]
        self._link(self.root / "link", directory, directory=True)
        self._link(self.root / "link.vrf", self.root / "a.vrf")
        scan = corpus_scan.discover(self.root, True)
        self.assertCountEqual((p.name for p in scan.files), expected)
        self.assertEqual(scan.files, sorted(scan.files))

    def test_a_linked_directory_is_counted_rather_than_silently_skipped(self):
        elsewhere = self.tmp()
        (elsewhere / "f.vrf").touch()
        for link in (self.root / "link", self.root / "old" / "link"):
            self._link(link, elsewhere, directory=True)
        for recursive in (False, True):
            with self.subTest(recursive=recursive):
                scan = corpus_scan.discover(self.root, recursive)
                self.assertTrue(corpus_scan.scope_line(scan).endswith(
                    "; 2 linked directories not followed"), corpus_scan.scope_line(scan))
                self.assertNotIn("f.vrf", [p.name for p in scan.files])

    def test_a_link_whose_target_cannot_be_examined_is_counted_as_not_followed(self):
        link = self.root / "link"
        link.touch()
        links = mock.patch.object(corpus_scan, "is_link", side_effect=lambda path: path == link)
        with links, denied_stat(link):
            for recursive in (False, True):
                with self.subTest(recursive=recursive):
                    scan = corpus_scan.discover(self.root, recursive)
                    self.assertEqual((len(scan.files), scan.linked_dirs), (5 if recursive else 2, 1))

    def test_non_recursive_discovery_checks_top_level_files_once(self):
        with (mock.patch.object(Path, "stat", autospec=True, side_effect=Path.stat) as checked,
              mock.patch.object(os, "scandir", wraps=os.scandir) as walk):
            corpus_scan.discover(self.root, recursive=False)
        self.assertEqual(checked.call_args_list.count(mock.call(self.root / "a.vrf")), 1)
        self.assertEqual(walk.call_args_list, [mock.call(self.root), mock.call(self.root / "old")])

    def test_recursive_scans_everything_and_excludes_nothing(self):
        scan = corpus_scan.discover(self.root, recursive=True)
        self.assertEqual(len(scan.files), 5)
        self.assertEqual((scan.excluded, scan.recursive), (0, True))

    def test_recursive_never_lists_the_top_level_twice(self):
        scan = corpus_scan.discover(self.root, recursive=True)
        self.assertEqual(len(scan.files), len(set(scan.files)))
        self.assertTrue(scan.recursive)

    def test_a_flat_corpus_excludes_nothing_either_way(self):
        """No subdirectory at all: both modes must agree, and say so."""
        root = self.tmp()
        (root / "a.vrf").write_bytes(b"")
        (root / "b.vrf").write_bytes(b"")
        flat = corpus_scan.discover(root, recursive=False)
        deep = corpus_scan.discover(root, recursive=True)
        self.assertEqual(flat.excluded, 0)
        self.assertEqual([p.name for p in flat.files], [p.name for p in deep.files])

    def test_uppercase_extension_is_a_replay_on_case_sensitive_filesystems(self):
        """POSIX glob("*.vrf") does not match MATCH.VRF."""
        root = self.tmp()
        lower = root / "lower.vrf"
        upper = root / "UPPER.VRF"
        lower.write_bytes(b"")
        upper.write_bytes(b"")

        with (mock.patch.object(Path, "glob", side_effect=AssertionError),
              mock.patch.object(Path, "rglob", side_effect=AssertionError)):
            scan = corpus_scan.discover(root, recursive=True)
        self.assertEqual(scan.files, sorted([lower, upper]))

    def _link(self, link, target, *, directory=False):
        if not try_symlink(link, target, directory=directory):
            self._simulate_link(link, directory=directory)

    def _junction(self, link):
        result = subprocess.run(["cmd.exe", "/d", "/c", "mklink", "/J", "linked", "old"],
                                cwd=self.root, capture_output=True)
        if result.returncode == 0 and link.is_dir():
            self.addCleanup(link.rmdir)
            return
        self._simulate_link(link, directory=True, mount=True)

    def _simulate_link(self, link, *, directory, mount=False):
        if directory:
            link.mkdir()
            (link / "excluded.vrf").touch()
            junction = atomic_io._junction
            self.enterContext(mock.patch.object(atomic_io, "_junction",
                                                lambda entry: Path(entry.path) == link or junction(entry)))
        else:
            link.touch(exist_ok=False)
        info = (SimpleNamespace(st_mode=stat.S_IFDIR, st_reparse_tag=stat.IO_REPARSE_TAG_MOUNT_POINT)
                if mount else SimpleNamespace(st_mode=stat.S_IFLNK))
        lstat = Path.lstat
        self.enterContext(mock.patch.object(Path, "lstat", lambda p: info if p == link else lstat(p)))

    def test_native_directory_link_is_counted_but_never_followed_or_removed(self):
        link = self.root / "linked"
        if os.name == "nt":
            self._junction(link)
        else:
            link.symlink_to("old", target_is_directory=True)
        self.assertTrue(atomic_io.is_link(link))
        for recursive in (False, True):
            scan = corpus_scan.discover(self.root, recursive)
            self.assertEqual(scan.linked_dirs, 1)
            self.assertEqual((len(scan.files), scan.excluded), (5, 0) if recursive else (2, 3))
        with self.assertRaisesRegex(ValueError, "linked directory"):
            atomic_io.remove_tree(link, self.root)
        self.assertTrue((self.root / "old/c.vrf").is_file())

    def test_windows_junctions_are_not_traversed_including_on_python_311(self):
        for modern in (False, True):
            entries = []
            for name, junction in (("old", False), ("link", True)):
                entry = mock.Mock(spec=["path", "is_dir", "stat"] + ["is_junction"] * modern)
                entry.path = str(self.root / name)
                entry.is_dir.return_value = True
                if modern:
                    entry.is_junction.return_value = junction
                else:
                    entry.stat.return_value = SimpleNamespace(st_reparse_tag=7 if junction else 0)
                entries.append(entry)
            with (self.subTest(modern=modern), mock.patch.object(atomic_io, "os") as win,
                  mock.patch.object(atomic_io, "stat", IO_REPARSE_TAG_MOUNT_POINT=7),
                  mock.patch.object(atomic_io, "is_dir", return_value=True)):
                win.name = "nt"
                win.scandir.return_value.__enter__.return_value = entries
                _, paths, children = next(atomic_io.walk_directories(self.root))
                self.assertEqual(paths, [self.root / "old", self.root / "link"])
                self.assertEqual(children, [self.root / "old"])


class ScopeLineTests(unittest.TestCase):
    """The whole line, so count, root, mode and the excluded count -- zero
    included -- are each pinned."""

    def test_the_line_states_count_root_mode_and_excluded(self):
        root = Path("/private/player/corpus")
        top = corpus_scan.CorpusScan(files=[Path("a.vrf"), Path("b.vrf")],
                                     scanned_root=root, recursive=False, excluded=27)
        self.assertEqual(corpus_scan.scope_line(top),
                         f"corpus scope: 2 .vrf file(s) under {root} (top-level only); "
                         f"27 more in subdirectories excluded (pass --recursive to include); "
                         f"0 linked directories not followed")
        deep = corpus_scan.CorpusScan(files=[], scanned_root=root, recursive=True, excluded=0)
        self.assertEqual(corpus_scan.scope_line(deep, redact_identifiers=True),
                         "corpus scope: 0 .vrf file(s) under <private corpus> (recursive); "
                         "0 more in subdirectories excluded; 0 linked directories not followed")


class ReplayLabelTests(unittest.TestCase):
    def test_redacted_label_does_not_print_the_filename(self):
        label = corpus_scan.replay_label(
            Path("account-or-session-identifier.vrf"), 7, True)
        self.assertEqual(label, "replay-0007")
        self.assertNotIn("identifier", label)

    def test_unredacted_label_preserves_existing_output(self):
        self.assertEqual(
            corpus_scan.replay_label(Path("match.vrf"), 1, False),
            "match.vrf")


class DiagnosticTests(unittest.TestCase):
    def test_redacted_diagnostic_drops_a_subprocess_tail(self):
        detail = "exit 1: failed to open /private/player/match.vrf"
        shown = corpus_scan.diagnostic(detail, True)
        self.assertEqual(shown, "exit 1")
        self.assertNotIn("private", shown)

    def test_unredacted_diagnostic_preserves_existing_output(self):
        detail = "exit 1: useful diagnostic"
        self.assertEqual(corpus_scan.diagnostic(detail, False), detail)
