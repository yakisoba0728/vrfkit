"""Fault injection at filesystem boundaries and streaming JSON checks."""

import io
import json
import os
import unittest
from contextlib import redirect_stderr
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

from vrfkit_tools.core import atomic_io as files
from vrfkit_tools.core.errors import InvalidInput, InvalidOutputError
from vrfkit_tools.core.json_io import JsonRows, json_pieces


class PublicationTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(TemporaryDirectory())).resolve()
        self.left = self.root / "a"
        self.right = self.root / "b"
        self.old = {self.left: b"old 1", self.right: b"old 2"}
        self.new = {self.left: b"new 1", self.right: b"new 2"}
        for path, data in self.old.items():
            path.write_bytes(data)

    def snapshot(self):
        return {p: p.read_bytes() for p in self.root.iterdir()}

    def update(self):
        files.write_pair(self.left, self.right, text="new 1", other_text="new 2")

    def test_interrupt_after_each_rename(self):
        replace = os.replace
        for step, expected in (("first", self.old), ("second", self.new)):

            def interrupt(source, destination, step=step):
                replace(source, destination)
                if Path(source).name == step:
                    raise KeyboardInterrupt

            with (
                self.subTest(step=step),
                patch("os.replace", interrupt),
                self.assertRaises(KeyboardInterrupt),
            ):
                self.update()
            self.assertEqual(self.snapshot(), expected)

    def test_interrupt_after_link(self):
        link = os.link

        def interrupt(source, backup):
            link(source, backup)
            raise KeyboardInterrupt

        with patch("os.link", interrupt), self.assertRaises(KeyboardInterrupt):
            self.update()
        self.assertEqual(self.snapshot(), self.old)

    def test_existing_recovery_copy_is_never_used_or_removed(self):
        def collision(source, backup):
            backup.write_bytes(b"retained")
            raise FileExistsError

        with patch("os.link", collision), self.assertRaises(FileExistsError):
            self.update()
        (backup,) = self.root.glob("*.previous")
        self.assertEqual(self.snapshot(), {**self.old, backup: b"retained"})

    def test_uncertain_second_rename_preserves_recovery_without_path_disclosure(self):
        replace, stat = os.replace, Path.stat
        uncertain = None

        def deny_status(path, *args, **kwargs):
            if path == uncertain:
                raise PermissionError
            return stat(path, *args, **kwargs)

        def uncertain_outcome(source, destination):
            nonlocal uncertain
            if destination == self.right:
                uncertain = source
                raise OSError("rename result unknown")
            replace(source, destination)

        captured = io.StringIO()
        with (
            patch("os.replace", uncertain_outcome),
            patch.object(Path, "stat", deny_status),
            redirect_stderr(captured),
            self.assertRaisesRegex(OSError, "result unknown"),
        ):
            self.update()
        (backup,) = self.root.glob("*.previous")
        self.assertEqual(backup.read_bytes(), self.old[self.left])
        self.assertEqual(self.right.read_bytes(), self.old[self.right])
        self.assertIn(backup.name, captured.getvalue())
        self.assertNotIn(str(self.root), captured.getvalue())

    def test_fallback_copy_and_rollback_failure(self):
        replace = os.replace

        def fail(source, destination):
            if source.name == "second":
                raise OSError("second")
            if source.suffix == ".previous":
                raise PermissionError
            replace(source, destination)

        captured = io.StringIO()
        with (
            patch("os.link", side_effect=OSError),
            patch("os.replace", fail),
            redirect_stderr(captured),
            self.assertRaisesRegex(OSError, "second"),
        ):
            self.update()
        (backup,) = self.root.glob("*.previous")
        self.assertEqual(backup.read_bytes(), self.old[self.left])
        self.assertNotIn(str(self.root), captured.getvalue())

    def test_replacement_in_stage_is_refused(self):
        out = self.root / "pack"
        with self.assertRaises(InvalidOutputError), files.staged_directory(out) as stage:
            stage.rename(stage.with_name("other"))
            stage.mkdir()
        self.assertEqual(self.snapshot(), self.old)

    def test_renaming_over_an_unrelated_writer_is_refused(self):
        def write(stream):
            stream.write(b"partial")
            self.left.write_bytes(b"someone else's changes")

        with self.assertRaises(InvalidOutputError):
            files.atomic_write_file(self.left, write)
        self.assertEqual(self.snapshot(), {**self.old, self.left: b"someone else's changes"})

    def test_paired_destination_replaced_by_concurrent_writer(self):
        replace = os.replace

        def intervene(source, target):
            replace(source, target)
            if source.name == "first":
                self.right.write_bytes(b"independent second output")

        with patch("os.replace", intervene), self.assertRaises(InvalidOutputError):
            self.update()
        self.assertEqual(self.snapshot(), {**self.old, self.right: b"independent second output"})

    def test_rollback_preserves_arriving_replay_and_keeps_recovery_copy(self):
        replace = os.replace

        def intervene(source, target):
            if source.name == "second":
                self.left.write_bytes(files.REPLAY_MAGIC)
                raise OSError
            replace(source, target)

        captured = io.StringIO()
        with patch("os.replace", intervene), redirect_stderr(captured), self.assertRaises(OSError):
            self.update()
        (backup,) = self.root.glob("*.previous")
        self.assertEqual(
            self.snapshot(),
            {self.left: files.REPLAY_MAGIC, self.right: self.old[self.right], backup: self.old[self.left]},
        )
        self.assertNotIn(str(self.root), captured.getvalue())

    def test_temporary_file_substitution_is_preserved_during_cleanup(self):
        observed = {}
        original = Path.lstat

        def write(stream):
            stream.write(b"pending")
            observed["handle"] = stream

        def intervene(path):
            stream = observed.get("handle")
            if (
                stream is not None
                and stream.closed
                and Path(stream.name) == path
                and "replacement" not in observed
            ):
                observed["replacement"] = path
                path.rename(self.root / "moved")
                path.write_bytes(files.REPLAY_MAGIC)
            return original(path)

        with (
            patch.object(Path, "lstat", intervene),
            redirect_stderr(io.StringIO()),
            self.assertRaises(InvalidOutputError),
        ):
            files.atomic_write_file(self.left, write)
        self.assertEqual(self.left.read_bytes(), self.old[self.left])
        self.assertEqual(observed["replacement"].read_bytes(), files.REPLAY_MAGIC)

    def test_staging_directory_substitution_is_not_recursively_deleted(self):
        with redirect_stderr(io.StringIO()), files.staging_directory(self.root) as stage:
            stage.rename(self.root / "moved")
            stage.mkdir()
            foreign = stage / "other"
            foreign.write_bytes(files.REPLAY_MAGIC)
        self.assertEqual(foreign.read_bytes(), files.REPLAY_MAGIC)
        with self.assertRaises(InvalidOutputError), files.staging_directory(self.root, prefix="../other"):
            self.fail("invalid prefix accepted")

    def test_missing_second_stage_is_not_proof_of_a_successful_second_rename(self):
        replace = os.replace

        def fail(source, target):
            if target == self.right:
                source.unlink()
                raise OSError("second")
            replace(source, target)

        with patch("os.replace", fail), self.assertRaisesRegex(OSError, "second"):
            self.update()
        self.assertEqual(self.snapshot(), self.old)

    def test_replaced_recovery_file_is_not_restored_or_deleted(self):
        replace = os.replace

        def fail(source, target):
            if target == self.right:
                (backup,) = self.root.glob("*.previous")
                backup.rename(self.root / "old")
                backup.write_bytes(files.REPLAY_MAGIC)
                raise OSError("second")
            replace(source, target)

        with (
            patch("os.replace", fail),
            redirect_stderr(io.StringIO()),
            self.assertRaisesRegex(OSError, "second"),
        ):
            self.update()
        (backup,) = self.root.glob("*.previous")
        self.assertEqual(self.left.read_bytes(), self.new[self.left])
        self.assertEqual(self.right.read_bytes(), self.old[self.right])
        self.assertEqual(backup.read_bytes(), files.REPLAY_MAGIC)
        self.assertEqual((self.root / "old").read_bytes(), self.old[self.left])

    def test_empty_directory_reinstated_on_publish_failure(self):
        directory = self.root / "pack"
        directory.mkdir()
        with (
            patch("os.replace", side_effect=OSError),
            self.assertRaises(OSError),
            files.staged_directory(directory, allow_empty=True) as stage,
        ):
            (stage / "partial").write_bytes(b"value")
        self.assertEqual(list(directory.iterdir()), [])
        self.assertEqual(set(self.root.iterdir()), {*self.old, directory})


class StreamingJsonTests(unittest.TestCase):
    def test_row_count_is_a_representable_integer(self):
        for length in (-1, True, 1.0, 1 << 64):
            with self.subTest(length=length), self.assertRaises(InvalidInput):
                JsonRows(length, list)
        with self.assertRaises(InvalidInput):
            JsonRows(0, None)

    def test_large_and_nested_batches_match_standard_encoder(self):
        values = [{"seq": n, "label": "\ud55c\uae00", "data": [-0.0, 0, "\t"]} for n in range(2021)]
        lazy = JsonRows(len(values), lambda: (values[i : i + 11] for i in range(0, len(values), 11)))
        for indent, encoding in ((None, True), ("  ", False)):
            options = {"indent": indent, "ensure_ascii": encoding, "sort_keys": True}
            parts = list(json_pieces([{"rows": lazy}, []], chunk_elements=23, **options))
            self.assertGreater(len(parts), 100)
            self.assertEqual("".join(parts), json.dumps([{"rows": values}, []], **options))
        self.assertEqual("".join(json_pieces(JsonRows(0, lambda: [[], []]))), "[]")

    def test_row_overrun_underrun_and_nonfinite_value_never_replace_an_old_file(self):
        with TemporaryDirectory() as folder:
            target = Path(folder) / "result"
            target.write_bytes(b"previous")
            for length, last in ((0, "late"), (10, "lost"), (1, float("inf"))):
                rows = JsonRows(length, lambda last=last: [[], [last]])
                with self.subTest(length=length), self.assertRaises((ValueError, InvalidInput)):
                    files.atomic_write_json(target, rows, allow_nan=True)
                self.assertEqual(target.read_bytes(), b"previous")
                self.assertEqual(list(Path(folder).iterdir()), [target])

    def test_json_comparison_is_strict_and_depth_bounded(self):
        from vrfkit_tools.core.json_io import same_json

        record = {"first": [1, -0.0, False, None], "second": {"kind": "test"}}
        self.assertTrue(same_json(record, dict(reversed(list(record.items())))))
        cycle = []
        cycle.append(cycle)
        for left, right in (
            (True, 1),
            (0, 0.0),
            (0.0, -0.0),
            ({"x": 1}, {"x": 1.0}),
            ([1, 0], [0, 1]),
            ({1: True}, {1: True}),
            ((1,), (1,)),
            (float("inf"), float("inf")),
            (cycle, cycle),
        ):
            self.assertFalse(same_json(left, right))
