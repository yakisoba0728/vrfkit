import json
import os
import sys
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import pyarrow as pa
import pyarrow.parquet as pq

from tests.support.evidence import export, field, write
from vrfkit_tools.core.columnar import batch_records, column_values
from vrfkit_tools.parquet import Export, discover_exports, match_labels, read_declarations, rows
from vrfkit_tools.parquet import _io, reader
from vrfkit_tools.parquet._io import loads, staging
from vrfkit_tools.parquet.reader import FieldScan, batch_records as field_records, write_table
from vrfkit_tools.parquet.registry import scoped_guids
from vrfkit_tools.parquet.replication_schema import checkpoint_groups, selected_declarations
from vrfkit_tools.wire import FIELDS, InputError


class ReaderTests(unittest.TestCase):
    def setUp(self):
        folder = TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.work = Path(folder.name).resolve()
        self.root = self.work / "export"
        self.root.mkdir()

    def test_batch_and_dictionary_boundaries(self):
        path = self.root / "fields.parquet"
        table = pa.table({"field_name": pa.array(["A", None, "B", "A", "C", "A"]).dictionary_encode(),
                          "time_ms": [1, 2, 3, 4, 5, 6]})
        pq.write_table(table, path, row_group_size=2)
        hits = list(rows(path, select=match_labels("field_name", ["A"]), batch_size=3))
        self.assertEqual([(i, row["time_ms"]) for i, row in hits], [(0, 1), (3, 4), (5, 6)])
        self.assertEqual(list(rows(path, ["time_ms"], window=("time_ms", 4, 5))), [(3, {"time_ms": 4})])
        self.assertEqual(len(list(rows(path, []))), 6)
        with self.assertRaises(InputError):
            list(rows(path, select=lambda b: pa.array([True])))
        with self.assertRaises(InputError):
            list(rows(path, ["time_ms", "time_ms"]))

    def test_single_affix_masks_preserve_dictionary_nulls_and_empty_labels(self):
        for kind in (pa.string(), pa.large_string()):
            values = pa.array(["a", "abc", "bc", None, ""], type=kind)
            for column in (values, values.dictionary_encode()):
                batch = pa.record_batch([column], names=["field_name"])
                for mode, label, expected in (
                    ("prefixes", "a", [True, True, False, None, False]),
                    ("suffixes", "bc", [False, True, True, None, False]),
                    ("prefixes", "", [True, True, True, None, True]),
                ):
                    with self.subTest(kind=column.type, mode=mode, label=label):
                        mask = match_labels("field_name", **{mode: (label,)})
                        self.assertEqual(mask(batch).to_pylist(), expected)

    def test_full_and_reordered_fields_keep_types_offsets_and_order(self):
        values = [field(label, i, value=v) for i, (label, v) in enumerate(
            (("skip", 0), ("A", 2**63 - 1), ("B", None), ("C", -0.0), ("D", False)))]
        source = Export.open(export(self.root, fields=values))
        batch = pq.read_table(source.table("fields"), columns=list(FIELDS)).to_batches()[0].slice(1)
        for order in (FIELDS, FIELDS[::-1], FIELDS[::2]):
            sample = batch.select(order)
            actual = list(field_records(sample))
            self.assertEqual([tuple(row.items()) for row in actual],
                             [tuple(row.items()) for row in batch_records(sample)])
            self.assertEqual(tuple(actual[0]), order)
            if "value_i64" in order:
                self.assertIs(type(actual[0]["value_i64"]), int)
                self.assertEqual(actual[0]["value_i64"], 2**63 - 1)
                self.assertIsNone(actual[1]["value_i64"])
            if "value_f64" in order:
                self.assertEqual(actual[2]["value_f64"].hex(), (-0.0).hex())

    def test_integer_buffers_respect_offsets_nulls_and_signed_limits(self):
        for kind in (pa.int8(), pa.int16(), pa.int32(), pa.int64(), pa.uint8(), pa.uint16(), pa.uint32(), pa.uint64()):
            bits = kind.bit_width
            low, high = (0, (1 << bits) - 1) if pa.types.is_unsigned_integer(kind) else (
                -(1 << (bits - 1)), (1 << (bits - 1)) - 1)
            values = pa.array([1, low, high, None, low, 0], type=kind)
            for start, length in ((1, 2), (1, 4), (4, 1), (2, 0)):
                view = values.slice(start, length)
                with self.subTest(kind=kind, start=start, length=length):
                    self.assertEqual(column_values(view), view.to_pylist())

    def test_schema_checks_run_on_empty_tables(self):
        path = self.root / "fields.parquet"
        pq.write_table(pa.table({"field_name": pa.array([], pa.uint32())}), path)
        with self.assertRaises(InputError):
            list(rows(path, text=["field_name"]))
        with self.assertRaises(InputError):
            list(rows(path, ["group_path"]))

    def test_filtered_empty_projection_keeps_ordinals_and_checks_window_mask(self):
        write(self.root, "fields", [field("A", i) for i in range(5)])
        path = self.root / "fields.parquet"
        hits = rows(path, [], select=lambda b: pa.array([True] + [None] * (len(b) - 1)), batch_size=2)
        self.assertEqual(list(hits), [(0, {}), (2, {}), (4, {})])
        for mask in ([True] * 5, pa.array([1] * 5), pa.array([True])):
            with self.subTest(kind=type(mask)), self.assertRaises(InputError):
                list(rows(path, window=("time_ms", 1, 3), select=lambda _, mask=mask: mask))

    def test_shared_fields_keep_batch_local_dictionaries_and_independent_copies(self):
        source = Export.open(export(self.root))
        values = [field(name, i, value=i) for i, name in enumerate(("A", None, "B", "A", "C", "B"))]
        path = source.table("fields")
        original = pa.Table.from_pylist(values, schema=pq.read_schema(path))
        index = original.schema.get_field_index("field_name")
        chunks = [original.column(index).slice(i, 2).combine_chunks().dictionary_encode() for i in (0, 2, 4)]
        table = original.set_column(index, "field_name", pa.chunked_array(chunks))
        pq.write_table(table, path, row_group_size=2)
        expected = list(source.fields(["A", "B"]))
        for budget in (0, FieldScan.BUFFER_BYTES):
            with self.subTest(budget=budget), patch.object(FieldScan, "BUFFER_BYTES", budget):
                scan = FieldScan(source)
                later = scan.defer(["A", "B"])
                empty = scan.defer(["absent"])
                primary = list(scan.fields(["A"]))
                self.assertEqual([i for i, _ in primary], [0, 3])
                primary[0][1]["value_i64"] = 11
                self.assertEqual(list(later), expected)
                self.assertEqual(list(empty), [])

    def test_late_filters_only_see_selected_columns_and_keep_original_offsets(self):
        source = Export.open(export(self.root, fields=[field(k, i) for i, k in
                                                       enumerate(("A", "B", None, "A", "A", "B"))]))

        def refine(batch):
            self.assertEqual(batch.schema.names, ["time_ms"])
            self.assertEqual(batch["time_ms"].to_pylist(), [0, 3, 4])
            return pa.array([False, True, None])

        for budget in (0, FieldScan.BUFFER_BYTES):
            with self.subTest(budget=budget), patch.object(FieldScan, "BUFFER_BYTES", budget):
                scan = FieldScan(source)
                for names in ([], ["unknown"], ["time_ms", "time_ms"]):
                    with self.assertRaises(InputError):
                        scan.defer(["A"], columns=names)
                later = scan.defer(["A"], columns=["time_ms"])
                invalid = scan.defer(["A"])
                self.assertEqual([i for i, _ in scan.fields(["B"])], [1, 5])
                self.assertEqual(list(later.where(refine)), [(3, {"time_ms": 3})])
                with self.assertRaisesRegex(InputError, "consumed"):
                    list(later)
                with self.assertRaisesRegex(InputError, "selection"):
                    list(invalid.where(lambda b: pa.array([False])))

    def test_chunked_masks_keep_nulls_and_offsets_on_reread(self):
        source = Export.open(export(self.root, fields=[field("A", i) for i in range(6)]))

        def select(batch):
            return pa.chunked_array([[True, None], [True, False, True, True]])

        def refine(batch):
            self.assertEqual(batch["time_ms"].to_pylist(), [0, 2, 4, 5])
            return pa.chunked_array([[False], [True, None], [True]])

        for budget in (0, FieldScan.BUFFER_BYTES):
            with self.subTest(budget=budget), patch.object(FieldScan, "BUFFER_BYTES", budget):
                scan = FieldScan(source)
                later = scan.defer(mask=select, columns=["time_ms"])
                self.assertEqual([i for i, _ in scan.fields(mask=select)], [0, 2, 4, 5])
                self.assertEqual(list(later.where(refine)), [(2, {"time_ms": 2}), (5, {"time_ms": 5})])

    def test_shared_fields_cannot_publish_partial_results(self):
        source = Export.open(export(self.root, fields=[field("A"), field("B")]))
        scan = FieldScan(source)
        later = scan.defer(["B"])
        primary = scan.fields(["A"])
        next(primary)
        self.assertTrue(later.buffered)
        primary.close()
        self.assertFalse(later.buffered)
        with self.assertRaisesRegex(InputError, "incomplete"):
            list(later)
        with self.assertRaises(InputError):
            scan.defer(["A"])
        with self.assertRaises(InputError):
            list(scan.fields(["B"]))

    def test_failed_selection_releases_all_incomplete_projections(self):
        source = Export.open(export(self.root, fields=[field("A"), field("B")]))
        scan = FieldScan(source)
        first = scan.defer(["A"])
        second = scan.defer(["B"])

        def invalid(batch):
            self.assertTrue(first.buffered and second.buffered)
            return pa.array([True])

        scan.defer(mask=invalid)
        with self.assertRaisesRegex(InputError, "selection"):
            list(scan.fields(["B"]))
        for handle in (first, second):
            self.assertFalse(handle.buffered)
            with self.assertRaisesRegex(InputError, "incomplete"):
                list(handle)

    def test_deferred_close_or_failure_discards_only_the_consumed_buffer(self):
        source = Export.open(export(self.root, fields=[field("A", i) for i in range(5)]))
        scan = FieldScan(source)
        early, failed, complete = [scan.defer(["A"], columns=["time_ms"]) for _ in range(3)]
        with patch.object(reader, "FIELD_BATCH_ROWS", 2):
            self.assertEqual(list(scan.fields(["absent"])), [])
        self.assertEqual(len(early.buffered), 3)
        iterator = iter(early)
        self.assertEqual(next(iterator), (0, {"time_ms": 0}))
        with self.assertRaisesRegex(InputError, "consumed"):
            list(early)
        self.assertEqual(len(early.buffered), 2)
        iterator.close()
        self.assertFalse(early.buffered)
        with self.assertRaisesRegex(InputError, "selection"):
            list(failed.where(lambda batch: pa.array([True])))
        self.assertFalse(failed.buffered)
        self.assertEqual(list(complete), [(i, {"time_ms": i}) for i in range(5)])
        for handle in (early, failed, complete):
            with self.assertRaisesRegex(InputError, "consumed"):
                list(handle)

    def test_deferred_projection_precedes_conversion_and_preserves_nullable_wide_values(self):
        source = Export.open(export(self.root, fields=[
            field("A", 0, value=2**63 - 1), field("B", 1, value=-1), field(None, 2),
            field("A", 3), field("A", 4, value=2**53 + 1), field("B", 5, value=-1),
        ]))
        columns = ("value_i64", "time_ms")

        def select(batch):
            self.assertEqual(tuple(batch.schema.names), FIELDS)
            return pa.compute.equal(batch["field_name"], "A")

        def refine(batch):
            self.assertEqual(tuple(batch.schema.names), columns)
            self.assertNotIn(-1, batch["value_i64"].to_pylist())
            return pa.array([True] * len(batch))

        expected = [(0, {"value_i64": 2**63 - 1, "time_ms": 0}), (3, {"value_i64": None, "time_ms": 3}),
                    (4, {"value_i64": 2**53 + 1, "time_ms": 4})]
        for budget in (0, FieldScan.BUFFER_BYTES):
            with self.subTest(budget=budget), patch.object(FieldScan, "BUFFER_BYTES", budget), \
                    patch.object(reader, "FIELD_BATCH_ROWS", 3):
                scan = FieldScan(source)
                later = scan.defer(mask=select, columns=columns)
                self.assertEqual(list(scan.fields(["absent"])), [])
                with patch.object(reader, "batch_records", wraps=field_records) as converted:
                    self.assertEqual(list(later.where(refine)), expected)
                self.assertEqual([tuple(c.args[0].schema.names) for c in converted.call_args_list], [columns] * 2)

    def test_reread_still_requires_unused_field_columns(self):
        source = Export.open(export(self.root, fields=[field("A")]))
        with patch.object(FieldScan, "BUFFER_BYTES", 0):
            scan = FieldScan(source)
            later = scan.defer(["A"], columns=["time_ms"])
            self.assertEqual(list(scan.fields(["absent"])), [])
        path = source.table("fields")
        pq.write_table(pq.read_table(path).drop(["raw_bits"]), path)
        with self.assertRaisesRegex(InputError, "raw_bits"):
            list(later)

    def test_over_budget_payload_is_not_copied_into_deferred_storage(self):
        large = bytes(65536)
        source = Export.open(export(self.root, fields=[field("A", 0), field("A", 1, bits=(large, len(large) * 8))]))
        for columns, budget in ((["raw_bits"], 4096), (["time_ms"], 17)):
            with self.subTest(columns=columns), patch.object(FieldScan, "BUFFER_BYTES", budget), \
                    patch.object(reader, "_compact", wraps=reader._compact) as compact:
                scan = FieldScan(source)
                later = scan.defer(["A"], columns=columns)
                self.assertEqual(list(scan.fields(["absent"])), [])
                self.assertFalse(later.buffered)
                compact.assert_not_called()
                result = list(later)
                self.assertEqual([i for i, _ in result], [0, 1])
                self.assertEqual(result[1][1][columns[0]], large if columns[0] == "raw_bits" else 1)

    def test_packed_labels_match_each_independent_nullable_predicate(self):
        names = [f"word{i}" for i in range(8)]
        tests = [match_labels("field_name", [key]) for key in names]
        tests[1] = match_labels("field_name", prefixes=["word1"])
        tests.append(match_labels("field_name", suffixes=["7"]))
        for size in (1, 2, 8, 9):
            evaluate = reader.label_masks("field_name", *tests[:size])
            for words in (names, names[::-1], [None, *names[1:]]):
                indices = pa.array([2, 0, None, 1, 7, 2], pa.int16())
                labels = pa.DictionaryArray.from_arrays(indices, pa.array(words, pa.large_string()))
                batch = pa.record_batch([labels.slice(1)], names=["field_name"])
                with self.subTest(tests=size, first=words[0]):
                    self.assertEqual([mask.to_pylist() for mask in evaluate(batch)],
                                     [test(batch).to_pylist() for test in tests[:size]])

    def test_dictionary_selection_preserves_nulls_offsets_and_integer_precision(self):
        words = pa.array(["unused", "b", None, "a", "b"])
        indices = pa.array([3, 1, None, 2, 4] * 40, type=pa.int8())
        column = pa.DictionaryArray.from_arrays(indices, words)
        batch = pa.RecordBatch.from_pydict({
            "label": column,
            "number": pa.array([2**64 - 1, None, 0, 2**53 + 1, 6] * 40, type=pa.uint64()),
            "empty": pa.nulls(200, type=pa.string()),
        })
        selected = batch.slice(3, 185)
        self.assertEqual(list(batch_records(selected)), selected.to_pylist())
        self.assertEqual(list(batch_records(selected.slice(2, 19))), selected.slice(2, 19).to_pylist())

    def test_chunked_table_projects_sliced_integers_and_independent_dictionaries(self):
        codes = pa.array([0, 1, 2**64 - 1, 2**53 + 1, 0], type=pa.uint64())
        table = pa.table({
            "number": pa.chunked_array([codes.slice(1, 2), codes.slice(2, 2)]),
            "label": pa.chunked_array([pa.array(["A", "B", "A"]).dictionary_encode(),
                                      pa.array(["C"]).dictionary_encode()]),
        })
        self.assertEqual(list(batch_records(table)), table.to_pylist())

    def test_registry_selection_preserves_duplicates_and_filters_before_validation(self):
        source = Export.open(export(self.root))
        names = pa.array(["discard", "site_A", "site_B", "site_A", None, "site_C"]).dictionary_encode()
        table = pa.table({"net_guid": pa.array([-1, 1, 1, 1, None, 2]), "path": names})
        pq.write_table(table, source.table("net_guids"), row_group_size=2)
        selected = match_labels("path", prefixes=("site_",))
        self.assertEqual(source.names(select=selected), ({2: "site_C"}, {1}))
        self.assertEqual(source.names(select=selected), source.names(predicate=lambda s: s.startswith("site_")))
        with self.assertRaises(InputError):
            source.names()

    def test_discovery_skips_unpublished_folders(self):
        for folder in ("case", ".case.vrfkit-staging-3-2", ".case.vrfkit-previous-5-4"):
            export(self.root / folder, fields=[field("Test")])
        skipped = []
        self.assertEqual(discover_exports([self.root, self.root / "case"], skipped), [self.root / "case"])
        self.assertEqual(len(skipped), 2)

    def test_registry_preserves_nullable_values_and_validates_every_coordinate(self):
        source = Export.open(export(self.root))
        path = source.table("net_guids")
        names = pa.array(["one", None, "two"]).dictionary_encode()

        def registry(guids, outers):
            table = pa.table({"net_guid": guids, "outer_net_guid": outers, "path": names})
            pq.write_table(table, path, row_group_size=2)
            return source.registry()

        self.assertEqual(registry([1, 2, 3], [None, 1, 2**32 - 1]),
                         {1: ("one", None), 2: (None, 1), 3: ("two", 2**32 - 1)})
        self.assertEqual(source.names(), ({1: "one", 3: "two"}, set()))
        self.assertEqual(source.names(predicate=lambda label: label.endswith("e")), ({1: "one"}, set()))
        for bad in ([1, 2, 1], [1, None, 2], [1, 2, 2**32], [True, False, True], [1., 2., 3.]):
            with self.subTest(keys=bad), self.assertRaises(InputError):
                registry(bad, [None] * 3)
        for bad in (-1, 2**32, True, 2.0):
            with self.subTest(outer=bad), self.assertRaises(InputError):
                registry([1, 2, 3], [None, None, bad])

        saved = source.table("checkpoint_net_guids")
        table = pa.table({"net_guid": [1, 2, 1], "outer_net_guid": pa.nulls(3),
                          "path": names, "checkpoint_index": [0, 0, 1]})
        pq.write_table(table, saved)
        self.assertEqual(source.registry(checkpoint=True),
                         {(0, 1): ("one", None), (0, 2): (None, None), (1, 1): ("two", None)})
        pq.write_table(table.set_column(3, "checkpoint_index", pa.array([0, 0, None])), saved)
        with self.assertRaises(InputError):
            source.registry(checkpoint=True)

    def test_scope_selection_checks_indices_before_filtering_and_keeps_exact_labels(self):
        source = Export.open(export(self.root))
        path = source.table("checkpoint_net_guids")
        data = dict(checkpoint_index=[0, 1, 1], checkpoint_id=["same"] * 3, net_guid=[2, 2, 4],
                    path=["A", "B", "C"], outer_net_guid=[None, None, 2])

        def read(**changes):
            table = pa.table(data | changes)
            pq.write_table(table, path, row_group_size=1)
            return dict(scoped_guids(source, {1: "same"}, wanted={1, 2}))

        expected = {1: {2: ("B", None), 4: ("C", 2)}, 2: {}}
        self.assertEqual(read(), expected)
        self.assertEqual(read(net_guid=[-1, 2, 4]), expected)
        for change in (dict(checkpoint_index=[None, 1, 1]), dict(checkpoint_index=[-1, 1, 1]),
                       dict(checkpoint_id=["same", "same", "new"]), dict(net_guid=[2, 2, 2]),
                       dict(outer_net_guid=[None, -1, 2]), dict(net_guid=[2, 2, None])):
            with self.subTest(change=change), self.assertRaises(InputError):
                read(**change)

    def test_older_checkpoint_layouts_keep_optional_columns_distinct_from_corruption(self):
        source = Export.open(export(self.root))
        key = dict(checkpoint_index=[0], checkpoint_id=["one"], path_name_index=[5])
        groups = key | dict(group_path=["/Test"], declared_slots=[3])
        members = key | dict(handle=[1], rendered_name=["X"], compatible_checksum=[2])
        group_path = source.table("checkpoint_export_groups")
        member_path = source.table("checkpoint_export_fields")
        pq.write_table(pa.table(groups), group_path)
        pq.write_table(pa.table(members), member_path)
        with self.assertRaises(InputError):
            list(selected_declarations(source, {"/Test"}))
        self.assertEqual(list(selected_declarations(source, {"/Test"}, optional_ordinal=True)),
                         [(0, "/Test", 3, [(1, "X", 2)])])
        for change in (dict(slot=[0]), dict(slot=[None]), dict(handle=[3]), dict(compatible_checksum=[True]),
                       dict(checkpoint_id=["wrong"]), dict(rendered_name=[None]), dict(path_name_index=[-1])):
            pq.write_table(pa.table(members | change), member_path)
            with self.subTest(change=change), self.assertRaises(InputError):
                list(selected_declarations(source, {"/Test"}, optional_ordinal=True))
        pq.write_table(pa.table(groups | dict(ordinal=[0])), group_path)
        del members["compatible_checksum"]
        pq.write_table(pa.table(members | dict(group_ordinal=[0])), member_path)
        self.assertEqual(list(checkpoint_groups(source, allow_missing_checksum=True)),
                         [(0, "/Test", 3, [(1, "X", None)])])
        with self.assertRaises(InputError):
            list(checkpoint_groups(source))
        pq.write_table(pa.table(members | dict(group_ordinal=[0], compatible_checksum=[None])), member_path)
        with self.assertRaises(InputError):
            list(checkpoint_groups(source, allow_missing_checksum=True))

    def test_selected_declarations_still_validate_unselected_groups_and_members(self):
        source = Export.open(export(self.root))
        key = dict(checkpoint_index=0, checkpoint_id="one", path_name_index=5)
        group = dict(key, ordinal=0, group_path="/Other", declared_slots=1)
        member = dict(key, group_ordinal=0, handle=0, slot=0, rendered_name="field", compatible_checksum=1)
        write(self.root, "checkpoint_export_groups", [group, group])
        write(self.root, "checkpoint_export_fields", [member])
        with self.assertRaisesRegex(InputError, "ambiguous checkpoint group"):
            list(selected_declarations(source, {"/Test"}))
        write(self.root, "checkpoint_export_groups", [group])
        self.assertEqual(list(selected_declarations(source, {"/Test"})), [])
        write(self.root, "checkpoint_export_fields", [dict(member, rendered_name=None)])
        with self.assertRaisesRegex(InputError, "missing checkpoint member name"):
            list(selected_declarations(source, {"/Test"}))

    def test_selected_declarations_validate_every_label_run_before_filtering(self):
        source = Export.open(export(self.root))
        group = dict(checkpoint_index=0, checkpoint_id="one", path_name_index=5,
                     ordinal=0, group_path="/Test", declared_slots=2)
        write(self.root, "checkpoint_export_groups",
              [group, dict(group, checkpoint_index=1, group_path="/Other")])
        fields = dict(checkpoint_index=[0, 1, 1, 0], path_name_index=[5] * 4, group_ordinal=[0] * 4,
                      handle=[0, 0, 1, 1], rendered_name=["A", "B", "C", "D"], compatible_checksum=[1] * 4)
        for encoded in (True, False):
            for label in ("one", "two", "", None):
                with self.subTest(encoded=encoded, label=label):
                    ids = pa.array(["one", "one", label, "one"])
                    data = fields | {"checkpoint_id": ids.dictionary_encode() if encoded else ids}
                    pq.write_table(pa.table(data), source.table("checkpoint_export_fields"))
                    selected = selected_declarations(source, {"/Test"})
                    if label == "one":
                        self.assertEqual(list(selected), [(0, "/Test", 2, [(0, "A", 1), (1, "D", 1)])])
                    else:
                        with self.assertRaisesRegex(InputError, "checkpoint_id"):
                            list(selected)

    def test_same_checkpoint_label_never_merges_indices(self):
        export(self.root)
        keys = [dict(checkpoint_index=index, checkpoint_id="same") for index in range(2)]
        write(self.root, "checkpoint_export_groups",
              [dict(key, ordinal=0, group_path="/G", declared_slots=1, path_name_index=3) for key in keys])
        fields = [dict(key, group_ordinal=0, path_name_index=3, rendered_name="A", compatible_checksum=i, handle=0, slot=0)
                  for i, key in enumerate(keys)]
        write(self.root, "checkpoint_export_fields", fields)
        source = Export.open(self.root)
        info = source.info
        result = read_declarations(self.root, info, ["/G"])
        self.assertEqual([result[i].members["/G"][0] for i in range(2)], [("A", 0), ("A", 1)])
        self.assertEqual(list(selected_declarations(source, {"/G"})), list(checkpoint_groups(source)))
        write(self.root, "checkpoint_export_fields", fields + fields[:1])
        self.assertEqual(set(read_declarations(self.root, info, ["/G"])), {None, 1})
        with self.assertRaises(InputError):
            list(selected_declarations(source, {"/G"}))
        fields[0]["checkpoint_id"] = "mismatch"
        write(self.root, "checkpoint_export_fields", fields)
        with self.assertRaises(InputError):
            read_declarations(self.root, info, ["/G"])

    def test_checkpoint_slots_are_physical_coordinates_in_both_readers(self):
        source = Export.open(export(self.root))
        key = dict(checkpoint_index=0, checkpoint_id="one", path_name_index=3)
        write(self.root, "checkpoint_export_groups", [dict(key, ordinal=0, group_path="/G", declared_slots=2)])
        member = dict(key, group_ordinal=0, rendered_name="Field", compatible_checksum=7, handle=1)
        path = source.table("checkpoint_export_fields")
        for change in ({}, {"slot": 1}):
            pq.write_table(pa.Table.from_pylist([member | change]), path)
            for read in (selected_declarations, checkpoint_groups):
                with self.subTest(reader=read.__name__, change=change):
                    self.assertEqual(list(read(source, paths={"/G"})), [(0, "/G", 2, [(1, "Field", 7)])])
        for change in ({"slot": 0}, {"slot": None}, {"slot": -1}, {"slot": 1 << 32}, {"slot": True},
                       {"slot": 1.0}, {"slot": 2, "handle": 2}, {"handle": 2}):
            pq.write_table(pa.Table.from_pylist([member | change]), path)
            for read in (selected_declarations, checkpoint_groups):
                with self.subTest(reader=read.__name__, change=change), self.assertRaises(InputError):
                    list(read(source, paths={"/G"}))

    def test_strict_document_and_alias_checks(self):
        for text in ('{"a":1,"a":1}', '{"b":NaN}', '{"c":1e999}', '[]]'):
            with self.assertRaises(InputError):
                loads(text)
        export(self.root)
        with self.assertRaises(InputError), staging(self.root, self.root / "manifest.json"):
            self.fail("manifest must remain intact")
        with self.assertRaises(InputError), staging(self.root, self.root / "out", directory=True):
            self.fail("output within source")
        with self.assertRaises(InputError), staging(self.root, self.work / "out", self.work / "out"):
            self.fail("repeated destination")

    def test_projected_declarations_still_validate_unselected_physical_joins(self):
        export(self.root)
        key = dict(checkpoint_index=0, checkpoint_id="copy")
        groups = [dict(key, ordinal=i, path_name_index=i, group_path=name, declared_slots=2)
                  for i, name in enumerate(("/Target", "/Other"))]
        fields = [dict(key, group_ordinal=i, path_name_index=i, handle=1, slot=1,
                       rendered_name="Test", compatible_checksum=3) for i in range(2)]
        write(self.root, "checkpoint_export_groups", groups)
        write(self.root, "checkpoint_export_fields", fields)
        info = Export.open(self.root).info
        result = read_declarations(self.root, info, ["/Target"])
        self.assertEqual(result[0].members, {"/Target": {1: ("Test", 3)}})
        for edit in (dict(checkpoint_id="other"), dict(group_ordinal=3), dict(path_name_index=0),
                     dict(compatible_checksum=None), dict(rendered_name=None), dict(slot=0), dict(handle=2, slot=2)):
            write(self.root, "checkpoint_export_fields", [fields[0], fields[1] | edit])
            with self.subTest(edit=edit), self.assertRaises(InputError):
                read_declarations(self.root, info, ["/Target"])

    def test_json_depth_ignores_quoted_structures_and_limits_nesting(self):
        text = ('"[' + "\\" + '{') * 600
        self.assertEqual(loads(json.dumps({"brackets": text})), {"brackets": text})
        self.assertEqual(len(loads(b"[" * 512 + b"]" * 512)), 1)
        for value in (b"[" * 513 + b"]" * 513, '{"x":' * 513 + "0" + "}" * 513, b"\xff\xfe{\0}\0"):
            with self.assertRaises(InputError):
                loads(value)

    def test_large_integer_tokens_are_input_errors_for_both_zero_modes(self):
        limit = sys.get_int_max_str_digits()
        if limit:
            for preserve in (False, True):
                with self.assertRaises(InputError):
                    loads("9" * (limit + 1), preserve_negative_zero=preserve)
        self.assertIs(type(loads("-0")), int)
        self.assertIs(type(loads("-0", preserve_negative_zero=True)), float)

    def test_pair_rechecks_manifest_bytes_when_protecting_replay(self):
        manifest = self.root / "manifest.json"
        first, second = self.work / "one", self.work / "two"
        manifest.write_bytes(b'{"source_file":"other"}')
        with patch.object(_io, "loads", wraps=_io.loads) as read:
            with self.assertRaisesRegex(InputError, "protected input"):
                with staging(self.root, first, second) as (a, b):
                    self.assertEqual(read.call_count, 1)
                    a.write_bytes(b"a")
                    b.write_bytes(b"b")
                    manifest.write_text(json.dumps({"source_file": str(second)}))
            self.assertEqual(read.call_count, 2)
        self.assertFalse(first.exists())
        self.assertFalse(second.exists())

    def test_protected_manifest_source_is_independent_of_the_producer_dict(self):
        target = self.work / "protected"
        path = self.root / "manifest.json"
        path.write_text(json.dumps({"source_file": str(target)}), encoding="utf-8")
        reader = _io.ManifestReader()
        with patch.object(_io, "loads", wraps=_io.loads) as decode:
            info = reader.read(self.root)
            info["source_file"] = "other"
            with self.assertRaisesRegex(InputError, "protected input"):
                with staging(self.root, target, manifest_reader=reader):
                    self.fail("published over a recorded input")
            self.assertEqual(decode.call_count, 1)
            path.write_bytes(b'{"source_file":"other"}')
            with staging(self.root, target, manifest_reader=reader) as (out,):
                out.write_bytes(b"ok")
            self.assertEqual(decode.call_count, 2)

    def test_pair_restores_both_on_second_failure(self):
        first, second = self.work / "a", self.work / "b"
        for p in (first, second):
            p.write_bytes(b"original")
        replace = os.replace

        def fail_second(src, dest):
            if dest == second:
                raise OSError("publication interrupted")
            replace(src, dest)

        with patch.object(os, "replace", fail_second), self.assertRaises(OSError):
            with staging(self.root, first, second) as outputs:
                for out in outputs:
                    out.write_bytes(b"new")
        self.assertEqual([p.read_bytes() for p in (first, second)], [b"original"] * 2)
        self.assertEqual(set(self.work.iterdir()), {first, second, self.root})

    def test_interruption_after_a_rename_keeps_pairs_consistent(self):
        first, second = self.work / "one", self.work / "two"
        replace = os.replace
        for interrupt_after in (first, second):
            for path in (first, second):
                path.write_bytes(b"previous")

            def interrupt(stage, target, stop=interrupt_after):
                replace(stage, target)
                if stage.name == "result" and target == stop:
                    raise KeyboardInterrupt

            with self.subTest(after=interrupt_after.name), patch.object(os, "replace", interrupt):
                with self.assertRaises(KeyboardInterrupt), staging(self.root, first, second) as pair:
                    for stage in pair:
                        stage.write_bytes(b"current")
            expected = b"previous" if interrupt_after == first else b"current"
            self.assertEqual([p.read_bytes() for p in (first, second)], [expected, expected])
            self.assertEqual(set(self.work.iterdir()), {first, second, self.root})

    def test_rollback_failure_keeps_original_outside_temporary_folders(self):
        first, second = self.work / "one", self.work / "two"
        first.write_bytes(b"previous")
        replace = os.replace

        def fail(stage, target):
            if target == second or stage.name != "result":
                raise OSError("failure")
            replace(stage, target)

        with patch.object(os, "link", side_effect=OSError), patch.object(os, "replace", fail):
            with self.assertRaises(OSError), staging(self.root, first, second) as pair:
                for stage in pair:
                    stage.write_bytes(b"current")
        recovery, = self.work.glob(".vrfkit-*.previous")
        self.assertEqual(recovery.read_bytes(), b"previous")
        self.assertFalse(second.exists())

    def test_same_size_replacement_rejected_while_reads_allowed(self):
        dest = self.work / "report"
        dest.write_bytes(b"old")
        with staging(self.root, dest) as (stage,):
            stage.write_bytes(b"new")
            dest.read_bytes()
        self.assertEqual(dest.read_bytes(), b"new")
        with self.assertRaises(InputError), staging(self.root, dest) as (stage,):
            stage.write_bytes(b"bad")
            other = self.work / "other"
            other.write_bytes(b"alt")
            os.replace(other, dest)
        self.assertEqual(dest.read_bytes(), b"alt")

    def test_strict_table_rejects_lossy_values_before_writing(self):
        out = self.work / "strict.parquet"
        for kind, value in (("i", 1.5), ("L", [3.5]), ("f", 1.001), ("d", float("inf")), ("d", 1)):
            with self.subTest(kind=kind), self.assertRaises(ValueError):
                write_table(out, [dict(value=value)], "value:" + kind, strict=True)
            self.assertFalse(out.exists())
        write_table(out, [dict(value=[-1, None, 5])], "value:L", strict=True)
        self.assertEqual(pq.read_table(out).to_pylist(), [dict(value=[-1, None, 5])])
