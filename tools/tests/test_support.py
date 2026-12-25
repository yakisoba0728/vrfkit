"""Check that the encoding and row-group variants used in reader tests differ."""

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase, rewrite_parquet, write_rows


class ParquetFixtureTests(TempDirTestCase):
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
