"""A checkpoint must never contribute evidence to another stream."""
from __future__ import annotations

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase
from movement_evidence import checkpoint_registries
from replication_schema import main_declarations, read_declarations, registries


class CheckpointKeys(TempDirTestCase):
    def declarations(self, *, duplicate=False, missing=None, paths=("A",), overrides=(),
                     main_fields=()):
        root = self.tmp()
        groups = {"checkpoint_index": [0, 1, 1], "ordinal": [0, 0, 0 if duplicate else 1],
                  "path_name_index": [2, 2, 3], "group_path": ["A", "A", "B"],
                  "declared_slots": [1, 1, 1]}
        fields = {"checkpoint_index": [0, 1], "group_ordinal": [0, 0],
                  "path_name_index": [2, 2], "handle": [0, 0],
                  "rendered_name": ["First", "Second"], "compatible_checksum": [4, 5]}
        for table, column, values in overrides:
            (groups if table == "groups" else fields)[column] = values
        for key, data in (("groups", groups), ("fields", fields)):
            if missing and key == missing[0]:
                data[missing[1]][0] = None
            pq.write_table(pa.table(data), root / f"checkpoint_export_{key}.parquet")
        main = {"net_field_export_groups": [{"path": "A", "fields": list(main_fields)}]}
        return read_declarations(root, main, paths)

    def test_main_and_snapshots_use_the_same_paths_from_an_iterator(self):
        self.assertEqual(self.declarations(paths=iter(["A"])), self.declarations())

    def test_checkpoint_members_do_not_require_a_main_declaration_or_agree_across_scopes(self):
        scopes = self.declarations(paths=("A", "B"))
        self.assertEqual(scopes[None].members, {"A": {}})
        self.assertEqual(scopes[0].members, {"A": {0: ("First", 4)}})
        self.assertEqual(scopes[1].members, {"A": {0: ("Second", 5)}, "B": {}})
        scoped = self.declarations(paths=("B",), overrides=[
            ("fields", "group_ordinal", [0, 1]), ("fields", "path_name_index", [2, 3])])
        self.assertEqual(scoped[None].members, {})
        self.assertNotIn(0, scoped)
        self.assertEqual(scoped[1].members, {"B": {0: ("Second", 5)}})

    def test_aliased_main_handles_and_checksums_are_rejected(self):
        for key, value in (("handle", True), ("handle", 1.0), ("handle", 2**32),
                           ("compatible_checksum", True), ("compatible_checksum", 1.0),
                           ("compatible_checksum", -1), ("name", [])):
            fields = [{"handle": 1, "name": "X", "compatible_checksum": 1, key: value}]
            manifest = {"net_field_export_groups": [{"path": "A", "fields": fields}]}
            with self.subTest(api="main", key=key, value=value), self.assertRaises(ValueError):
                main_declarations(manifest)
            with self.subTest(api="read", key=key, value=value), self.assertRaises(ValueError):
                self.declarations(main_fields=fields)

    def test_snapshot_declarations_require_actual_u32_members_and_text(self):
        for table, key, values in (("fields", "handle", [False, False]),
                                   ("fields", "handle", [0., 0.]),
                                   ("fields", "handle", [0, -1]),
                                   ("fields", "handle", [2**32, 0]),
                                   ("fields", "slot", [0., 0.]),
                                   ("fields", "compatible_checksum", [4., 5.]),
                                   ("fields", "compatible_checksum", [4, 2**32]),
                                   ("fields", "rendered_name", [1, 2]),
                                   ("groups", "group_path", [b"A", b"A", b"B"]),
                                   ("groups", "declared_slots", [1., 1., 1.])):
            with self.subTest(table=table, key=key, values=values), self.assertRaisesRegex(ValueError, key):
                self.declarations(overrides=[(table, key, values)])

    def test_equal_ids_can_repeat_but_the_label_of_one_index_cannot_change(self):
        labels = ("groups", "checkpoint_id", ["same", "same", "same"])
        self.assertEqual(self.declarations(overrides=[labels, ("fields", "checkpoint_id", ["same", "same"])]),
                         self.declarations())
        for bad in ("changed", None, "", 1):
            values = [0, bad] if bad == 1 else ["same", bad]
            with self.subTest(label=bad), self.assertRaisesRegex(ValueError, "checkpoint_id"):
                self.declarations(overrides=[labels, ("fields", "checkpoint_id", values)])

    def test_a_bad_slot_invalidates_only_the_associated_snapshot(self):
        normal = self.declarations()
        self.assertEqual(self.declarations(overrides=[("fields", "slot", [0, 0])]), normal)
        for edit in (("fields", "slot", [0, 1]), ("fields", "handle", [0, 1]),
                     ("groups", "declared_slots", [1, 0, 1]), ("groups", "declared_slots", [1, None, 1])):
            with self.subTest(edit=edit):
                self.assertEqual(self.declarations(overrides=[edit]), {i: normal[i] for i in (None, 0)})

    def test_declarations_require_non_null_identities(self):
        for table, key in (("groups", "group_path"), ("fields", "rendered_name"),
                           ("fields", "handle"), ("fields", "compatible_checksum")):
            with self.subTest(key=key), self.assertRaisesRegex(ValueError, key):
                self.declarations(missing=(table, key))

    def test_duplicate_ordinal_hidden_by_path_filter_invalidates_only_its_scope(self):
        normal = self.declarations()
        self.assertEqual(normal[1].members["A"], {0: ("Second", 5)})
        self.assertEqual(self.declarations(duplicate=True), {i: normal[i] for i in (None, 0)})

    def test_checkpoint_coordinates_check_range_before_matching_across_widths(self):
        narrow = ("fields", "group_ordinal", pa.array([0, 0], pa.int8()))
        with self.subTest(width="narrow"):
            self.assertEqual(self.declarations(paths=("B",), overrides=[
                narrow, ("groups", "ordinal", [0, 0, 255])]), self.declarations(paths=("B",)))
        for table, column, values in (
            ("groups", "ordinal", [2**32, 0, 1]),
            ("groups", "checkpoint_index", [-1, 1, 1]),
            ("fields", "group_ordinal", [0, -1]),
            ("fields", "path_name_index", [0, 2**32]),
            ("fields", "checkpoint_index", [0.0, 1.0]),
        ):
            with self.subTest(column=column), self.assertRaisesRegex(ValueError, column):
                self.declarations(overrides=[(table, column, values)])

    def test_null_keys_do_not_alias_the_main_stream_or_an_unknown_group(self):
        for table, ordinal in (("groups", "ordinal"), ("fields", "group_ordinal")):
            for key in ("checkpoint_index", ordinal, "path_name_index"):
                with self.subTest(table=table, key=key), self.assertRaisesRegex(ValueError, key):
                    self.declarations(missing=(table, key))

    def test_null_checkpoint_cannot_supply_guids_or_actor_classes(self):
        for bad in ("net_guids", "actors"):
            root = self.tmp()
            for name, columns in (("net_guids", {"net_guid": [2], "path": ["a"], "outer_net_guid": [0]}),
                                  ("actors", {"actor_net_guid": [2], "event": ["open"], "class_path": ["A"]})):
                columns["checkpoint_index"] = pa.array([None if bad == name else 0], pa.uint32())
                pq.write_table(pa.table(columns), root / f"checkpoint_{name}.parquet")
            with self.subTest(table=bad), self.assertRaisesRegex(ValueError, "checkpoint_index"):
                registries(root, True)

    def test_registry_schemas_are_checked_before_any_guid_or_class_join(self):
        for key in ("net_guid", "outer_net_guid", "actor_net_guid", "checkpoint_index",
                    "event", "class_path", "path"):
            text = key in ("event", "class_path", "path")
            for bad in ([b"x"] if text else [2., -1, 2**32]):
                for checkpoint in ((True,) if key == "checkpoint_index" else (True, False)):
                    with self.subTest(key=key, value=bad, checkpoint=checkpoint):
                        root = self.tmp()
                        for name, row in (("net_guids", dict(net_guid=2, path="A", outer_net_guid=0)),
                                          ("actors", dict(actor_net_guid=2, event="open", class_path="A"))):
                            if checkpoint:
                                row["checkpoint_index"] = 2
                            if key in row:
                                row[key] = bad
                            prefix = "checkpoint_" if checkpoint else ""
                            pq.write_table(pa.Table.from_pylist([row]), root / f"{prefix}{name}.parquet")
                        with self.assertRaisesRegex(ValueError, key):
                            registries(root, checkpoint)

    def test_snapshot_lookup_refuses_the_main_stream_as_a_scope(self):
        root = self.tmp()
        pq.write_table(pa.table({"checkpoint_index": [0], "net_guid": [2], "path": ["a"],
                                 "outer_net_guid": [0]}), root / "checkpoint_net_guids.parquet")
        with self.assertRaisesRegex(ValueError, "checkpoint_index"):
            checkpoint_registries(root, {None, 0})
