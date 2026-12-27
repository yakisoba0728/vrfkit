"""Check the Parquet and filesystem fixtures used by reader tests."""

from pathlib import Path
from unittest import mock

import pyarrow as pa
import pyarrow.parquet as pq

from support import (TempDirTestCase, dangling_file, edit_rows, insert_row_copy, read_parquet,
                     rewrite_parquet, try_symlink, write_rows)


class LinkFixtureTests(TempDirTestCase):
    def test_a_missing_entry_is_a_fallback_only_on_windows(self):
        root = self.tmp()
        with mock.patch.object(Path, "symlink_to"), mock.patch("support.os") as platform:
            platform.name = "nt"
            self.assertFalse(try_symlink(root / "link", root / "target"))
            platform.name = "posix"
            with self.assertRaises(FileNotFoundError):
                try_symlink(root / "link", root / "target")

    def test_wrong_entry_types_and_unexpected_io_errors_still_fail(self):
        root = self.tmp()
        link = root / "link"
        link.touch()
        with mock.patch.object(Path, "symlink_to"), self.assertRaises(AssertionError):
            try_symlink(link, root / "target")
        with mock.patch.object(Path, "symlink_to", side_effect=OSError("unexpected")):
            with self.assertRaisesRegex(OSError, "unexpected"):
                try_symlink(link, root / "target")

    def test_fallback_preserves_the_entry_but_hides_the_target(self):
        root = self.tmp()
        link = root / "link"
        with mock.patch.object(Path, "symlink_to", side_effect=PermissionError):
            with dangling_file(link, root / "absent"):
                self.assertIn(link, list(root.iterdir()))
                self.assertEqual(link.lstat().st_size, 0)
                with self.assertRaises(FileNotFoundError):
                    link.stat()
                self.assertTrue(root.is_dir())


class ParquetFixtureTests(TempDirTestCase):
    def test_ordered_copy_and_edits_keep_metadata_and_typed_nulls(self):
        path = self.tmp() / "rows.parquet"
        schema = pa.schema([pa.field("n", pa.int16(), metadata={b"k": b"v"})])
        write_rows(path, [{"n": 1}, {"n": 2}], schema)
        insert_row_copy(path, 1, at=0, n=None)
        insert_row_copy(path, 2)
        with edit_rows(path) as rows:
            rows[2]["n"] = -3
        table = read_parquet(path)
        self.assertTrue(table.schema.equals(schema, check_metadata=True))
        self.assertEqual(table["n"].to_pylist(), [None, 1, -3, 2])

    def test_invalid_fixture_mutations_leave_the_file_intact(self):
        path = self.tmp() / "rows.parquet"
        write_rows(path, [{"n": 1}])
        before = path.read_bytes()
        with self.assertRaises(KeyError):
            insert_row_copy(path, 0, extra=True)
        for index, at in ((1, 0), (0, 2), (-1, 0), (0, -1)):
            with self.subTest(index=index, at=at), self.assertRaises(IndexError):
                insert_row_copy(path, index, at=at)
        with self.assertRaisesRegex(ValueError, "interrupted"), edit_rows(path) as rows:
            rows.clear()
            raise ValueError("interrupted")
        self.assertEqual(path.read_bytes(), before)

    def test_plain_and_dictionary_variants_preserve_fields_and_rows(self):
        path = self.tmp() / "fields.parquet"
        schema = pa.schema([pa.field("group", pa.string(), nullable=False, metadata={b"k": b"v"}),
                            pa.field("name", pa.string()), pa.field("text", pa.string())])
        rows = [dict(group="g", name=name, text="x") for name in ("a", None, "b")]
        for rewrite in (False, True):
            with self.subTest(rewrite=rewrite):
                columns = ("group", "name")
                if rewrite:
                    write_rows(path, rows, schema)
                    rewrite_parquet(path, *columns, row_group_size=2)
                else:
                    write_rows(path, rows, schema, dictionary=columns, row_group_size=2)
                with pq.ParquetFile(path) as reader:
                    self.assertEqual(reader.num_row_groups, 2)
                    table = reader.read()
                self.assertEqual(table.to_pylist(), rows)
                self.assertEqual([pa.types.is_dictionary(t) for t in table.schema.types], [True, True, False])
                self.assertFalse(table.schema.field("group").nullable)
                self.assertEqual(table.schema.field("group").metadata, {b"k": b"v"})
