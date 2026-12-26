"""Output publishers must keep the previous complete file on write failure."""

from __future__ import annotations

import contextlib
import io
import json
import os
import pickle
import runpy
import stat
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock

import pyarrow as pa
import pyarrow.parquet as pq

from support import (CONSOLE_CASES, TOOLS, TempDirTestCase, denied_listing, denied_lstat,
                     denied_stat, link_denied, linked_output, read_parquet, refused_symlink,
                     run_cli)
from test_check_export_baseline import AGREEING_COUNTERS, manifest_quality
from test_check_metrics_baseline import RAW_METRICS
import atomic_io
import bench_export
import check_metrics_baseline
import compare_with_csharp
import extract_active_effects
import extract_spike_carrier
import summary_counters as sc


class AtomicOutputTests(TempDirTestCase):
    OLD = "previous complete output\n"

    def test_export_check_errors_do_not_echo_private_values(self):
        import check_connection_status
        import check_preserved_windows
        import check_unique_ids

        for module in (check_connection_status, check_unique_ids, check_preserved_windows):
            for kind in (OverflowError, TypeError, pa.ArrowInvalid):
                with self.subTest(module=module.__name__, kind=kind), \
                        mock.patch.object(module, "check", side_effect=kind("private-value")):
                    code, out, err = run_cli(module.main, "--export-dir", "private-export")
                    self.assertEqual((code, out), (1, ""))
                    self.assertTrue(err)
                    self.assertNotIn("private", err)

    def test_report_manifests_are_utf8_even_when_json_autodetects_another_encoding(self):
        import extract_connection_changes as changes
        import test_check_connection_status as connections
        import test_extract_aim_targets as aim
        import test_extract_item_sequences as items
        import test_extract_lives as lives

        connection = connections.CheckTests.fixture(self)
        cases = ((connections.checker, connection), (changes, connection),
                 (aim.tool, aim.fixture(self.tmp())), (items.app, items.fixture(self.tmp(), items.stream())),
                 (lives.tool, lives.fixture(self.tmp())))
        for module, export in cases:
            path = export / "manifest.json"
            text = path.read_text(encoding="utf-8")
            for encoding in ("utf-16", "utf-32-be", "utf-8-sig"):
                with self.subTest(tool=module.__name__, encoding=encoding):
                    path.write_bytes(text.encode(encoding))
                    out = self.tmp() / "report"
                    options = () if module is connections.checker else ("--out-dir", out)
                    code, stdout, stderr = run_cli(module.main, "--export-dir", export, *options)
                    self.assertEqual((code, stdout, out.exists()), (1, "", False))
                    self.assertTrue(stderr)
            path.write_text(text, encoding="utf-8")

    def test_analysis_files_never_replace_replay_names_or_headers(self):
        root = self.tmp()
        for name, data in (("input.VRF", b"original"), (".vrf", b""), ("archive.replay", b"unreadable"),
                           ("renamed.bin", bytes.fromhex("dd ef f4 43") + b"example")):
            with self.subTest(name=name):
                path = root / name
                path.write_bytes(data)
                writer = mock.Mock()
                with self.assertRaisesRegex(atomic_io.InvalidOutputError, "replay"):
                    atomic_io.atomic_write_file(path, writer)
                writer.assert_not_called()
                self.assertEqual(path.read_bytes(), data)

    def test_replacement_between_the_mode_and_header_checks_is_refused(self):
        root = self.tmp()
        target, replacement = root / "out", root / "incoming"
        target.write_bytes(b"original")
        replacement.write_bytes(b"incoming")
        real_same = os.path.samestat
        swapped = False

        def replace(first, second):
            nonlocal swapped
            same = real_same(first, second)
            if not swapped:
                swapped = True
                replacement.replace(target)
                return same
            return same if os.name == "posix" else False

        class _PosixOs:
            name = "posix"

            def __getattr__(self, attr):
                return getattr(os, attr)

        writer = mock.Mock()
        patch_os = (contextlib.nullcontext() if os.name == "posix"
                    else mock.patch.object(atomic_io, "os", _PosixOs()))
        with patch_os, mock.patch.object(os.path, "samestat", replace), \
                self.assertRaises(atomic_io.InvalidOutputError):
            atomic_io.atomic_write_file(target, writer)
        writer.assert_not_called()
        self.assertEqual(target.read_bytes(), b"incoming")

    def test_a_replay_arriving_during_publication_is_preserved(self):
        root = self.tmp()
        target = root / "analysis"
        data = bytes.fromhex("dd ef f4 43") + b"example"

        def write(stream):
            stream.write(b"analysis")
            target.write_bytes(data)

        with self.assertRaisesRegex(atomic_io.InvalidOutputError, "replay header"):
            atomic_io.atomic_write_file(target, write)
        self.assertEqual(target.read_bytes(), data)
        self.assertEqual(list(root.iterdir()), [target])

    def test_a_late_replay_header_preserves_both_members_of_a_pair(self):
        root = self.tmp()
        first, second = root / "one", root / "two"
        first.write_bytes(b"prior")
        data = bytes.fromhex("dd ef f4 43")
        with self.assertRaisesRegex(atomic_io.InvalidOutputError, "replay header"):
            with atomic_io.staged_pair(first, second) as (left, right):
                left.write_bytes(b"analysis")
                right.write_bytes(b"other")
                second.write_bytes(data)
        self.assertEqual((first.read_bytes(), second.read_bytes()), (b"prior", data))

    def test_interrupting_one_file_removes_the_partial_copy(self):
        root = self.tmp()
        target = root / "result"
        target.write_bytes(b"old")
        handles = []

        def interrupted(stream):
            handles.append(stream)
            stream.write(b"partial")
            raise KeyboardInterrupt

        with self.assertRaises(KeyboardInterrupt):
            atomic_io.atomic_write_file(target, interrupted)
        self.assertTrue(handles[0].closed)
        self.assertEqual(target.read_bytes(), b"old")
        self.assertEqual(list(root.iterdir()), [target])

    def test_directory_containment_resolves_dot_segments_and_requires_a_child(self):
        root = self.tmp() / "output"
        root.mkdir()
        self.assertEqual(atomic_io.require_descendant(root, root, allow_root=True), root)
        self.assertEqual(atomic_io.require_descendant(root / "child", root), root / "child")
        with self.assertRaisesRegex(ValueError, "operate on containment root"):
            atomic_io.require_descendant(root / "child" / "..", root)
        with self.assertRaisesRegex(ValueError, "escapes containment root"):
            atomic_io.require_descendant(root / ".." / "outside", root, allow_root=True)

    def test_pair_paths_must_be_distinct_and_neither_may_contain_the_other(self):
        root = self.tmp()
        first = root / "one"
        for left, right in ((first, first), (first, first / "two"), (first / "two", first)):
            with self.subTest(left=left, right=right), self.assertRaisesRegex(ValueError, "separate files"):
                with atomic_io.staged_pair(left, right):
                    self.fail("a conflicting pair entered publication")
            self.assertEqual(list(root.iterdir()), [])

    def test_pair_recovers_without_hard_links_and_keeps_backup_on_restore_failure(self):
        root = self.tmp()
        first, second = root / "one", root / "two"
        replace = os.replace
        for busy in (False, True):
            first.write_bytes(b"old")
            second.write_bytes(b"other")

            def refuse(src, dst):
                if busy and Path(src).suffix == ".previous":
                    raise OSError("rollback denied")
                if Path(dst) == second:
                    raise OSError("busy")
                replace(src, dst)

            with self.subTest(busy=busy), mock.patch.object(os, "link", side_effect=OSError), \
                    mock.patch.object(os, "replace", side_effect=refuse), \
                    mock.patch("sys.stderr", new_callable=io.StringIO) as errors, \
                    self.assertRaisesRegex(OSError, "busy"):
                with atomic_io.staged_pair(first, second) as (left, right):
                    left.write_bytes(b"new")
                    right.write_bytes(b"changed")
            self.assertEqual(second.read_bytes(), b"other")
            if busy:
                backup, = root.glob("*.previous")
                self.assertIn(str(backup), errors.getvalue())
                self.assertEqual(backup.read_bytes(), b"old")
            else:
                self.assertEqual(first.read_bytes(), b"old")
                self.assertEqual(set(root.iterdir()), {first, second})

    def test_rollback_cleanup_cannot_hide_the_publication_error(self):
        for existing in (False, True):
            with self.subTest(existing=existing):
                self.refuse_pair_cleanup(existing, io.StringIO())
                closed = io.StringIO()
                closed.close()
                self.refuse_pair_cleanup(existing, closed)

    def refuse_pair_cleanup(self, existing, errors):
        root = self.tmp()
        first, second = root / "one", root / "two"
        if existing:
            first.write_bytes(b"old")
        replace = os.replace

        def refuse(src, dst):
            if dst == (first if existing else second):
                raise OSError("publication failed")
            replace(src, dst)

        with (mock.patch.object(os, "replace", side_effect=refuse),
              mock.patch.object(Path, "unlink", side_effect=OSError("cleanup failed")),
              mock.patch("sys.stderr", errors),
              self.assertRaisesRegex(OSError, "publication failed")):
            with atomic_io.staged_pair(first, second) as (left, right):
                left.write_bytes(b"new")
                right.write_bytes(b"changed")
        if not errors.closed:
            self.assertIn("cleanup failed", errors.getvalue())
            self.assertIn(str(first if not existing else next(root.glob("*.previous"))), errors.getvalue())

    def test_pair_does_not_reuse_a_previous_recovery_file(self):
        root = self.tmp()
        first, second = root / "one", root / "two"
        first.write_bytes(b"old")
        with self.assertRaises(FileExistsError):
            with atomic_io.staged_pair(first, second) as (left, right):
                left.write_bytes(b"new")
                right.write_bytes(b"other")
                backup = left.parent.with_suffix(".previous")
                backup.write_bytes(b"recovery")
        self.assertEqual({p: p.read_bytes() for p in root.iterdir()}, {first: b"old", backup: b"recovery"})

    def interrupt_pair(self, target, *, old_first=True, link_backup=False):
        root = self.tmp()
        first, second = root / "one", root / "two"
        if old_first:
            first.write_bytes(b"old")
        second.write_bytes(b"other")
        real = os.link if link_backup else os.replace
        target = first if target == "first" else second
        fired = False

        def interrupt(src, dst):
            nonlocal fired
            try:
                real(src, dst)
            except OSError as exc:
                if not link_backup or not link_denied(exc):
                    raise
                with open(dst, "xb") as out:
                    out.write(Path(src).read_bytes())
            if not fired and (link_backup or Path(dst) == target):
                fired = True
                raise KeyboardInterrupt

        with mock.patch.object(atomic_io.os, "link" if link_backup else "replace",
                               side_effect=interrupt), self.assertRaises(KeyboardInterrupt):
            with atomic_io.staged_pair(first, second) as (left, right):
                left.write_bytes(b"new")
                right.write_bytes(b"changed")
        return root, first, second

    def test_pair_interrupt_after_first_replace_restores_old_files(self):
        for old_first in (True, False):
            with self.subTest(old_first=old_first):
                root, first, second = self.interrupt_pair("first", old_first=old_first)
                expected = {first: b"old", second: b"other"} if old_first else {second: b"other"}
                self.assertEqual({p: p.read_bytes() for p in root.iterdir()}, expected)

    def test_pair_interrupt_after_second_replace_keeps_new_pair(self):
        root, first, second = self.interrupt_pair("second")
        self.assertEqual({p: p.read_bytes() for p in root.iterdir()},
                         {first: b"new", second: b"changed"})

    def test_pair_interrupt_after_backup_link_removes_backup(self):
        root, first, second = self.interrupt_pair("first", link_backup=True)
        self.assertEqual({p: p.read_bytes() for p in root.iterdir()},
                         {first: b"old", second: b"other"})

    def test_pair_keeps_previous_first_output_when_its_stat_is_denied(self):
        root = self.tmp()
        first, second = root / "one", root / "two"
        first.write_bytes(b"old")
        second.write_bytes(b"other")
        replace = os.replace

        def fail_second(src, dst):
            if Path(dst) == second:
                raise OSError("busy")
            replace(src, dst)

        with (contextlib.ExitStack() as stack,
              mock.patch.object(os, "replace", side_effect=fail_second) as rename,
              self.assertRaises(PermissionError)):
            with atomic_io.staged_pair(first, second) as (left, right):
                left.write_bytes(b"new")
                right.write_bytes(b"changed")
                stack.enter_context(denied_stat(first))
        rename.assert_not_called()
        self.assertEqual((first.read_bytes(), second.read_bytes()), (b"old", b"other"))

    def test_pair_preserves_the_backup_when_the_second_rename_is_uncertain(self):
        root = self.tmp()
        first, second = root / "one", root / "two"
        first.write_bytes(b"old")
        second.write_bytes(b"other")
        replace = os.replace
        errors = io.StringIO()
        with contextlib.ExitStack() as stack:
            def fail_second(src, dst):
                if Path(dst) == second:
                    stack.enter_context(denied_stat(Path(src)))
                    raise OSError("busy")
                replace(src, dst)

            with (mock.patch.object(os, "replace", side_effect=fail_second),
                  contextlib.redirect_stderr(errors), self.assertRaisesRegex(OSError, "busy")):
                with atomic_io.staged_pair(first, second) as (left, right):
                    left.write_bytes(b"new")
                    right.write_bytes(b"changed")
        backup, = root.glob("*.previous")
        self.assertEqual((backup.read_bytes(), second.read_bytes()), (b"old", b"other"))
        self.assertIn(str(backup), errors.getvalue())

    def test_pair_interrupted_while_rolling_back_keeps_the_backup(self):
        root = self.tmp()
        first, second = root / "one", root / "two"
        first.write_bytes(b"old")
        second.write_bytes(b"other")
        replace = os.replace

        def fail_second(src, dst):
            if Path(dst) == second:
                raise OSError("busy")
            replace(src, dst)

        with (mock.patch.object(os, "replace", side_effect=fail_second),
              mock.patch.object(atomic_io, "_roll_back", side_effect=KeyboardInterrupt),
              self.assertRaises(KeyboardInterrupt)):
            with atomic_io.staged_pair(first, second) as (left, right):
                left.write_bytes(b"new")
                right.write_bytes(b"changed")
        backup, = root.glob("*.previous")
        self.assertEqual((first.read_bytes(), backup.read_bytes()), (b"new", b"old"))

    def test_a_pair_rewrite_keeps_each_targets_permissions(self):
        self.addCleanup(os.umask, os.umask(0o022))
        root = self.tmp()
        first, second = root / "one", root / "two"
        for modes in ((0o600, 0o600), (0o600, None), (0o664, 0o640)):
            expected = []
            for path, mode in zip((first, second), modes):
                path.unlink(missing_ok=True)
                path.write_bytes(b"old")
                if mode is not None:
                    path.chmod(mode)
                expected.append(permissions(path))
                if mode is None:
                    path.unlink()  # A new file gets the umask's bits.
            with self.subTest(modes=modes):
                with atomic_io.staged_pair(first, second) as (left, right):
                    left.write_bytes(b"new")
                    atomic_io.atomic_write_text(right, "new")
                self.assertEqual([permissions(first), permissions(second)], expected)

    def test_remove_tree_denied_stat_keeps_the_tree(self):
        root = self.tmp()
        victim = root / "victim"
        victim.mkdir()
        kept = victim / "kept"
        kept.write_bytes(b"keep")
        with denied_stat(victim), self.assertRaises((ValueError, OSError)):
            atomic_io.remove_tree(victim, root)
        self.assertEqual(kept.read_bytes(), b"keep")

    def test_remove_tree_refuses_symlink_and_keeps_the_target(self):
        root = self.tmp()
        victim = root / "victim"
        victim.mkdir()
        kept = victim / "kept"
        kept.write_bytes(b"keep")
        link = root / "link"
        with refused_symlink(link, victim, "lstat", directory=True):
            with self.assertRaises((ValueError, OSError)):
                atomic_io.remove_tree(link, root)
            self.assertEqual(kept.read_bytes(), b"keep")
            self.assertTrue(victim.is_dir())

    def test_denied_ancestor_does_not_look_like_a_missing_output(self):
        root = self.tmp()
        locked = root / "locked"
        locked.mkdir()
        if os.name == "nt":
            # Windows resolves a whole path, POSIX one component at a time.
            lookup = os.path._getfinalpathname

            def checked(path):
                if Path(path).is_relative_to(locked):
                    raise PermissionError(13, "Permission denied", path, 5)
                return lookup(path)
            denial = mock.patch.object(os.path, "_getfinalpathname", checked)
        else:
            denial = denied_lstat(locked)
        with denial:
            for path in (locked / "out", root / "missing" / ".." / "locked" / "out"):
                for call, args in ((atomic_io.output_entry, (path,)),
                                   (atomic_io.refuse_input_path, (path, [])),
                                   (atomic_io.refuse_input_path, (root / "other", [path])),
                                   (atomic_io.require_descendant, (path, root))):
                    with self.subTest(path=path, call=call.__name__), self.assertRaises(PermissionError):
                        call(*args)

            # Older Python patch releases stop at the first missing component.
            # A later '..' can also hide the denied lookup from a second pass.
            with mock.patch.object(atomic_io, "os", wraps=os) as legacy:
                del legacy.path.ALLOW_MISSING
                legacy.name = "posix"
                base = root / "missing" / ".."
                self.assertEqual(atomic_io.output_entry(base / "out"), root.resolve() / "out")
                with self.assertRaises(PermissionError):
                    atomic_io.output_entry(base / "locked" / "sub" / ".." / ".." / "out")

    def test_alias_check_refuses_a_link_cycle(self):
        link = self.tmp() / "cycle"
        try:
            link.symlink_to(link)
        except OSError as exc:
            if not link_denied(exc):
                raise
            # Older pathlib raises RuntimeError for a link cycle.
            self.enterContext(mock.patch.object(Path, "resolve", side_effect=RuntimeError("loop")))
        with self.assertRaises((ValueError, OSError)):
            atomic_io.refuse_input_path(link, ())

    def test_legacy_resolution_checks_the_target_of_a_dangling_parent_link(self):
        root = self.tmp().resolve()
        link = root / "link"
        resolve = Path.resolve

        def lookup(path, strict=False):
            if path == link:
                if strict:
                    raise FileNotFoundError(path)
                return resolve(root / readlink.return_value)
            if path == root / "locked" and strict:
                raise PermissionError(path)
            return resolve(path, strict=strict)

        # Simulate links even on Windows hosts without symlink privileges.
        with (mock.patch.object(atomic_io, "os", wraps=os) as legacy,
              mock.patch.object(Path, "resolve", lookup),
              mock.patch.object(atomic_io, "is_link", lambda path: path == link),
              mock.patch.object(Path, "readlink") as readlink):
            del legacy.path.ALLOW_MISSING
            legacy.name = "posix"
            base = Path("missing") / ".."
            for target, error in ((base / "locked" / "..", PermissionError), (base / "link", ValueError)):
                readlink.return_value = target
                with self.subTest(target=target), self.assertRaises(error):
                    atomic_io.output_entry(link / "out")
            readlink.return_value = Path("missing")
            self.assertEqual(atomic_io.output_entry(link / "out"), root / "missing" / "out")

    def test_legacy_windows_resolves_dotdot_before_following_links(self):
        root = self.tmp().resolve()
        target, link = root / "sub" / "real", root / "link"
        target.mkdir(parents=True)
        with (refused_symlink(link, target, "resolve", directory=True),
              mock.patch.object(atomic_io, "os", wraps=os) as legacy):
            del legacy.path.ALLOW_MISSING
            legacy.name = "nt"
            self.assertEqual(atomic_io.output_entry(link / ".." / "out"), root / "out")

    def test_creating_a_missing_parent_cannot_expose_an_existing_file(self):
        for error in (FileExistsError, PermissionError):
            with self.subTest(error=error.__name__):
                root = self.tmp()
                saved = root / "saved"
                saved.write_bytes(b"previous")
                alias = root / "missing" / ".." / saved.name
                with contextlib.ExitStack() as stack:
                    if error is PermissionError:
                        stack.enter_context(denied_lstat(saved))
                        stack.enter_context(denied_stat(saved))
                    # Simulate the unresolved POSIX lookup even when Windows
                    # normalizes the path before the OS sees it.
                    exists = Path.exists
                    stack.enter_context(mock.patch.object(
                        Path, "exists", lambda p: p != alias and exists(p)))
                    with self.assertRaises(error):
                        atomic_io.atomic_write_text(alias, "new")
                    peer = root / "peer"
                    for pair in ((alias, peer), (peer, alias)):
                        with self.subTest(pair=pair), self.assertRaises(error):
                            with atomic_io.staged_pair(*pair):
                                self.fail("a hidden destination must be refused before staging")
                    self.assertFalse(peer.exists())
                self.assertEqual(saved.read_bytes(), b"previous")
                self.assertFalse((root / "missing").exists())

    def test_an_atomic_file_never_replaces_a_special_entry(self):
        root = self.tmp()
        target = root / "special"
        target.write_bytes(b"previous")
        real_stat = Path.lstat
        for kind in (stat.S_IFCHR, stat.S_IFBLK, stat.S_IFIFO, stat.S_IFSOCK):
            def special(path, *args, **kwargs):
                if path == target:
                    return mock.Mock(st_mode=kind | 0o600, st_reparse_tag=0)
                return real_stat(path, *args, **kwargs)

            writer = mock.Mock()
            with (self.subTest(kind=kind), mock.patch.object(Path, "lstat", special),
                  self.assertRaisesRegex(ValueError, "regular file")):
                atomic_io.atomic_write_file(target, writer)
            writer.assert_not_called()
            self.assertEqual(target.read_bytes(), b"previous")

    def test_permission_lookup_must_still_identify_the_checked_output(self):
        root = self.tmp()
        target, other = root / "out", root / "other"
        target.write_bytes(b"previous")
        other.write_bytes(b"different")
        original = Path.stat
        writer = mock.Mock()

        def changed(path, *args, **kwargs):
            if path == target:
                self.assertFalse(kwargs.get("follow_symlinks", True))
                return original(other)
            return original(path, *args, **kwargs)

        # Keep lstat independent of Path.stat, as it is on Python 3.14.
        with (mock.patch.object(Path, "lstat", lambda path: os.lstat(path)),
              mock.patch.object(Path, "stat", changed),
              self.assertRaisesRegex(atomic_io.InvalidOutputError, "output changed")):
            atomic_io.atomic_write_file(target, writer)
        writer.assert_not_called()
        self.assertEqual(target.read_bytes(), b"previous")
        self.assertEqual(other.read_bytes(), b"different")
        self.assertEqual(set(root.iterdir()), {target, other})

    def test_windows_device_aliases_are_refused_before_any_lookup(self):
        with (mock.patch.object(atomic_io, "os", wraps=os) as windows,
              mock.patch.object(atomic_io, "output_entry") as lookup):
            windows.name = "nt"
            windows.path = mock.Mock()
            windows.path.isreserved.return_value = True
            with self.assertRaisesRegex(ValueError, "regular file"):
                atomic_io.require_regular_output(Path("NUL"))
            lookup.assert_not_called()

    def test_an_atomic_file_refuses_same_directory_links_including_dangling_links(self):
        root = self.tmp()
        target = root / "ordinary"
        target.write_bytes(b"private")
        for destination in (target, root / "absent"):
            with (self.subTest(destination=destination.name),
                  refused_symlink(root / "output", destination, "lstat"),
                  self.assertRaisesRegex(ValueError, "regular file")):
                atomic_io.atomic_write_text(root / "output", "unexpected")
        self.assertEqual(target.read_bytes(), b"private")
        self.assertEqual(list(root.iterdir()), [target])

    def test_a_pair_cannot_publish_twice_to_one_case_insensitive_entry(self):
        root = self.tmp()
        source, other = root / "a.json", root / "A.JSON"
        source.write_bytes(b"one")
        if not other.exists():
            other.touch()
        with (mock.patch.object(os.path, "samefile", return_value=True),
              self.assertRaisesRegex(ValueError, "separate files")):
            with atomic_io.staged_pair(source, other):
                self.fail("paired aliases must be refused before staging")

    def test_a_valid_long_filename_leaves_room_for_the_temporary_file(self):
        # 252 UTF-8 bytes, but only 84 characters on Windows.
        root = self.tmp()
        output = root / ("\uc6d0" * 84)
        atomic_io.atomic_write_text(output, "new")
        self.assertEqual(output.read_bytes(), b"new")
        self.assertEqual(list(root.iterdir()), [output])

    def test_new_outputs_get_the_umask_permissions_of_an_ordinary_file_or_directory(self):
        self.addCleanup(os.umask, os.umask(0o027))
        root = self.tmp()
        source = root / "source"
        source.mkdir()
        (root / "file").write_bytes(b"")
        (root / "directory").mkdir()
        atomic_io.atomic_write_text(root / "new", "x")
        atomic_io.staged_output(source, root / "report", (), lambda _: {}, prefix=".test-")
        self.assertEqual(
            [permissions(root / name) for name in ("new", "report/receipt.json", "report")],
            [permissions(root / name) for name in ("file", "file", "directory")])

    def test_a_rewrite_keeps_the_targets_permissions_from_the_first_byte(self):
        self.addCleanup(os.umask, os.umask(0o022))
        out = self.tmp() / "out"
        for mode in (0o600, 0o664):
            out.write_bytes(b"old")
            out.chmod(mode)
            expected, staged = permissions(out), []

            def write(handle):
                staged.append(stat.S_IMODE(os.fstat(handle.fileno()).st_mode))
                handle.write(b"new")

            with self.subTest(mode=oct(mode)):
                atomic_io.atomic_write_file(out, write)
                self.assertEqual((permissions(out), staged, out.read_bytes()),
                                 (expected, [expected], b"new"))

    def test_a_failed_unlink_does_not_hide_a_write_or_replace_error(self):
        for step in ("write", "replace"):
            root = self.tmp()
            output = root / "output"
            output.write_bytes(b"previous")
            write = mock.Mock(side_effect=OSError("write failed") if step == "write" else None)
            with (self.subTest(step=step),
                  mock.patch.object(os, "replace", side_effect=OSError("replace failed")),
                  mock.patch.object(Path, "unlink", side_effect=OSError("unlink denied")),
                  mock.patch("sys.stderr", new_callable=io.StringIO) as errors,
                  self.assertRaisesRegex(OSError, f"{step} failed")):
                atomic_io.atomic_write_file(output, write)
            leftover, = root.glob(".vrfkit-*.tmp")
            self.assertIn(leftover.name, errors.getvalue())
            self.assertNotIn(str(root), errors.getvalue())
            self.assertEqual(output.read_bytes(), b"previous")

    def test_busy_pair_staging_does_not_hide_a_writer_failure(self):
        root = self.tmp()
        with (mock.patch.object(atomic_io.shutil, "rmtree", side_effect=OSError("busy")),
              mock.patch("sys.stderr", new_callable=io.StringIO) as errors,
              self.assertRaisesRegex(ValueError, "writer failed")):
            with atomic_io.staged_pair(root / "one", root / "two"):
                raise ValueError("writer failed")
        self.assertEqual(len(list(root.iterdir())), 2)
        for stage in root.iterdir():
            self.assertIn(stage.name, errors.getvalue())

    def assert_preserved_when_replace_fails(
        self, output: Path, operation, *, previous: str | None = None
    ) -> None:
        previous = self.OLD if previous is None else previous
        output.parent.mkdir(parents=True, exist_ok=True)
        output.write_text(previous, encoding="utf-8")
        with mock.patch.object(
            atomic_io.os, "replace", side_effect=OSError("simulated replace failure")
        ):
            with self.assertRaisesRegex(OSError, "simulated replace failure"):
                operation()
        self.assertEqual(output.read_text(encoding="utf-8"), previous)

    def test_json_cli_refuses_inputs_keeps_hard_links_and_the_old_file(self):
        root = self.tmp()
        export = root / "export"
        export.mkdir()
        table, source, out = export / "fields.parquet", root / "tool.py", root / "out.json"
        for path in (table, export / "manifest.json", source):
            path.write_text("input", encoding="utf-8")

        def run(target):
            return run_cli(lambda argv: atomic_io.run_json_cli("", lambda e: {"n": 1}, lambda d, o: ["ok"],
                                                               argv, sources=[source]),
                           "--export", export, "--out", target)[0]

        for target in (table, export / "manifest.json", source):
            with self.subTest(target=target.name):
                self.assertEqual(run(target), 1)
                self.assertEqual(target.read_text(encoding="utf-8"), "input")
        # A hard link to an input is replaced by name; the input keeps its bytes.
        with linked_output(table, out):
            self.assertEqual(run(out), 0)
            self.assertEqual((table.read_text(encoding="utf-8"), out.read_text(encoding="utf-8")),
                             ("input", '{"n": 1}\n'))
        out.write_text(self.OLD, encoding="utf-8")
        with mock.patch.object(atomic_io.os, "replace", side_effect=OSError("simulated")):
            self.assertEqual(run(out), 1)
        self.assertEqual(out.read_text(encoding="utf-8"), self.OLD)

    def test_a_case_only_alias_of_an_input_is_refused(self):
        """A case-insensitive file system gives one file both spellings."""
        root = self.tmp()
        source, alias = root / "fields.parquet", root / "Fields.PARQUET"
        source.write_bytes(b"input")
        try:
            os.link(source, alias)
        except FileExistsError:
            pass  # already case-insensitive
        except OSError as exc:
            if not link_denied(exc):
                raise
            alias.write_bytes(b"input")
            self.enterContext(mock.patch.object(os.path, "samefile", return_value=True))
        with self.assertRaisesRegex(ValueError, "aliases an input"):
            atomic_io.refuse_input_path(alias, [source])
        # The same name elsewhere is not an alias, hard link or not.
        (root / "copy").mkdir()
        with linked_output(source, root / "copy" / "fields.parquet"):
            atomic_io.refuse_input_path(root / "copy" / "fields.parquet", [source])
            atomic_io.atomic_write_text(root / "copy" / "fields.parquet", "new")
        self.assertEqual(source.read_bytes(), b"input")

    def test_case_and_normalization_aliases_also_protect_implementation_files(self):
        root = self.tmp()
        source = root / "Caf\u00e9" / "tool.py"
        alias = root / "CAFE\u0301" / "TOOL.PY"
        source.parent.mkdir()
        source.write_bytes(b"source")
        alias.parent.mkdir(exist_ok=True)
        alias.touch(exist_ok=True)
        # Simulate the volume reporting both spellings as the same entry.
        with mock.patch.object(os.path, "samefile", return_value=True):
            with self.assertRaisesRegex(ValueError, "aliases an input"):
                atomic_io.refuse_input_path(alias, [source])
            with (mock.patch.object(atomic_io, "__file__", str(source)),
                  self.assertRaisesRegex(ValueError, "aliases an input")):
                atomic_io.refuse_input_path(alias, ())
        self.assertEqual(source.read_bytes(), b"source")

    def test_special_entry_created_while_writing_is_preserved(self):
        root = self.tmp()
        destination = root / "output"

        def write(handle):
            handle.write(b"new")
            destination.mkdir()

        with self.assertRaisesRegex(ValueError, "regular file"):
            atomic_io.atomic_write_file(destination, write)
        self.assertEqual(list(root.iterdir()), [destination])
        self.assertTrue(destination.is_dir())

    def test_benchmark_baseline_update_preserves_previous_file(self):
        root = self.tmp()
        executable = root / "vrfkit"
        replay = root / "match.vrf"
        executable.write_bytes(b"exe")
        replay.write_bytes(b"replay")
        baseline = root / "bench.json"

        def update():
            with mock.patch.object(bench_export, "time_export", return_value=[1.0]):
                run_cli(bench_export.main, "--exe", executable, "--replay", replay, "--baseline", baseline,
                        "--repeats", "1", "--update", prog="bench_export.py")

        self.assert_preserved_when_replace_fails(
            baseline, update, previous='{"sentinel": "previous"}\n'
        )

    def test_metrics_baseline_update_preserves_previous_file(self):
        root = self.tmp()
        executable = root / "vrfkit"
        compute_metrics = root / "compute_metrics.py"
        replay = root / "match.vrf"
        for path in (executable, compute_metrics, replay):
            path.write_bytes(b"fixture")
        baseline = root / "metrics.json"
        healthy = dict.fromkeys(sc.METRIC_INT_FIELDS, 0)
        healthy.update(rounds_rpc=1, rounds_objective=1, players=1,
                       team_score={"Blue": 1, "Red": 0}, damage_dealt=0.0)

        def update():
            with mock.patch.multiple(check_metrics_baseline, COMPUTE_METRICS=compute_metrics,
                                     REPLAYS={"13.01": str(replay)},
                                     run_one=mock.Mock(return_value=("13.01", healthy, ""))):
                run_cli(check_metrics_baseline.main, "--exe", executable, "--baseline", baseline,
                        "--jobs", "1", "--update", prog="check_metrics_baseline.py")

        self.assert_preserved_when_replace_fails(
            baseline, update, previous='{"metrics": {"old": {}}}\n'
        )

    def test_comparison_report_preserves_previous_file(self):
        root = self.tmp()
        csharp = root / "csharp"
        vrfkit = root / "vrfkit"
        csharp.mkdir()
        vrfkit.mkdir()
        (csharp / "manifest.json").write_text("{}", encoding="utf-8")
        (vrfkit / "manifest.json").write_text("{}", encoding="utf-8")
        (csharp / "events.ndjson").touch()
        report = vrfkit / "comparison_report.txt"

        stubs = {"compare_totals": "totals", "compare_group_paths": "groups",
                 "compare_group_field_coverage": ("coverage", []), "compare_rpc_names": "rpcs",
                 "compare_movement": "movement", "compare_raw_blobs": "raw"}

        def generate():
            with mock.patch.multiple(compare_with_csharp,
                                     **{name: mock.Mock(return_value=v) for name, v in stubs.items()}):
                run_cli(compare_with_csharp.main, csharp, vrfkit, prog="compare_with_csharp.py")

        self.assert_preserved_when_replace_fails(report, generate)

    def run_parquet_cli(self, module, build_name, built, output):
        """Run one Parquet-writing CLI on a stubbed build() result."""
        with mock.patch.object(module, build_name, return_value=built):
            run_cli(module.main, "--export", output.parent, "--out", output, prog=f"{module.__name__}.py")

    def test_spike_carrier_parquet_preserves_previous_file(self):
        temp = self.tmp()
        output = temp / "spike_carrier.parquet"
        self.assert_preserved_when_replace_fails(
            output,
            lambda: self.run_parquet_cli(
                extract_spike_carrier, "build", ([], {}, 0, {}), output
            ),
        )

    def test_active_effects_parquet_preserves_previous_file(self):
        temp = self.tmp()
        output = temp / "active_effects.parquet"
        self.assert_preserved_when_replace_fails(
            output,
            lambda: self.run_parquet_cli(
                extract_active_effects, "build_with_tally",
                ([], {"went_dormant": 0}), output
            ),
        )

    def test_parquet_scripts_report_write_failures_without_a_traceback(self):
        root = self.tmp()
        (root / "manifest.json").write_bytes(b"{}")
        actors = ("time_ms", "actor_net_guid", "event", "class_path", "spawn_x", "spawn_y", "spawn_z")
        fields = ("time_ms", "packet_id", "actor_net_guid", "object_net_guid",
                  "group_path", "field_name", "value_i64", "value_str")
        for name, columns in (("fields", fields), ("actors", actors)):
            pq.write_table(pa.table({k: [] for k in columns}), root / f"{name}.parquet")

        def script():
            with self.assertRaises(SystemExit) as exit_status:
                runpy.run_path(sys.argv[0], run_name="__main__")
            return exit_status.exception.code

        out, tracks = root / "out.parquet", root / "tracks.parquet"
        for module, extra in ((extract_spike_carrier, ()), (extract_active_effects, ()),
                              (extract_active_effects, ("--tracks", tracks))):
            with self.subTest(script=module.__name__, extra=extra):
                out.write_bytes(b"previous")
                with mock.patch.object(pq, "write_table", side_effect=OSError("disk full")) as write:
                    code, stdout, stderr = run_cli(script, "--export", root, "--out", out,
                                                   *extra, prog=module.__file__)
                write.assert_called_once()
                self.assertEqual((code, stdout, stderr), (1, "", "FAILED: disk full\n"))
                self.assertEqual(out.read_bytes(), b"previous")
                self.assertFalse(tracks.exists())
                self.assertFalse(list(root.glob(".vrfkit-*")))

    def test_script_entrypoints_report_replacement_failure(self):
        root = self.tmp()
        baseline = root / "baseline.json"
        previous = b'{"replays": {"13.01": "match.vrf"}}\n'
        for path in (root / "match.vrf", root / "pipeline/metrics/compute_metrics.py"):
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(b"fixture")
        out = root / "export_check"
        out.mkdir()
        for name in atomic_io.PARQUET_FILES:
            pq.write_table(pa.table({}), out / f"{name}.parquet")
        (out / "manifest.json").write_text(json.dumps({"quality": manifest_quality()}), encoding="utf-8")
        export_summary = "\n".join(
            sc.render(line, {key: AGREEING_COUNTERS.get(key, 0) for key in line.keys}).replace(",", "")
            for line in sc.lines("P", False))

        def fake_run(cmd, timeout=None):
            if cmd[1] == "validate":
                return 0, ("Branch: 13.01\nTotal content blocks: 1\nFields emitted: 1\nRPCs emitted: 1\n"
                           "Malformed framing: 0\nSkipped bits: 0\nORACLE PASS RATE: 100.000000%\n")
            if Path(cmd[1]).name == "compute_metrics.py":
                Path(cmd[cmd.index("-o") + 1]).write_text(json.dumps(RAW_METRICS), encoding="utf-8")
            return 0, export_summary if cmd[1] == "export" else ""

        real_replace = os.replace
        replaced = []
        old_doc = json.loads(previous)

        def refuse(src, dst):
            if Path(dst) != baseline:
                return real_replace(src, dst)
            self.assertEqual(Path(dst).read_bytes(), previous)
            self.assertRegex(Path(src).name, r"^\.vrfkit-.*\.tmp$")
            fresh = json.loads(Path(src).read_bytes())
            self.assertIsInstance(fresh, dict)
            self.assertNotEqual(fresh, old_doc)
            replaced.append(Path(src))
            raise OSError("simulated replace failure")

        env = {k: v for k, v in os.environ.items() if not k.startswith("VRFKIT_")}
        env["VRFKIT_VALPLAY_DIR"] = "."
        for script, extra in (
                ("bench_export.py", ["--replay", "match.vrf", "--repeats", "1"]),
                ("check_metrics_baseline.py", ["--jobs", "1"]),
                ("check_export_baseline.py", ["--replay", "match.vrf", "--out", "export_check"]),
                ("check_corpus_baseline.py", ["--corpus", "."])):
            with self.subTest(script=script):
                baseline.write_bytes(previous)
                replaced.clear()
                stdout, stderr = io.StringIO(), io.StringIO()
                args = [str(TOOLS / script), "--exe", "match.vrf", "--baseline", "baseline.json", "--update", *extra]
                with (contextlib.chdir(root), mock.patch.object(sys, "argv", args),
                      mock.patch.dict(os.environ, env, clear=True),
                      mock.patch.object(tempfile, "tempdir", str(root)),
                      mock.patch.object(os, "replace", refuse), mock.patch.object(sc, "run", fake_run),
                      mock.patch("sys.stdout", stdout), mock.patch("sys.stderr", stderr),
                      self.assertRaises(SystemExit) as raised):
                    runpy.run_path(args[0], run_name="__main__")
                self.assertEqual(raised.exception.code, 2)
                self.assertEqual(stderr.getvalue(), "FAILED: simulated replace failure\n")
                self.assertNotIn("wrote", stdout.getvalue())
                self.assertEqual(baseline.read_bytes(), previous)
                self.assertEqual(len(replaced), 1)
                self.assertFalse(replaced[0].exists())
                self.assertEqual(list(root.glob(".vrfkit-*.tmp")), [])
                self.assertEqual(list(root.glob("vrfkit-*")), [])


class SharedCliGuardTests(TempDirTestCase):
    """The shared CLIs refuse to write over the helper that implements them,
    and every Parquet view takes `parquet_cli` from one place."""

    def test_file_cli_reports_a_refused_output_without_masking_other_value_errors(self):
        directory = self.tmp()
        with contextlib.redirect_stderr(io.StringIO()) as err:
            code = atomic_io.run_file_cli(lambda: atomic_io.atomic_write_text(directory, "x"), error_code=2)
        self.assertEqual(code, 2)
        self.assertIn("regular file", err.getvalue())
        self.assertEqual(list(directory.iterdir()), [])
        with self.assertRaisesRegex(ValueError, "other"):
            atomic_io.run_file_cli(mock.Mock(side_effect=ValueError("other")))

    def test_the_parquet_cli_is_one_function_shared_by_every_view(self):
        import extract_damage_events
        import extract_round_rewards
        import extract_rounds
        for module in (extract_rounds, extract_damage_events, extract_round_rewards):
            with self.subTest(module=module.__name__):
                self.assertIs(module.parquet_cli, atomic_io.parquet_cli)

    def test_the_json_cli_will_not_overwrite_atomic_io(self):
        export = self.tmp()
        written = []
        with mock.patch.object(atomic_io, "atomic_write_json", lambda *a, **k: written.append(a)):
            code, _, err = run_cli(lambda argv: atomic_io.run_json_cli("", lambda e: {}, lambda d, o: [], argv),
                                   "--export", export, "--out", atomic_io.__file__)
        self.assertEqual(code, 1)
        self.assertIn("FAILED: output aliases an input or implementation file", err)
        self.assertEqual(written, [], "the document must not be written")

    def test_refuse_input_path_guards_atomic_io_when_stat_is_denied(self):
        source = Path(atomic_io.__file__).resolve()
        with denied_stat(source), self.assertRaises((ValueError, OSError)):
            atomic_io.refuse_input_path(source, ())

    def test_the_parquet_cli_will_not_overwrite_atomic_io_or_its_caller(self):
        export = self.tmp()
        built = []
        # A guard that failed must not turn this test into the overwrite it checks for.
        self.enterContext(mock.patch.object(atomic_io, "atomic_write_file", side_effect=AssertionError))
        for target in (atomic_io.__file__, __file__, Path(atomic_io.__file__).with_name("wire_bits.py")):
            with self.subTest(target=Path(target).name):
                code, _, err = run_cli(
                    lambda argv: atomic_io.parquet_cli("", lambda e: built.append(1) or ([], {}, []),
                                                       pa_schema(), "rows", argv, source=Path(__file__)),
                    "--export", export, "--out", target)
                self.assertEqual(code, 1)
                self.assertIn("FAILED: output aliases an input or implementation file", err)
        self.assertEqual(built, [], "build() must not run for a refused output")

    def test_export_views_fail_cleanly_when_a_numeric_projection_overflows(self):
        out = self.tmp() / "old"
        out.write_bytes(b"prior")
        build = mock.Mock(side_effect=OverflowError("invalid measurement"))
        for mode, call in (
                ("json", lambda argv: atomic_io.run_json_cli("", build, None, argv)),
                ("parquet", lambda argv: atomic_io.parquet_cli(
                    "", build, pa_schema(), "rows", argv, source=Path(__file__))),
                ("missing", lambda argv: atomic_io.parquet_cli(
                    "", lambda _: ([{}], {}, []), pa_schema(), "rows", argv, source=Path(__file__)))):
            with self.subTest(mode=mode):
                status, stdout, stderr = run_cli(call, "--export", self.tmp(), "--out", out)
                self.assertEqual((status, out.read_bytes()), (1, b"prior"))
                self.assertIn("FAILED", stderr)
                self.assertNotIn("wrote", stdout)

    def test_summary_lines_distinguish_empty_null_and_zero(self):
        counts = {"zero": 0, "source": {"missing": 0, "seen": 1}}
        self.assertEqual(list(atomic_io.count_lines(counts, nested=True)),
                         ["  zero: 0", "  source.missing: 0", "  source.seen: 1"])
        self.assertEqual(list(atomic_io.count_lines(counts)), ["  zero: 0", "  source: {'missing': 0, 'seen': 1}"])
        self.assertEqual(atomic_io.non_null_line([], ("x", "y"), "angles"),
                         "  non-null angles: x 0/0, y 0/0")
        rows = [{"x": v} for v in (False, 0, None)]
        self.assertEqual(atomic_io.non_null_line(rows, ("x",), "shots"), "  non-null shots: x 2/3")
        self.assertEqual(atomic_io.non_null_line(rows, ("x",)), "  non-null: x 2")

    def test_parquet_views_never_silently_coerce_an_output_value(self):
        import pyarrow as pa
        out = self.tmp() / "data.parquet"
        out.write_bytes(b"prior")
        for kind, value in ((pa.int32(), 4.75), (pa.int64(), 1.0), (pa.list_(pa.int64()), [1.5]),
                            (pa.float64(), float("nan")), (pa.float64(), float("inf")),
                            (pa.string(), b"bytes")):
            schema = pa.schema([("n", kind)])
            with self.subTest(kind=kind, value=value):
                code, stdout, stderr = run_cli(
                    lambda argv: atomic_io.parquet_cli("", lambda _: ([dict(n=value)], {}, []), schema,
                                                       "rows", argv, source=Path(__file__)),
                    "--export", self.tmp(), "--out", out)
                self.assertEqual((code, out.read_bytes()), (1, b"prior"))
                self.assertNotIn("wrote", stdout)
                self.assertIn("FAILED", stderr)

    def test_parquet_publish_failure_does_not_report_success(self):
        export = self.tmp()
        out = self.tmp() / "view.parquet"
        out.write_bytes(b"previous")
        with mock.patch.object(atomic_io, "atomic_write_file", side_effect=OSError("no space")):
            code, stdout, err = run_cli(
                lambda argv: atomic_io.parquet_cli("", lambda e: ([], {}, []), pa_schema(),
                                                   "rows", argv, source=Path(__file__)),
                "--export", export, "--out", out)
        self.assertEqual(code, 1)
        self.assertIn("FAILED: no space", err)
        self.assertNotIn("wrote", stdout)
        self.assertEqual(out.read_bytes(), b"previous")

    def test_a_parquet_view_that_reports_a_problem_writes_nothing(self):
        export = self.tmp()
        out = export / "view.parquet"
        code, _, err = run_cli(
            lambda argv: atomic_io.parquet_cli("", lambda e: ([], {"n": 0}, ["bad row"]), pa_schema(),
                                               "rows", argv, source=Path(__file__)),
            "--export", export, "--out", out)
        self.assertEqual(code, 1)
        self.assertIn("FAILED: bad row", err)
        self.assertFalse(out.exists())

    def test_derived_views_cannot_create_or_nest_under_absent_export_tables(self):
        for name in ("checkpoint_fields.parquet", "checkpoint_guid_entries.parquet", "manifest.json"):
            for nested in (False, True):
                for kind in ("json", "parquet"):
                    with self.subTest(name=name, nested=nested, kind=kind):
                        export = self.tmp()
                        reserved = export / name
                        target = reserved / "derived" if nested else reserved
                        build = mock.Mock(return_value={} if kind == "json" else ([], {}, []))

                        def cli(argv):
                            if kind == "json":
                                return atomic_io.run_json_cli("", build, lambda d, o: [], argv)
                            return atomic_io.parquet_cli("", build, pa_schema(), "rows", argv, source=Path(__file__))

                        code, _, error = run_cli(cli, "--export", export, "--out", target)
                        self.assertEqual(code, 1)
                        self.assertIn("FAILED", error)
                        self.assertFalse(reserved.exists())
                        build.assert_not_called()

    def test_shared_clis_refuse_mixed_case_export_inputs(self):
        export = self.tmp()
        for name in ("Fields.PARQUET", "actors.Parquet", "MANIFEST.JSON"):
            target = export / name
            for kind in ("json", "parquet"):
                with self.subTest(name=name, cli=kind):
                    target.write_bytes(b"PROTECTED")
                    called = []
                    if kind == "json":
                        def cli(argv):
                            return atomic_io.run_json_cli(
                                "", lambda e: called.append(1) or {"n": 1},
                                lambda d, o: [], argv)
                    else:
                        def cli(argv):
                            return atomic_io.parquet_cli(
                                "", lambda e: called.append(1) or ([], {}, []),
                                pa_schema(), "rows", argv, source=Path(__file__))
                    code, _, err = run_cli(cli, "--export", export, "--out", target)
                    self.assertEqual(code, 1)
                    self.assertIn("output aliases an input or implementation file", err)
                    self.assertEqual(target.read_bytes(), b"PROTECTED")
                    self.assertEqual(called, [])

    def test_the_spike_carrier_will_not_overwrite_its_own_source(self):
        export = self.tmp()
        source = Path(extract_spike_carrier.__file__)
        before = source.read_bytes()
        self.enterContext(mock.patch.object(atomic_io, "atomic_write_file", side_effect=AssertionError))
        with mock.patch.object(extract_spike_carrier, "build", side_effect=AssertionError("must not run")):
            code, _, err = run_cli(extract_spike_carrier.main, "--export", export, "--out", source,
                                   prog="extract_spike_carrier.py")
        self.assertEqual(code, 1)
        self.assertIn("output aliases an input or implementation file", err)
        self.assertEqual(source.read_bytes(), before)


def permissions(path):
    return stat.S_IMODE(path.stat().st_mode)


def pa_schema():
    import pyarrow as pa
    return pa.schema([pa.field("n", pa.int64())])


def _report_fixture(export, stage, checkpoints=None):
    return {"counts": {"source": export.name, "stage": stage.name, "snapshots": checkpoints},
            "rejection_reasons": {}}


class ReportTests(TempDirTestCase):
    def test_report_entry_points_bind_the_checkpoint_option_and_receipt_inputs_together(self):
        root = self.tmp()
        source = root / "source"
        source.mkdir()
        (source / "main").write_bytes(b"observations")
        extract, main = atomic_io.report_tool("Test", "test", ("main",), _report_fixture,
                                              prefix=".test-", checkpoints=("saved",))
        receipt = pickle.loads(pickle.dumps(extract))(export=source, out=root / "plain")
        self.assertEqual(receipt["counts"], {"source": "source", "stage": "stage", "snapshots": False})
        self.assertEqual(list(receipt["input_sha256_before"]), ["main"])
        args = ["--export-dir", source, "--out-dir", root / "more", "--with-checkpoints"]
        self.assertEqual(run_cli(main, *args)[0], 1)
        self.assertFalse((root / "more").exists())
        (source / "saved").write_bytes(b"snapshot")
        code, out, err = run_cli(main, *args)
        self.assertEqual((code, err), (0, ""))
        doc = json.loads((root / "more" / "receipt.json").read_bytes())
        self.assertEqual(json.loads(out.splitlines()[0]), doc["counts"])
        self.assertIs(doc["counts"]["snapshots"], True)
        self.assertEqual(set(doc["input_sha256_after"]), {"main", "saved"})

    def test_report_without_checkpoint_support_does_not_forward_or_accept_the_flag(self):
        root = self.tmp()
        source = root / "source"
        source.mkdir()
        extract, _ = atomic_io.report_tool("Test", "test", (), _report_fixture, prefix=".test-")
        receipt = pickle.loads(pickle.dumps(extract))(source, root / "out")
        self.assertIsNone(receipt["counts"]["snapshots"])
        with self.assertRaises(TypeError):
            extract(source, root / "more", with_checkpoints=True)

    def test_nonfinite_receipt_aborts_publication_and_removes_the_stage(self):
        root = self.tmp()
        source = root / "source"
        source.mkdir()
        with self.assertRaises(ValueError):
            atomic_io.staged_output(source, root / "out", (), lambda _: {"value": float("nan")},
                                    prefix=".test-")
        self.assertEqual(list(root.iterdir()), [source])

    def test_writer_creating_an_empty_output_directory_is_refused(self):
        root = self.tmp()
        source = root / "source"
        source.mkdir()
        out = root / "out"

        def write(_):
            out.mkdir()
            return {}

        with self.assertRaisesRegex(ValueError, "^output directory already exists$"):
            atomic_io.staged_output(source, out, (), write, prefix=".test-")
        self.assertEqual(list(out.iterdir()), [])
        self.assertEqual(set(root.iterdir()), {source, out})

    def test_report_does_not_follow_a_dangling_destination_link(self):
        root = self.tmp()
        source = root / "source"
        source.mkdir()
        out = root / "out"
        with refused_symlink(out, root / "absent", "lstat", directory=True):
            with self.assertRaisesRegex(ValueError, "already exists"):
                atomic_io.staged_output(source, out, (), lambda _: {}, prefix=".test-")
            self.assertFalse((root / "absent").exists())

    def test_denied_lstat_never_counts_as_absent_output(self):
        for existing in (False, True):
            with self.subTest(existing=existing):
                root = self.tmp()
                source = root / "source"
                source.mkdir()
                out = root / "out"
                if existing:
                    out.mkdir()
                write = mock.Mock(return_value={})
                with denied_lstat(out), self.assertRaises(PermissionError):
                    atomic_io.staged_output(source, out, (), write, prefix=".test-")
                write.assert_not_called()
                self.assertEqual(out.exists(), existing)
                if existing:
                    self.assertEqual(list(out.iterdir()), [])
                self.assertFalse(list(root.glob(".test-*")))

    def test_stage_cleanup_failure_preserves_the_writer_error_and_hides_the_stage_path(self):
        root = self.tmp()
        source = root / "source"
        source.mkdir()

        def fail(_):
            raise ValueError("write failed")

        with mock.patch.object(atomic_io.shutil, "rmtree", side_effect=OSError("rmtree denied")), \
                mock.patch("sys.stderr", new_callable=io.StringIO) as errors, \
                self.assertRaisesRegex(ValueError, "write failed"):
            atomic_io.staged_output(source, root / "out", (), fail, prefix=".test-")
        leftover, = root.glob(".test-*")
        self.assertIn(leftover.name, errors.getvalue())
        self.assertNotIn(str(root), errors.getvalue())
        self.assertFalse((root / "out").exists())

    def test_input_iterator_is_checked_again_after_writing(self):
        root = self.tmp()
        source = root / "source"
        source.mkdir()
        path = source / "file"
        path.write_bytes(b"before")
        receipt = atomic_io.staged_output(source, root / "out", iter(["file"]), lambda _: {},
                                          prefix=".test-")
        expected = {"file": atomic_io.sha256_file(path)}
        for key in ("input_sha256_before", "input_sha256_after"):
            self.assertEqual(receipt[key], expected)

        def modify(_):
            path.write_bytes(b"after")
            return {}

        with self.assertRaisesRegex(ValueError, "input changed"):
            atomic_io.staged_output(source, root / "again", iter(["file"]), modify, prefix=".test-")
        self.assertFalse((root / "again").exists())

    def test_streams_are_compact_strict_and_closed_before_hashing(self):
        stage = self.tmp()
        with atomic_io.ndjson_files(stage, ("main", "empty")) as files:
            atomic_io.write_line(files["main"], {"x": ["\u00e9\n", None]})
            with self.assertRaises(ValueError):
                atomic_io.write_line(files["main"], {"x": float("nan")})
        self.assertTrue(all(stream.closed for stream in files.values()))
        self.assertEqual((stage / "main.ndjson").read_bytes(), b'{"x":["\\u00e9\\n",null]}\n')
        self.assertEqual((stage / "empty.ndjson").read_bytes(), b"")
        nested = stage / "other"
        nested.mkdir()
        (nested / "extra.ndjson").write_bytes(b"[]\n")
        hashes = atomic_io.report_hashes(stage, ["atomic_io.py"])
        self.assertEqual(hashes["output_sha256"], {
            name: atomic_io.sha256_file(stage / name) for name in ("main.ndjson", "empty.ndjson")
        })
        self.assertEqual(hashes["source_sha256"], {
            "atomic_io.py": atomic_io.sha256_file(Path(atomic_io.__file__))
        })

    def test_report_hashes_refuses_to_list_the_stage(self):
        stage = self.tmp()
        (stage / "main.ndjson").write_bytes(b"{}\n")
        with denied_listing(stage), self.assertRaises(PermissionError):
            atomic_io.report_hashes(stage, ["atomic_io.py"])

    def test_an_open_error_closes_every_earlier_stream(self):
        stage = self.tmp()
        opened = io.StringIO()
        with mock.patch.object(Path, "open", side_effect=[opened, OSError("full")]):
            with self.assertRaisesRegex(OSError, "full"), atomic_io.ndjson_files(stage, ("first", "last")):
                self.fail("partially opened streams must not reach the extractor")
        self.assertTrue(opened.closed)

    def test_report_cli_forwards_checkpoints_and_never_prints_private_error_text(self):
        run = mock.Mock(return_value={"counts": {"n": 2}, "rejection_reasons": {"bad": 1}})

        def cli(argv):
            return atomic_io.run_report_cli("", run, "sample", argv, checkpoints=True)

        args = ("--export-dir", "from", "--out-dir", "to")
        code, out, err = run_cli(cli, *args, "--with-checkpoints")
        self.assertEqual((code, out, err), (1, '{"n": 2}\n{"bad": 1}\n', ""))
        run.assert_called_once_with(Path("from"), Path("to"), with_checkpoints=True)
        run.side_effect = ValueError("private")
        code, out, err = run_cli(cli, *args)
        self.assertEqual((code, out, err), (1, "", "sample input or output failed (ValueError)\n"))
        run.assert_called_with(Path("from"), Path("to"), with_checkpoints=False)

    def test_report_cli_effects_enable_the_extra_summary_only_on_request(self):
        run = mock.Mock(return_value={"counts": {"x": 0}, "effects": {"n": 1}, "rejection_reasons": {}})

        def cli(argv):
            return atomic_io.run_report_cli("", run, "sample", argv, effects_help="include effects",
                                            effect_summaries=("effects",))

        for options in ([], ["--with-effects"]):
            with self.subTest(options=options):
                code, out, error = run_cli(cli, "--export-dir", "from", "--out-dir", "to", *options)
                expected = ['{"x": 0}', '{}'] + (['{"n": 1}'] if options else [])
                self.assertEqual((code, out.splitlines(), error), (0, expected, ""))
                run.assert_called_with(Path("from"), Path("to"), with_effects=bool(options))

    def test_report_cli_overflow_is_a_controlled_private_error(self):
        run = mock.Mock(side_effect=OverflowError("private"))
        for text, expected in ((None, "sample input or output failed (OverflowError)"),
                               ("Could not verify the input.", "Could not verify the input.")):
            with self.subTest(text=text):
                result = run_cli(lambda argv: atomic_io.run_report_cli(
                    "", run, "sample", argv, **({"error_message": text} if text else {})),
                    "--export-dir", "from", "--out-dir", "to")
                self.assertEqual(result, (1, "", expected + "\n"))

    def test_report_cli_failure_callback_orders_summaries_and_stderr_diagnostic(self):
        def failure(receipt):
            print(json.dumps(receipt["join_rejections"], sort_keys=True), file=sys.stderr)
            return receipt["counts"]["rejected"]

        receipt = {"counts": {"rejected": 1}, "join_rejections": {"bad": 2}, "functions": {"z": 0}}
        run = mock.Mock(return_value=receipt)
        code, out, err = run_cli(
            lambda argv: atomic_io.run_report_cli(
                "", run, "sample", argv, summaries=("functions", "counts"), failure=failure),
            "--export-dir", "from", "--out-dir", "to")
        self.assertEqual((code, out, err),
                         (1, '{"z": 0}\n{"rejected": 1}\n', '{"bad": 2}\n'))

    def test_report_cli_error_detail_escapes_unencodable_text_on_strict_console(self):
        for encoding, name, escaped in CONSOLE_CASES:
            with self.subTest(encoding=encoding):
                run = mock.Mock(side_effect=ValueError(name))
                code, out, err = run_cli(
                    lambda argv: atomic_io.run_report_cli(
                        "", run, "sample", argv, error_detail=True),
                    "--export-dir", "from", "--out-dir", "to", encoding=encoding)
                self.assertEqual((code, out, err), (1, "", f"sample: {escaped}\n"))


class JsonStreamingTests(TempDirTestCase):
    """`atomic_write_json` writes the bytes `json.dumps` + newline would, from
    pieces no larger than a bounded container."""

    OPTIONS = (dict(indent=2), dict(indent=2, sort_keys=True), dict(indent=None),
               dict(indent=None, separators=(",", ":")), dict(indent=1, ensure_ascii=False),
               dict(indent=0), dict(indent="\t", sort_keys=True), dict(indent=2, allow_nan=False))

    @staticmethod
    def document():
        records = [{"n": i, "name": f"p\u00e9{i}\n\"", "tags": [i, None, True, 2.5],
                    "nested": {"b": [], "a": {}}} for i in range(23)]
        return {"records": records, "empty": [], "scalar": 1.5, "unicode": "\uc6d0",
                "rows": [[i, [i] * (i % 4)] for i in range(40)],
                "mapping": {f"k{i}": {"x": [i] * (i % 5)} for i in range(30)}}

    def test_extractor_switches_are_listed_by_the_parser_and_require_full_names(self):
        import extract_input_events
        import extract_map_targeting

        for module, flag in ((extract_input_events, "--include-events"),
                             (extract_map_targeting, "--recover-unresolved")):
            with self.subTest(flag=flag):
                output = io.StringIO()
                with contextlib.redirect_stdout(output), self.assertRaises(SystemExit) as stop:
                    module.main(["--help"])
                self.assertEqual(stop.exception.code, 0)
                self.assertIn(f"[{flag}]", output.getvalue())
                with self.assertRaises(SystemExit) as stop:
                    run_cli(module.main, "--export", self.tmp(), "--out", self.tmp() / "file", flag[:-1])
                self.assertEqual(stop.exception.code, 2)

    def test_pieces_join_to_exactly_what_json_dumps_returns(self):
        doc = self.document()
        for limit in (1, 2, 5, 7, 4096):
            with mock.patch.object(atomic_io, "JSON_CHUNK_ELEMENTS", limit):
                for options in self.OPTIONS:
                    with self.subTest(limit=limit, **{k: repr(v) for k, v in options.items()}):
                        self.assertEqual("".join(atomic_io.json_pieces(doc, **options)),
                                         json.dumps(doc, **options))

    def test_a_small_limit_really_splits_and_the_default_does_not(self):
        doc = self.document()
        with mock.patch.object(atomic_io, "JSON_CHUNK_ELEMENTS", 5):
            self.assertGreater(len(list(atomic_io.json_pieces(doc, indent=2))), 20)
        self.assertEqual(len(list(atomic_io.json_pieces(doc, indent=2))), 1)

    def test_spooled_arrays_keep_exact_json_across_batches_and_nested_splits(self):
        export = self.tmp()
        target = export / "result.json"
        rows = [{"text": "a\n\"\\\u00e9", "v": i} for i in range(113)]
        rows.insert(35, {"nested": list(range(5000))})
        rows.append({"text": "\u00e9" * (1 << 20)})
        expected = {"rows": rows, "empty": [], "count": len(rows)}

        def extract(_, *, array):
            items = array()
            for row in rows:
                items.append(row)
            return {"rows": items, "empty": array(), "count": len(items)}

        for options in (dict(indent=2, sort_keys=True),
                        dict(indent=None, ensure_ascii=False),
                        dict(indent="\t", separators=(", ", ": "), ensure_ascii=False)):
            with self.subTest(options=options):
                def cli(argv):
                    return atomic_io.run_json_cli("", extract, lambda d, o: [], argv,
                                                  spool_arrays=True, **options)

                code, _, error = run_cli(cli, "--export", export, "--out", target)
                self.assertEqual((code, error), (0, ""))
                self.assertEqual(target.read_bytes(), (json.dumps(expected, **options) + "\n").encode())

    def test_spool_errors_close_the_temporary_and_keep_the_previous_file(self):
        export = self.tmp()
        target = export / "result.json"
        target.write_bytes(b"original")

        class Full(io.StringIO):
            def write(self, text):
                raise OSError("simulated full disk")

        for stage in ("write", "extract", "encode"):
            with self.subTest(stage=stage):
                stream = Full() if stage == "write" else io.StringIO()

                def extract(_, *, array):
                    rows = array()
                    for i in range(17):
                        rows.append(i)
                    if stage == "extract":
                        raise ValueError("changed input")
                    rows.append(float("nan"))
                    return {"rows": rows}

                def cli(argv):
                    return atomic_io.run_json_cli("", extract, lambda d, o: [], argv,
                                                  spool_arrays=True, indent=2, allow_nan=False)

                with mock.patch.object(atomic_io.tempfile, "SpooledTemporaryFile", return_value=stream):
                    code, _, error = run_cli(cli, "--export", export, "--out", target)
                self.assertEqual(code, 1)
                self.assertIn("FAILED", error)
                self.assertTrue(stream.closed)
                self.assertEqual(target.read_bytes(), b"original")
                self.assertEqual(list(export.iterdir()), [target])

    def test_default_json_publication_refuses_nonfinite_or_excessive_nesting(self):
        export = self.tmp()
        target = export / "result.json"
        target.write_bytes(b"original")
        for spool in (False, True):
            for nested in (False, True):
                with self.subTest(spool=spool, nested=nested):
                    def extract(_, *, array=list):
                        rows = array()
                        rows.append(1 if nested else float("nan"))
                        return {"rows": rows}

                    def cli(argv):
                        return atomic_io.run_json_cli("", extract, lambda d, o: [], argv,
                                                      spool_arrays=spool)

                    # Simulate a platform recursion limit without exhausting the stack.
                    with mock.patch.object(atomic_io.json, "dumps", wraps=json.dumps,
                                           side_effect=RecursionError() if nested else None):
                        code, out, error = run_cli(cli, "--export", export, "--out", target)
                    self.assertEqual((code, out), (1, ""))
                    self.assertIn("FAILED", error)
                    self.assertEqual(target.read_bytes(), b"original")
                    self.assertEqual(list(export.iterdir()), [target])

    def test_the_file_is_the_dumps_bytes_with_lf_and_a_final_newline(self):
        path = self.tmp() / "doc.json"
        doc = self.document()
        with mock.patch.object(atomic_io, "JSON_CHUNK_ELEMENTS", 5):
            atomic_io.atomic_write_json(path, doc, indent=2, sort_keys=True, ensure_ascii=True)
        self.assertEqual(path.read_bytes(),
                         (json.dumps(doc, indent=2, sort_keys=True) + "\n").encode("utf-8"))
        atomic_io.atomic_write_json(path, doc)
        self.assertEqual(path.read_bytes(),
                         (json.dumps(doc, indent=2, ensure_ascii=False) + "\n").encode("utf-8"))

    def test_a_late_failure_keeps_the_previous_file_and_leaves_no_temporary(self):
        path = self.tmp() / "doc.json"
        path.write_text("previous\n", encoding="utf-8")
        doc = {"rows": [[i] for i in range(50)] + [float("nan")]}
        with mock.patch.object(atomic_io, "JSON_CHUNK_ELEMENTS", 5):
            with self.assertRaises(ValueError):
                atomic_io.atomic_write_json(path, doc, allow_nan=False)
        self.assertEqual(path.read_text(encoding="utf-8"), "previous\n")
        self.assertEqual([p.name for p in path.parent.iterdir()], ["doc.json"])

    def test_json_rows_matches_json_dumps_for_every_shape_and_option(self):
        rows = self.document()["records"]
        cases = ((0, []), (0, [[], []]), (1, [rows[:1]]),
                 (len(rows), [rows[:5], [], rows[5:17], rows[17:]]))
        options = self.OPTIONS + (dict(indent="\t", separators=(", ", ": "), ensure_ascii=False),)
        for option in options:
            for length, batches in cases:
                expected = [row for batch in batches for row in batch]
                lazy = atomic_io.JsonRows(length, lambda: iter(batches))
                for document, plain in ((lazy, expected),
                                        ({"rows": lazy, "count": len(expected)},
                                         {"rows": expected, "count": len(expected)})):
                    with self.subTest(length=length, options=option, kind=type(document).__name__):
                        self.assertEqual("".join(atomic_io.json_pieces(document, **option)),
                                         json.dumps(plain, **option))

    def test_json_rows_late_failure_keeps_previous_output_and_no_temporary(self):
        path = self.tmp() / "doc.json"
        path.write_text("previous\n", encoding="utf-8")

        def batches():
            yield [{"n": 1}]
            raise ValueError("late")

        with self.assertRaisesRegex(ValueError, "late"):
            atomic_io.atomic_write_json(path, {"rows": atomic_io.JsonRows(9, batches)})
        self.assertEqual(path.read_text(encoding="utf-8"), "previous\n")
        self.assertEqual([p.name for p in path.parent.iterdir()], ["doc.json"])
        with self.assertRaisesRegex(ValueError, "row count"):
            atomic_io.atomic_write_json(path, atomic_io.JsonRows(1, lambda: []))
        self.assertEqual(path.read_text(encoding="utf-8"), "previous\n")


class StrictJsonTests(unittest.TestCase):
    def test_excessive_json_nesting_is_an_input_error(self):
        class InvalidDocument(ValueError):
            pass

        # The actual nesting limit varies by interpreter and available stack.
        with mock.patch.object(json, "loads", side_effect=RecursionError):
            with self.assertRaisesRegex(InvalidDocument, "nesting"):
                atomic_io.strict_json_loads("[]", InvalidDocument)

    def test_finite_syntax_cannot_smuggle_an_infinity_through_the_decoder(self):
        class Overflow(ValueError):
            pass

        for number in ("1e309", "-9.5E+5000"):
            with self.subTest(number=number), self.assertRaisesRegex(Overflow, "not finite"):
                atomic_io.strict_json_loads('{"x": [' + number + ']}', Overflow, constant="not finite")
        result = atomic_io.strict_json_loads('[-0.0,1.7976931348623157e308,9007199254740993]')
        self.assertEqual(repr(result), "[-0.0, 1.7976931348623157e+308, 9007199254740993]")

    def test_duplicate_member_and_nonfinite_constant_raise_the_given_error(self):
        class Boom(ValueError):
            pass

        for text, message in (('{"a":1,"a":2}', "dup"), ('{"a":NaN}', "const"),
                              ('[Infinity]', "const")):
            with self.assertRaisesRegex(Boom, message):
                atomic_io.strict_json_loads(text, Boom, "dup", "const")
        self.assertEqual(atomic_io.strict_json_loads('{"a":[1,{"b":2}]}'), {"a": [1, {"b": 2}]})

    def test_nested_duplicates_are_refused_too(self):
        with self.assertRaises(ValueError):
            atomic_io.strict_json_loads('{"a":{"b":1,"b":2}}')


class StrictStdioEncodingTests(TempDirTestCase):
    def test_only_unencodable_characters_are_escaped(self):
        out = self.tmp() / "report.json"
        for encoding, expected in (("cp1252", "caf\xe9 \\uacb0 \\udcff"),
                                   ("utf-8", "caf\xe9 \uacb0 \\udcff")):
            code, stdout, stderr = run_cli(
                lambda args: atomic_io.run_json_cli("", lambda e: {},
                                                    lambda d, o: ["caf\xe9 \uacb0 \udcff"], args),
                "--export", out.parent, "--out", out, encoding=encoding)
            self.assertEqual((code, stdout, stderr), (0, expected + "\n", ""))

    def test_json_summary_after_publication(self):
        out = self.tmp() / "\uacb0\uacfc.json"
        code, stdout, stderr = run_cli(
            lambda args: atomic_io.run_json_cli("", lambda e: {"n": 1},
                                                lambda d, o: [f"wrote {o}"], args),
            "--export", out.parent, "--out", out, encoding="cp1252")
        self.assertEqual((code, stderr, out.read_bytes()), (0, "", b'{"n": 1}\n'))
        self.assertIn(r"\uacb0\uacfc.json", stdout)

    def test_parquet_summary_after_publication(self):
        out = self.tmp() / "\uacb0\uacfc.parquet"
        code, stdout, stderr = run_cli(
            lambda args: atomic_io.parquet_cli("", lambda e: ([{"n": 1}], {}, []),
                                               pa_schema(), "row(s)", args, source=Path(__file__)),
            "--export", out.parent, "--out", out, encoding="cp1252")
        self.assertEqual((code, stderr, read_parquet(out).to_pylist()), (0, "", [{"n": 1}]))
        self.assertIn(r"\uacb0\uacfc.parquet", stdout)

    def test_alias_diagnostic_on_strict_stderr(self):
        out = self.tmp() / "\uacb0\uacfc" / "manifest.json"
        code, stdout, stderr = run_cli(
            lambda args: atomic_io.run_json_cli("", None, None, args),
            "--export", out.parent, "--out", out, encoding="cp1252")
        self.assertEqual((code, stdout, out.exists()), (1, "", False))
        self.assertRegex(stderr, r"FAILED: output aliases.*\\uacb0\\uacfc")
