"""Tiny complete Parquet export for the counts-only connection reader."""
from __future__ import annotations

import json
import unittest
from unittest import mock

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase, declaration_groups, read_parquet, run_cli, write_manifest, write_rows
import check_connection_status as checker
from test_connection_events import event, ROUND_GROUP, SWITCH_GROUP
from test_connection_history import owned
from test_connection_scope import (ARRAY, BUILD, ONE, OWNER, PLAYER, PLAYERS, TWO,
                                   actors, identities, parent, row, schema)
from test_connection_windows import entry
from wire_bits import InputError, WireError
from wire_fixtures import CHECKPOINT_FIELD_SCHEMA, FIELD_SCHEMA, field_row, packed

TEAM = "/Script/ShooterGame.BombTeamComponent"


def assignment(actor, obj):
    return field_row(time_ms=15, packet_id=15, actor_net_guid=actor, object_net_guid=obj,
                     channel_index=actor + 2, field_name="241", group_path=TEAM,
                     handle=2, compatible_checksum=965928656, bit_count=8, raw_bits=b"\x00")


def arrays():
    return [*owned(second=True), parent(size=2, time=40, changes=[
        entry(29, 0, (1, 2, 3), afk=1, status=1),
        entry(29, 1, (1, 2, 3), subject=TWO, afk=0)])]


def main_rows(controller=14):
    rows = [*identities(), assignment(8, 80), assignment(12, 82), *arrays(),
            row(PLAYER, 8, 198, packed(0), timestamp=55)]
    for field in rows:
        if field["field_name"] == "Owner":
            field.update(raw_bits=packed(controller), value_i64=controller)
    return rows


def write_table(root, name, rows, layout=None):
    write_rows(root / (name + ".parquet"), rows, layout, row_group_size=3)


class CheckTests(TempDirTestCase):
    def actor_source(self, root, rows):
        schema = pa.schema([*(pa.field(k, pa.uint32()) for k in checker.COORDS),
                            ("class_path", pa.string()), ("event", pa.string()),
                            pa.field("checkpoint_index", pa.uint32(), nullable=False),
                            ("checkpoint_id", pa.string())])
        write_rows(root / "checkpoint_actors.parquet", rows, schema, row_group_size=2)

    @mock.patch.object(checker, "ACTOR_BATCH_ROWS", 2)
    def test_last_batch_identifies_an_earlier_close_in_its_own_snapshot(self):
        root = self.tmp()
        row = dict(actors()[0], checkpoint_index=1, checkpoint_id="shared")
        other = dict(row, actor_net_guid=700, class_path="Other")
        self.actor_source(root, [other, dict(row, event="close", class_path=None),
                                 dict(other, checkpoint_index=3), dict(row, class_path="Other", checkpoint_index=2),
                                 dict(row, checkpoint_index=2)])
        labels = {}
        buckets = checker._actors(root, True, labels)
        self.assertEqual(labels, {1: "shared", 2: "shared", 3: "shared"})
        self.assertEqual(list(buckets), [1, 2])
        self.assertEqual(buckets[1].closes[8]["physical_row_ordinal"], 1)
        self.assertEqual(buckets[2].opens[8]["physical_row_ordinal"], 4)
        self.assertEqual(buckets[2].opens[8]["checkpoint_id"], "shared")
        self.assertEqual(buckets[2].conflicts, {8})
        self.assertNotIn(700, buckets[1].opens)

    @mock.patch.object(checker, "ACTOR_BATCH_ROWS", 1)
    def test_late_unselected_label_error_precedes_bad_actor_coordinates(self):
        root = self.tmp()
        row = dict(actors()[0], checkpoint_index=1, checkpoint_id="one")
        bad = dict(row, packet_id=None)
        other = dict(row, actor_net_guid=700, class_path="Other")
        self.actor_source(root, [bad, other, dict(other, checkpoint_id="different")])
        with self.assertRaisesRegex(InputError, "invalid or conflicting checkpoint_id"):
            checker._actors(root, True)
        self.actor_source(root, [other, bad, other])
        with self.assertRaisesRegex(InputError, "actors row 1 has invalid packet_id"):
            checker._actors(root, True)

    @mock.patch.object(checker, "ACTOR_BATCH_ROWS", 2)
    def test_label_order_matches_a_single_grouping_across_actor_batches(self):
        root = self.tmp()
        self.actor_source(root, [dict(actors()[0], class_path="Other", checkpoint_index=i,
                                      checkpoint_id=f"test{i}") for i in range(20)])
        columns = ["checkpoint_index", "checkpoint_id"]
        with pq.ParquetFile(root / "checkpoint_actors.parquet") as source:
            table = source.read(columns=columns, use_threads=False)
        grouped = table.group_by(columns, use_threads=False).aggregate([])
        expected = list(zip(*(grouped[key].to_pylist() for key in columns), strict=True))
        labels = {}
        self.assertEqual(checker._actors(root, True, labels), {})
        self.assertEqual(list(labels.items()), expected)

    @mock.patch.object(checker, "ACTOR_BATCH_ROWS", 1)
    def test_unlabelled_checkpoint_actors_never_gain_an_id_from_another_table(self):
        root = self.tmp()
        row = dict(actors()[0], checkpoint_index=1, checkpoint_id="one")
        self.actor_source(root, [row, dict(row, event="close", class_path=None)])
        path = root / "checkpoint_actors.parquet"
        with pq.ParquetFile(path) as source:
            table = source.read(use_threads=False).drop(["checkpoint_id"])
        pq.write_table(table, path, row_group_size=1)
        labels = {1: "external"}
        buckets = checker._actors(root, True, labels)
        self.assertNotIn("checkpoint_id", buckets[1].opens[8])
        self.assertNotIn("checkpoint_id", buckets[1].closes[8])
        self.assertEqual(labels, {1: "external"})

    @mock.patch.object(checker, "ACTOR_BATCH_ROWS", 1)
    def test_late_actor_read_failure_leaves_the_shared_labels_untouched(self):
        root = self.tmp()
        row = dict(actors()[0], checkpoint_index=1, checkpoint_id="one")
        self.actor_source(root, [dict(row, packet_id=None), dict(row, checkpoint_id="other"), row])
        scan = pq.ParquetFile.iter_batches

        def fail_last(reader, **options):
            for index, batch in enumerate(scan(reader, **options)):
                if index == 2 and "checkpoint_index" in options["columns"]:
                    raise OSError("truncated actors")
                yield batch

        labels = {2: "original"}
        with mock.patch.object(pq.ParquetFile, "iter_batches", fail_last):
            with self.assertRaisesRegex(OSError, "truncated actors"):
                checker._actors(root, True, labels)
        self.assertEqual(labels, {2: "original"})
        (root / "checkpoint_actors.parquet").unlink()

    def test_filtering_unrelated_actors_keeps_their_place_in_physical_order(self):
        root = self.tmp()
        opening = actors()[0]
        unrelated = dict(opening, actor_net_guid=700, class_path="Other")
        closing = dict(opening, event="close", class_path=None)
        write_table(root, "actors", [unrelated, opening, unrelated, closing])
        roster = checker._actors(root, False)[None]
        self.assertEqual(roster.opens[8]["physical_row_ordinal"], 1)
        self.assertEqual(roster.closes[8]["physical_row_ordinal"], 3)
        self.assertNotIn(700, roster.opens)

    def fixture(self, *, main=None, saved=None, build=BUILD, events=None, players=PLAYERS, invalid_decl=False):
        root = self.tmp()
        declared = {**schema(), TEAM: {2: ("241", 965928656)}}
        groups = declaration_groups(declared)
        manifest = dict(replay_build=build, players=players, net_field_export_groups=groups)
        write_manifest(root, manifest)
        write_table(root, "fields", main_rows() if main is None else main, FIELD_SCHEMA)
        write_table(root, "actors", actors())
        write_table(root, "net_guids", [dict(net_guid=obj, outer_net_guid=a, path="BombTeam")
                                        for a, obj in ((8, 80), (12, 82))])
        if events is None:
            events = [event(ROUND_GROUP, 10, 0), event(SWITCH_GROUP, 31, 0)]
        write_table(root, "events", events)
        indices = (1, 2)
        records = [*identities(), *arrays()] if saved is None else saved
        snapshots = [dict(r, checkpoint_index=k, checkpoint_id="shared")
                     for k in indices for r in records]
        write_table(root, "checkpoint_fields", snapshots, CHECKPOINT_FIELD_SCHEMA)
        write_table(root, "checkpoint_actors", [dict(r, checkpoint_index=k) for k in indices for r in actors()])
        rows, fields = [], []
        for k in indices:
            for ordinal, group in enumerate(groups):
                rows.append(dict(checkpoint_index=k, ordinal=ordinal, path_name_index=ordinal + 10,
                                 group_path=group["path"], declared_slots=230))
                for f in group["fields"]:
                    if invalid_decl and k == 2 and group["path"] == OWNER and f["handle"] == 50:
                        continue
                    fields.append(dict(checkpoint_index=k, group_ordinal=ordinal, path_name_index=ordinal + 10,
                                       rendered_name=f["name"], handle=f["handle"],
                                       compatible_checksum=f["compatible_checksum"]))
        write_table(root, "checkpoint_export_groups", rows)
        write_table(root, "checkpoint_export_fields", fields)
        return root

    def test_dictionary_probes_select_the_same_physical_rows_in_both_streams(self):
        root = self.fixture(main=[field_row(), *main_rows(), field_row(field_name=ARRAY)])
        for saved, name in ((False, "fields"), (True, "checkpoint_fields")):
            path = root / f"{name}.parquet"
            expected = list(checker._rows(root, BUILD, saved))
            with pq.ParquetFile(path) as source:
                table = source.read(use_threads=False)
            for column in ("field_name", "group_path"):
                table = table.set_column(table.schema.get_field_index(column), column,
                                         table[column].dictionary_encode())
            pq.write_table(table, path, row_group_size=3)
            self.assertEqual(list(checker._rows(root, BUILD, saved)), expected)

    def test_full_export_and_repeated_checkpoint_id(self):
        export = self.fixture()
        status, stdout, stderr = run_cli(checker.main, "--export-dir", export)
        self.assertEqual((status, stderr), (0, ""))
        self.assertNotIn(ONE, stdout)
        self.assertNotIn(TWO, stdout)
        report = json.loads(stdout)
        self.assertEqual(set(report), {"fields", "checkpoint_fields", "events"})
        main = report["fields"]
        self.assertEqual((main["parents"], main["expanded"], main["leaves"]), (2, 6, 12))
        self.assertEqual((main["parent_26"], main["parent_50"], main["null_owner"]), (0, 0, 0))
        saved = report["checkpoint_fields"]
        self.assertEqual((saved["unbound"], saved["status_3"], saved["predicted_base_aligned_miss"]), (0, 0, 0))
        self.assertEqual((saved["parents"], saved["expanded"], saved["owner_exact"]), (4, 12, 4))
        self.assertEqual((saved["base_owner_checked"], saved["base_owner_agree"]), (4, 4))
        self.assertEqual((saved["nondefault_checked"], saved["nondefault_rotated"]), (2, 0))
        self.assertEqual((report["events"]["full_after_switch"], report["events"]["both_in_round"]), (1, 1))
        for group in report.values():
            self.assertTrue(all(type(x) is int for x in group.values()))

    def test_controller_cannot_also_write_connection_evidence_in_that_scope(self):
        for source in ("main", "saved"):
            for controller in (8, 12, 16, 20):
                with self.subTest(source=source, controller=controller):
                    root = self.fixture(**{source: main_rows(controller)})
                    with self.assertRaisesRegex(WireError, "connection_controller"):
                        checker.check(root)
        report = checker.check(self.fixture(main=main_rows(0), saved=main_rows(0)))
        self.assertEqual(report["fields"]["null_owner"], 1)
        self.assertEqual(report["checkpoint_fields"]["null_owner"], 2)

    def test_bad_parent_selected_by_name_checksum_or_handle(self):
        for edits in (dict(compatible_checksum=0), dict(field_name="bad"), dict(field_name="bad", compatible_checksum=0),
                      dict(field_name=ARRAY + "[bad]", compatible_checksum=None), dict(group_path="Other"),
                      dict(handle=28), dict(raw_bits=b"\x00")):
            rows = main_rows()
            rows[-2].update(edits)
            with self.assertRaises(WireError, msg=tuple(edits)):
                checker.check(self.fixture(main=rows))
        # Leave the original arrays intact. Only the checksum identifies
        # this extra malformed candidate.
        rows = main_rows()
        rows.append(dict(rows[-2], field_name="other", group_path="other", handle=1))
        with self.assertRaises(WireError):
            checker.check(self.fixture(main=rows))

    def test_expanded_rows_must_be_contiguous_even_across_row_groups(self):
        rows = main_rows()
        rows.insert(10, field_row(field_name="noise", handle=8, group_path="Other"))
        with self.assertRaises(WireError):
            checker.check(self.fixture(main=rows))

    def test_each_checkpoint_needs_its_own_declarations_and_actors(self):
        with self.assertRaises(WireError):
            checker.check(self.fixture(invalid_decl=True))
        root = self.fixture()
        write_table(root, "checkpoint_actors", [dict(r, checkpoint_index=1) for r in actors()])
        with self.assert_parquet_error(WireError, "connection_checkpoint"):
            checker.check(root)
        root = self.fixture()
        partial = [dict(r, checkpoint_index=1, checkpoint_id="shared") for r in identities() + arrays()]
        write_table(root, "checkpoint_fields", partial, CHECKPOINT_FIELD_SCHEMA)
        with self.assertRaises(WireError):
            checker.check(root)
        root = self.fixture()
        repeated = [dict(r, checkpoint_index=k, checkpoint_id="shared")
                    for k in (1, 2, 1) for r in identities() + arrays()]
        write_table(root, "checkpoint_fields", repeated, CHECKPOINT_FIELD_SCHEMA)
        with self.assertRaises(WireError):
            checker.check(root)

    def test_connection_labels_must_agree_within_one_index_across_tables(self):
        for name in ("fields", "actors", "export_groups", "export_fields"):
            for value in (None, "", "other"):
                with self.subTest(table=name, value=value):
                    root = self.fixture()
                    path = root / f"checkpoint_{name}.parquet"
                    table = read_parquet(path)
                    labels = pa.array([value] + ["shared"] * (len(table) - 1))
                    if "checkpoint_id" in table.column_names:
                        table = table.set_column(table.schema.get_field_index("checkpoint_id"),
                                                 "checkpoint_id", labels)
                    else:
                        table = table.append_column("checkpoint_id", [labels])
                    pq.write_table(table, path, row_group_size=2)
                    code, out, err = run_cli(checker.main, "--export-dir", root)
                    self.assertEqual((code, out), (1, ""))
                    self.assertNotIn("shared", err)
                    self.assertNotIn(str(root), err)

    def test_checkpoint_actor_index_cannot_be_a_float_alias(self):
        root = self.fixture()
        path = root / "checkpoint_actors.parquet"
        table = read_parquet(path)
        key = "checkpoint_index"
        pq.write_table(table.set_column(table.schema.get_field_index(key), key, table[key].cast(pa.float64())), path)
        code, out, err = run_cli(checker.main, "--export-dir", root)
        self.assertEqual((code, out), (1, ""))
        self.assertNotIn(str(root), err)

    def test_team_is_verified_on_the_owning_state_and_component(self):
        for bad in (dict(raw_bits=b"\x02"), dict(value_i64=1), dict(handle=3), dict(object_net_guid=82),
                    dict(actor_net_guid=16), dict(field_name="Owner"), dict(compatible_checksum=1)):
            rows = main_rows()
            rows[4].update(bad)
            with self.assertRaises(WireError, msg=tuple(bad)):
                checker.check(self.fixture(main=rows))
        rows = main_rows()
        rows[4]["raw_bits"] = b"\x01"
        with self.assertRaises(WireError):
            checker.check(self.fixture(main=rows))
        rows = main_rows()
        del rows[4]
        with self.assertRaises(WireError):
            checker.check(self.fixture(main=rows))
        rows = main_rows()
        rows.insert(4, dict(rows[4], raw_bits=b"\x01"))
        with self.assertRaises(WireError):
            checker.check(self.fixture(main=rows))

    def test_no_partial_or_sensitive_report_on_invalid_input(self):
        bad = identities() + arrays()
        bad[-1]["raw_bits"] = ONE.encode()
        for root in (self.fixture(saved=bad), self.fixture(build="13.05"), self.fixture(events=[dict(
                event(ROUND_GROUP), payload_name=ONE)]), self.tmp() / ONE):
            status, stdout, stderr = run_cli(checker.main, "--export-dir", root)
            self.assertEqual((status, stdout), (1, ""))
            self.assertTrue(stderr)
            for text in (ONE, TWO, str(root), "Traceback"):
                self.assertNotIn(text, stderr)


if __name__ == "__main__":
    unittest.main()
