"""The export-leftover filter names exactly what `vrfkit export` creates."""
from __future__ import annotations

import re
import unittest
from pathlib import Path

from support import REPO, TempDirTestCase, denied_stat, read_parquet, run_cli
import atomic_io
import check_checksum_types as cct
import check_entry_survival as guard
import export_scan
from test_check_entry_survival import write_export

PUBLISH_RS = REPO / "crates" / "vrfkit" / "src" / "driver" / "publish.rs"


def rust_str_constant(source: str, name: str) -> str:
    """The value of `const NAME: &str = "...";`, which must appear exactly once."""
    values = re.findall(rf'^const {name}: &str = "([^"\\]*)";$', source, re.M)
    if len(values) != 1:
        raise AssertionError(
            f"expected one `const {name}: &str = \"...\";` in {PUBLISH_RS}, found {len(values)}")
    return values[0]


class RustContractTests(unittest.TestCase):
    """publish.rs's names, read back from the Rust source: renamed there
    alone, every tool here would read leftovers as exports again, and no Rust
    test knows this filter exists."""

    def test_the_rust_generator_and_this_filter_name_the_same_directories(self):
        source = PUBLISH_RS.read_text(encoding="utf-8")
        infix = rust_str_constant(source, "GENERATED_INFIX")
        kinds = (rust_str_constant(source, "STAGING"), rust_str_constant(source, "PREVIOUS"))
        self.assertEqual(infix, export_scan.GENERATED_INFIX)
        self.assertEqual(kinds, export_scan.GENERATED_KINDS)
        # `generated_name`: "." + destination + this format string.
        self.assertIn('OsString::from(".")', source)
        self.assertIn('"{GENERATED_INFIX}{kind}-{}-{nonce}"', source)
        for kind in kinds:
            self.assertTrue(export_scan.is_generated_sibling(f".pub2{infix}{kind}-55396-0"), kind)


class GeneratedSiblingTests(TempDirTestCase):
    def test_denied_child_or_marker_never_reduces_the_scan_to_its_readable_peer(self):
        root = self.tmp()
        for name in ("good", "blocked"):
            write_export(root / name, "13.01", {})
        blocked = root / "blocked"
        for path in (blocked, blocked / "manifest.json"):
            with self.subTest(path=path), denied_stat(path):
                with self.subTest("discovery"), self.assertRaises(PermissionError):
                    export_scan.discover_exports([root], include_manifest=True)
                with self.subTest("survival"), self.assertRaises(PermissionError):
                    guard.discover([root], [], guard.LoadStats())
                code, _, error = run_cli(cct.main, "--corpus", root)
                self.assertEqual(code, 2)
                self.assertIn("Permission denied", error)

    def test_every_name_rust_can_write_is_recognised(self):
        for name in (
            ".pub2.vrfkit-staging-55396-0",
            "...vrfkit-staging-100-23117",
            "...vrfkit-previous-101-41120",
            ".export.vrfkit-previous-4294967295-18446744073709551615",
            ".my export.v2.vrfkit-staging-1-0",                 # dots and spaces
            "..hidden.vrfkit-staging-1-0",                      # --out .hidden
            ".line\nbreak.vrfkit-previous-1-0",                 # any byte a name may hold
            ".a.vrfkit-staging-1.vrfkit-staging-5-0",           # a generated-looking destination
        ):
            self.assertTrue(export_scan.is_generated_sibling(name), repr(name))

    def test_near_misses_stay_candidate_exports(self):
        for name in (
            "pub2", ".pub2", "pub2.vrfkit-staging-1-0", ".vrfkit-staging-1-0",
            ".pub2.vrfkit-staging-1", ".pub2.vrfkit-staging-1-", ".pub2.vrfkit-staging--1-0",
            ".pub2.vrfkit-staging-x-0", ".pub2.vrfkit-staging-1-0-2",
            ".pub2.vrfkit-staging-1-0.bak", ".pub2.vrfkit-draft-1-0",
            ".pub2.VRFKIT-staging-1-0",                         # Rust writes lowercase only
            ".pub2.vrfkit-staging-١-0",                    # a non-ASCII digit
        ):
            self.assertFalse(export_scan.is_generated_sibling(name), repr(name))

    def test_child_exports_splits_candidates_from_every_leftover(self):
        root = self.tmp()
        for name in ("b", "a"):
            (root / name).mkdir()
            (root / name / "fields.parquet").write_bytes(b"table")
        (root / "no-table").mkdir()
        (root / "fields.parquet").write_bytes(b"a file, not a child export")
        (root / ".b.vrfkit-staging-9-0").mkdir()            # killed before its first table
        backup = root / ".b.vrfkit-previous-9-1"
        backup.mkdir()
        (backup / "fields.parquet").write_bytes(b"table")
        candidates, skipped = export_scan.child_exports(root)
        self.assertEqual([path.name for path in candidates], ["a", "b"])
        self.assertEqual([path.name for path in skipped],
                         [".b.vrfkit-previous-9-1", ".b.vrfkit-staging-9-0"])

    def test_the_root_and_the_leaf_never_count_as_leftovers(self):
        root = Path("exports") / ".x.vrfkit-previous-1-0"
        self.assertIsNone(export_scan.generated_ancestor(root / "fields.parquet", root))
        self.assertIsNone(export_scan.generated_ancestor(root / ".y.vrfkit-staging-2-3", root))
        nested = root / "build" / ".y.vrfkit-staging-2-3" / "fields.parquet"
        self.assertEqual(export_scan.generated_ancestor(nested, root),
                         root / "build" / ".y.vrfkit-staging-2-3")

    def test_a_killed_batchs_working_directory_is_a_leftover(self):
        root = Path("exports")
        for name, leftover in ((".working-ab_3xyz9", True), (".working-notes", False),
                               (".working-ab_3xyz99", False)):
            with self.subTest(name=name):
                found = export_scan.generated_ancestor(
                    root / name / "result" / "export" / "fields.parquet", root)
                self.assertEqual(found, root / name if leftover else None)

    def test_the_working_name_is_the_one_the_batch_creates(self):
        with atomic_io.staging_directory(self.tmp(), prefix=export_scan.WORKING_PREFIX) as stage:
            self.assertEqual(export_scan.generated_ancestor(stage / "x", stage.parent), stage)

    def test_the_note_counts_and_names_what_was_skipped(self):
        self.assertEqual(export_scan.leftover_note([]), "")
        note = export_scan.leftover_note([Path("p") / ".a.vrfkit-staging-1-0"] * 2)
        self.assertIn("skipped 1 vrfkit export staging/backup directory,", note)
        self.assertIn(".a.vrfkit-staging-1-0", note)


class FieldScanTests(TempDirTestCase):
    def test_unexpected_failure_cancels_pending_parallel_scans(self):
        from concurrent.futures import ThreadPoolExecutor
        from threading import Event
        from unittest.mock import patch

        release, calls = Event(), []
        shutdown = ThreadPoolExecutor.shutdown

        def scan(directory, before):
            calls.append(directory)
            if directory.name == "0":
                raise RuntimeError("scan failed")
            release.wait(5)

        def cancel(pool, **kwargs):
            shutdown(pool, wait=False, cancel_futures=kwargs["cancel_futures"])
            release.set()
            shutdown(pool, **kwargs)

        root = self.tmp()
        exports = [root / str(i) for i in range(15)]
        with patch.object(ThreadPoolExecutor, "shutdown", cancel), self.assertRaisesRegex(RuntimeError, "scan failed"):
            export_scan.scan_field_exports(scan, 2, exports)
        self.assertLessEqual(len(calls), 3)


class CheckpointDeclarationTests(TempDirTestCase):
    def tables(self, path_index):
        import pyarrow as pa
        import pyarrow.parquet as pq
        groups = {"checkpoint_index": [0, 0], "ordinal": [1, 2], "path_name_index": [5, 6],
                  "group_path": ["/A", "/B"], "extra": [9, 9]}
        fields = {"checkpoint_index": [0], "group_ordinal": [2], "path_name_index": [6],
                  "handle": [3], "compatible_checksum": [77], "rendered_name": ["x"], "extra": [1]}
        gp, fp = self.tmp() / "g.parquet", self.tmp() / "f.parquet"
        pq.write_table(pa.table(groups), gp)
        pq.write_table(pa.table(fields), fp)
        return gp, fp

    def test_ordinal_is_renamed_and_only_declared_columns_are_read(self):
        gp, fp = self.tables(False)
        groups, fields = export_scan.read_checkpoint_declarations(gp, fp)
        self.assertEqual(groups.column_names, ["checkpoint_index", "group_ordinal", "group_path"])
        self.assertEqual(fields.column_names, [*export_scan.CHECKPOINT_KEYS, "handle",
                                               "compatible_checksum", "rendered_name"])
        self.assertEqual(groups["group_ordinal"].to_pylist(), [1, 2])

    def test_path_index_adds_each_sides_column(self):
        gp, fp = self.tables(True)
        groups, fields = export_scan.read_checkpoint_declarations(gp, fp, path_index=True)
        self.assertEqual(groups.column_names, ["checkpoint_index", "group_ordinal",
                                               "group_path_index", "group_path"])
        self.assertEqual(groups["group_path_index"].to_pylist(), [5, 6])
        self.assertIn("path_name_index", fields.column_names)

    def test_manifest_groups_is_empty_when_absent(self):
        self.assertEqual(export_scan.manifest_groups({}), [])
        self.assertEqual(export_scan.manifest_groups({"net_field_export_groups": None}), [])
        self.assertEqual(export_scan.manifest_groups({"net_field_export_groups": [1]}), [1])


class CheckpointCallerJoinTests(TempDirTestCase):
    def checkpoint_export(self, groups, fields):
        d = self.tmp() / "e"
        write_export(d, "13.01", {}, checkpoint=(groups, fields))
        return d

    def test_invalid_checkpoint_keys_cannot_join_by_equality(self):
        import pyarrow as pa
        import pyarrow.parquet as pq

        for key in ("checkpoint_index", "group_ordinal"):
            for value in (False, 0.0, -1, 1 << 32):
                d = self.checkpoint_export([(0, 0, 5, "/A")], [(0, 0, 5, 1, 10, "X")])
                for kind in ("groups", "fields"):
                    path = d / f"checkpoint_export_{kind}.parquet"
                    name = "ordinal" if key == "group_ordinal" and kind == "groups" else key
                    rows = read_parquet(path)
                    pq.write_table(rows.set_column(rows.schema.get_field_index(name), name, pa.array([value])), path)
                with self.subTest(key=key, value=value):
                    with self.assertRaisesRegex(ValueError, key):
                        guard.load_export(d, guard.LoadStats())
                    with self.assertRaisesRegex(cct.TableError, key):
                        cct.load_declarations([d])

    def test_two_denied_checkpoint_tables_are_not_an_absent_pair(self):
        d = self.checkpoint_export([], [])
        with denied_stat(d / "checkpoint_export_groups.parquet"), denied_stat(
                d / "checkpoint_export_fields.parquet"):
            with self.subTest("survival"), self.assertRaises(PermissionError):
                guard.load_export(d, guard.LoadStats())
            with self.subTest("declarations"), self.assertRaises(PermissionError):
                cct.load_declarations([d])
            code, _, error = run_cli(cct.main, "--export", d)
            self.assertEqual(code, 2)
            self.assertIn("Permission denied", error)

    def test_path_index_is_a_survival_witness_but_not_a_checksum_join_key(self):
        high = (1 << 32) - 1
        d = self.checkpoint_export(
            [(0, high, high, "/A"), (high, 0, 0, "/B"), (high, high, high, "/C"),
             (0, 0, None, "/D")],
            [(0, high, high, 1, 10, "X"), (high, 0, 0, 2, 20, "Y"),
             (high, high, high, 3, high, "Z"), (0, 0, None, 4, 40, "BothNull"),
             (high, 0, 9, 5, 50, "Mismatch"), (high, 0, None, 6, 60, "HalfNull"),
             (0, high, high, 1, 10, "X"), (1, 0, 0, 7, 70, "Orphan")])
        stats = guard.LoadStats()
        replay = guard.load_export(d, stats)
        self.assertEqual(replay.fields, {
            ("/A", "X", 10, 1), ("/B", "Y", 20, 2), ("/C", "Z", high, 3),
            ("/D", "BothNull", 40, 4)})
        self.assertEqual((stats.orphan_checkpoint_fields, stats.path_index_mismatches,
                          stats.repeated_checkpoint_groups), (1, 2, 0))
        count, orphans, unique = cct.checkpoint_declarations(
            d / "checkpoint_export_groups.parquet", d / "checkpoint_export_fields.parquet")
        self.assertEqual((count, orphans), (8, 1))
        self.assertCountEqual(unique, [
            ("/A", "X", 1, 10), ("/B", "Y", 2, 20), ("/C", "Z", 3, high),
            ("/D", "BothNull", 4, 40), ("/B", "Mismatch", 5, 50), ("/B", "HalfNull", 6, 60)])

    def test_survival_counts_every_match_on_a_repeated_key(self):
        d = self.checkpoint_export(
            [(0, 0, 5, "/A"), (0, 0, 6, "/B")], [(0, 0, 5, 1, 10, "X")])
        stats = guard.LoadStats()
        self.assertEqual(guard.load_export(d, stats).fields, {("/A", "X", 10, 1)})
        self.assertEqual((stats.orphan_checkpoint_fields, stats.path_index_mismatches,
                          stats.repeated_checkpoint_groups), (0, 1, 1))

    def test_null_keys_never_match_and_distinct_null_pairs_do_not_collide(self):
        for groups in ([(0, 0, 1, "/A")], [(None, 0, 1, "/A"), (None, 1, 1, "/B")]):
            d = self.checkpoint_export(groups, [(None, 0, 1, 1, 10, "X")])
            stats = guard.LoadStats()
            self.assertEqual(guard.load_export(d, stats).fields, set())
            self.assertEqual((stats.orphan_checkpoint_fields, stats.repeated_checkpoint_groups), (1, 0))
