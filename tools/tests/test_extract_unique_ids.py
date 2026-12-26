"""`extract_unique_ids.py`: 408-bit FUniqueNetIdRepl framing, typed JSON and manifest joins."""
from __future__ import annotations

import json
import struct

import pyarrow as pa
import pyarrow.parquet as pq

from support import DEEP_JSON, ExportTestCase, denied_stat, read_parquet, run_cli
from wire_fixtures import CHECKPOINT_FIELD_SCHEMA, FIELD_SCHEMA, field_row
import extract_unique_ids as unique_ids

UNIQUE_GROUP = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C"
SUBJECT_GROUP = "/Script/ShooterGame.OwnerExclusivePlayerInfo"
SUBJECT_FIELD = "AllPlayersObfuscatedPlayerInformation[0].SubjectUniqueId"
PREFIX = 248
TYPE = "Riot"
SUBJECT_A = "11111111-1111-5111-8111-111111111111"
SUBJECT_B = "22222222-2222-5222-8222-222222222222"
SUBJECT_C = "33333333-3333-5333-8333-333333333333"


def fstring_bytes(text, *, wide=False):
    if wide:
        data = text.encode("utf-16-le")
        return struct.pack("<i", -(len(data) // 2 + 1)) + data + b"\0\0"
    data = text.encode("utf-8")
    return struct.pack("<i", len(data) + 1) + data + b"\0"


def unique_window(prefix=PREFIX, type_string=TYPE, subject=SUBJECT_A, *, wide=False):
    raw = bytes([prefix]) + fstring_bytes(type_string, wide=wide) + fstring_bytes(subject, wide=wide)
    return raw, len(raw) * 8


def typed_json(prefix=PREFIX, type_string=TYPE, subject=SUBJECT_A):
    return json.dumps({"prefix": prefix, "type": type_string, "id": subject}, separators=(",", ":"))


def row(t, packet, actor, field_name, raw, bit_count, value_str=None, *, group=None):
    if group is None:
        group = UNIQUE_GROUP if field_name == unique_ids.UNIQUE_ID_FIELD else SUBJECT_GROUP
    return field_row(time_ms=t, packet_id=packet, actor_net_guid=actor, group_path=group,
                     field_name=field_name, bit_count=bit_count, raw_bits=raw,
                     value_str=value_str)


def checkpoint_row(t, packet, actor, field_name, raw, bit_count, value_str=None, *,
                   group=None, index=0, checkpoint_id="checkpoint-0"):
    return {
        **row(t, packet, actor, field_name, raw, bit_count, value_str, group=group),
        "checkpoint_index": index, "checkpoint_id": checkpoint_id,
    }


class UniqueIdFixture(ExportTestCase):
    def write(self, rows, *, checkpoint_rows=None, players=None,
              build="++Ares-Core+release-test"):
        ordered = sorted(rows, key=lambda r: (r["time_ms"], r["packet_id"]))
        pq.write_table(pa.Table.from_pylist(ordered, schema=FIELD_SCHEMA),
                       self.export / "fields.parquet")
        if checkpoint_rows is not None:
            cp_ordered = sorted(checkpoint_rows, key=lambda r: (r["time_ms"], r["packet_id"]))
            pq.write_table(pa.Table.from_pylist(cp_ordered, schema=CHECKPOINT_FIELD_SCHEMA),
                           self.export / "checkpoint_fields.parquet")
        if players is None:
            players = [{"actor_net_guid": 10, "subject": SUBJECT_A},
                       {"actor_net_guid": 20, "subject": SUBJECT_B}]
        manifest = {"replay_build": build, "players": players}
        (self.export / "manifest.json").write_text(json.dumps(manifest), encoding="utf-8")
        return self.export

    def build(self, rows, **kw):
        return unique_ids.build(self.write(rows, **kw))


class DecodeTests(UniqueIdFixture):
    def test_valid_408_bit_window_with_typed_match_and_manifest_match(self):
        raw, count = unique_window()
        self.assertEqual((len(raw), count), (51, 408))
        document = self.build([row(100, 1, 10, "UniqueId", raw, count, typed_json())])
        counts = document["counts"]
        self.assertEqual(document["schema_version"], unique_ids.SCHEMA_VERSION)
        self.assertEqual(list(counts), list(unique_ids.COUNT_KEYS))
        self.assertEqual(counts["rows"], 1)
        self.assertEqual(counts["main rows"], 1)
        self.assertEqual(counts["checkpoint rows"], 0)
        self.assertEqual(counts["decoded rows"], 1)
        self.assertEqual(counts["malformed rows"], 0)
        self.assertEqual(counts["rows with a typed value_str"], 1)
        self.assertEqual(counts["rows with no typed value_str"], 0)
        self.assertEqual(counts["typed values matching the decoded value"], 1)
        self.assertEqual(counts["typed values disagreeing with the decoded value"], 0)
        self.assertEqual(counts["rows with malformed typed JSON"], 0)
        self.assertEqual(counts["manifest players"], 2)
        self.assertEqual(counts["distinct manifest subjects"], 2)
        self.assertEqual(counts["rows matched to a manifest subject"], 1)
        self.assertEqual(counts["rows not matched to a manifest subject"], 0)
        self.assertEqual(counts["distinct decoded ids"], 1)
        self.assertEqual(counts["distinct decoded types"], 1)
        summary = document["summary"]
        self.assertEqual(summary["prefixes"], {"248": 1})
        self.assertEqual(summary["types"], {"Riot": 1})
        self.assertEqual(summary["group_paths"], {UNIQUE_GROUP: 1})
        self.assertEqual(summary["field_names"], {"UniqueId": 1})
        (identity,) = document["identities"]
        self.assertEqual((identity["prefix"], identity["type"], identity["id"]),
                         (PREFIX, TYPE, SUBJECT_A))
        self.assertEqual((identity["rows"], identity["main_rows"], identity["checkpoint_rows"]),
                         (1, 1, 0))
        self.assertTrue(identity["matched_manifest_subject"])
        self.assertEqual((identity["typed_matches"], identity["typed_mismatches"],
                          identity["typed_malformed"], identity["untyped"]), (1, 0, 0, 0))
        for key in unique_ids.COUNT_KEYS:
            self.assertIs(type(counts[key]), int, key)
            self.assertIn(key, document["counts"])
        for key in ("rows with wrong width", "rows with an invalid raw window",
                    "rows truncated", "rows with a missing terminator",
                    "rows with residual bits", "rows with bad UTF-8"):
            self.assertEqual(counts[key], 0, key)

    def test_untyped_row_is_counted(self):
        raw, count = unique_window()
        document = self.build([row(100, 1, 10, "UniqueId", raw, count)])
        counts = document["counts"]
        self.assertEqual(counts["decoded rows"], 1)
        self.assertEqual(counts["rows with a typed value_str"], 0)
        self.assertEqual(counts["rows with no typed value_str"], 1)
        self.assertEqual(counts["typed values matching the decoded value"], 0)
        self.assertEqual(counts["typed values disagreeing with the decoded value"], 0)
        self.assertEqual(document["summary"]["untyped_rows"], 1)
        self.assertEqual(document["identities"][0]["untyped"], 1)

    def test_typed_mismatch_and_malformed_json_are_counted_not_fatal(self):
        raw_a, count = unique_window(subject=SUBJECT_A)
        raw_b, _ = unique_window(subject=SUBJECT_B)
        rows = [row(100, 1, 10, "UniqueId", raw_a, count, typed_json(subject=SUBJECT_B)),
                row(200, 2, 20, "UniqueId", raw_b, count, "{not json"),
                row(300, 3, 30, "UniqueId", raw_a, count, "[]")]
        document = self.build(rows)
        counts = document["counts"]
        self.assertEqual(counts["decoded rows"], 3)
        self.assertEqual(counts["rows with a typed value_str"], 3)
        self.assertEqual(counts["typed values matching the decoded value"], 0)
        self.assertEqual(counts["typed values disagreeing with the decoded value"], 1)
        self.assertEqual(counts["rows with malformed typed JSON"], 2)
        self.assertEqual(document["summary"]["typed_mismatches"], 1)
        self.assertEqual(document["summary"]["typed_malformed"], 2)
        by_id = {entry["id"]: entry for entry in document["identities"]}
        self.assertEqual(by_id[SUBJECT_A]["typed_mismatches"], 1)
        self.assertEqual(by_id[SUBJECT_B]["typed_malformed"], 1)

    def test_duplicate_and_nonfinite_typed_json_are_malformed_never_matches(self):
        raw, count = unique_window()
        typed_values = [
            '{"prefix":0,"prefix":248,"type":"Riot","id":"' + SUBJECT_A + '"}',
            '{"prefix":248,"type":"Riot","id":"' + SUBJECT_B + '","id":"' + SUBJECT_A + '"}',
            '{"prefix":248,"type":"Riot","id":"' + SUBJECT_A + '","type":"Riot"}',
            '{"prefix":NaN,"type":"Riot","id":"' + SUBJECT_A + '"}',
            '{"prefix":1e309,"type":"Riot","id":"' + SUBJECT_A + '"}',
        ]
        rows = [row(100 + i, i + 1, 10, "UniqueId", raw, count, value)
                for i, value in enumerate(typed_values)]
        document = self.build(rows)
        counts = document["counts"]
        self.assertEqual(counts["decoded rows"], len(typed_values))
        self.assertEqual(counts["typed values matching the decoded value"], 0)
        self.assertEqual(counts["typed values disagreeing with the decoded value"], 0)
        self.assertEqual(counts["rows with malformed typed JSON"], len(typed_values))
        self.assertEqual(document["identities"][0]["typed_malformed"], len(typed_values))

    def test_deeply_nested_typed_json_is_malformed_not_fatal(self):
        raw, count = unique_window()
        document = self.build([row(100, 1, 10, "UniqueId", raw, count, DEEP_JSON)])
        counts = document["counts"]
        self.assertEqual(counts["typed values matching the decoded value"], 0)
        self.assertEqual(counts["rows with malformed typed JSON"], 1)

    def test_typed_wrong_shape_disagrees_without_being_called_malformed(self):
        raw, count = unique_window()
        typed_values = [
            '{"prefix":248,"type":"Riot"}',
            '{"prefix":248,"type":"Riot","id":"' + SUBJECT_A + '","extra":1}',
            '{"prefix":248.0,"type":"Riot","id":"' + SUBJECT_A + '"}',
            '{"prefix":"248","type":"Riot","id":"' + SUBJECT_A + '"}',
        ]
        rows = [row(100 + i, i + 1, 10, "UniqueId", raw, count, value)
                for i, value in enumerate(typed_values)]
        counts = self.build(rows)["counts"]
        self.assertEqual(counts["typed values matching the decoded value"], 0)
        self.assertEqual(counts["typed values disagreeing with the decoded value"], len(typed_values))
        self.assertEqual(counts["rows with malformed typed JSON"], 0)

    def test_utf16_fstrings_decode_exactly(self):
        raw, count = unique_window(subject="abcdefghijklmno", wide=True)
        self.assertEqual((len(raw), count), (51, 408))
        self.assertEqual(unique_ids.decode_unique_id(raw, count),
                         (PREFIX, TYPE, "abcdefghijklmno"))

    def test_malformed_shapes_are_counted_by_reason(self):
        good, count = unique_window()
        short_raw = good[:-1]
        long_length = bytes([PREFIX]) + struct.pack("<i", 1000) + bytes(46)
        missing_terminator = good[:-1] + b"X"
        residual_raw = (bytes([PREFIX]) + fstring_bytes(TYPE) + fstring_bytes("abc")).ljust(51, b"\0")
        bad_utf8 = (bytes([PREFIX]) + fstring_bytes(TYPE)
                    + struct.pack("<i", 37) + b"\xff" + b"a" * 35 + b"\0")
        too_long_raw = good + b"\0"
        rows = [
            row(100, 1, 10, "UniqueId", good, 400, None),
            row(200, 2, 10, "UniqueId", short_raw, count, None),
            row(300, 3, 10, "UniqueId", long_length, count, None),
            row(400, 4, 10, "UniqueId", missing_terminator, count, None),
            row(500, 5, 10, "UniqueId", residual_raw, count, None),
            row(600, 6, 10, "UniqueId", bad_utf8, count, None),
            row(700, 7, 10, "UniqueId", too_long_raw, count, None),
            row(800, 8, 10, "UniqueId", None, count, None),
        ]
        document = self.build(rows)
        counts = document["counts"]
        self.assertEqual(counts["rows"], 8)
        self.assertEqual(counts["decoded rows"], 0)
        self.assertEqual(counts["malformed rows"], 8)
        self.assertEqual(counts["rows with wrong width"], 1)
        self.assertEqual(counts["rows truncated"], 2)
        self.assertEqual(counts["rows with a missing terminator"], 1)
        self.assertEqual(counts["rows with residual bits"], 1)
        self.assertEqual(counts["rows with bad UTF-8"], 1)
        self.assertEqual(counts["rows with an invalid raw window"], 2)
        self.assertEqual(document["identities"], [])
        self.assertEqual(document["summary"]["prefixes"], {})
        self.assertEqual(document["summary"]["types"], {})

    def test_subject_match_mismatch_and_no_manifest(self):
        raw_a, count = unique_window(subject=SUBJECT_A)
        raw_c, _ = unique_window(subject=SUBJECT_C)
        document = self.build([row(100, 1, 10, "UniqueId", raw_a, count),
                               row(200, 2, 10, "UniqueId", raw_c, count)],
                              players=[{"actor_net_guid": 10, "subject": SUBJECT_A}])
        counts = document["counts"]
        self.assertEqual(counts["rows matched to a manifest subject"], 1)
        self.assertEqual(counts["rows not matched to a manifest subject"], 1)
        self.assertEqual(counts["distinct decoded ids"], 2)
        self.assertEqual(counts["distinct manifest subjects"], 1)
        self.assertEqual(counts["distinct unmatched ids"], 1)
        by_id = {entry["id"]: entry for entry in document["identities"]}
        self.assertTrue(by_id[SUBJECT_A]["matched_manifest_subject"])
        self.assertFalse(by_id[SUBJECT_C]["matched_manifest_subject"])

        no_manifest = self.build([row(100, 1, 10, "UniqueId", raw_a, count)], players=[])
        counts = no_manifest["counts"]
        self.assertEqual(counts["rows with no manifest players"], 1)
        self.assertEqual(counts["manifest players"], 0)
        self.assertEqual(counts["distinct manifest subjects"], 0)
        self.assertEqual(counts["rows matched to a manifest subject"], 0)
        self.assertEqual(counts["rows not matched to a manifest subject"], 1)
        self.assertEqual(counts["distinct unmatched ids"], 1)

    def test_duplicate_subject_and_id_counts(self):
        raw_a, count = unique_window(subject=SUBJECT_A)
        document = self.build(
            [row(100, 1, 10, "UniqueId", raw_a, count),
             row(200, 2, 20, "UniqueId", raw_a, count)],
            players=[{"actor_net_guid": 10, "subject": SUBJECT_A},
                     {"actor_net_guid": 20, "subject": SUBJECT_A}])
        counts = document["counts"]
        self.assertEqual(counts["manifest players"], 2)
        self.assertEqual(counts["distinct manifest subjects"], 1)
        self.assertEqual(counts["manifest subjects shared by more than one player"], 1)
        self.assertEqual(counts["distinct decoded ids"], 1)
        self.assertEqual(counts["decoded ids seen on more than one row"], 1)
        self.assertEqual(document["identities"][0]["rows"], 2)

    def test_missing_group_path_closes_the_input(self):
        raw, count = unique_window()
        self.write([row(100, 1, 10, "UniqueId", raw, count)])
        path = self.export / "fields.parquet"
        pq.write_table(read_parquet(path).drop(["group_path"]), path)
        with self.assert_parquet_error(KeyError, "group_path"):
            unique_ids.build(self.export)

    def test_main_and_checkpoint_tables_are_processed_separately(self):
        raw_a, count = unique_window(subject=SUBJECT_A)
        raw_b, _ = unique_window(subject=SUBJECT_B)
        document = self.build(
            [row(100, 1, 10, "UniqueId", raw_a, count, typed_json(subject=SUBJECT_A))],
            checkpoint_rows=[checkpoint_row(100, 1, 20, SUBJECT_FIELD, raw_b, count)])
        counts = document["counts"]
        self.assertEqual(counts["rows"], 2)
        self.assertEqual(counts["main rows"], 1)
        self.assertEqual(counts["checkpoint rows"], 1)
        self.assertEqual(counts["decoded rows"], 2)
        self.assertEqual(document["summary"]["group_paths"],
                         {UNIQUE_GROUP: 1, SUBJECT_GROUP: 1})
        self.assertEqual(document["summary"]["field_names"],
                         {"UniqueId": 1, SUBJECT_FIELD: 1})
        by_id = {entry["id"]: entry for entry in document["identities"]}
        self.assertEqual((by_id[SUBJECT_A]["main_rows"], by_id[SUBJECT_A]["checkpoint_rows"]),
                         (1, 0))
        self.assertEqual((by_id[SUBJECT_B]["main_rows"], by_id[SUBJECT_B]["checkpoint_rows"]),
                         (0, 1))


class CliTests(UniqueIdFixture):
    def test_corrupt_label_or_overlapping_identity_column_is_not_a_match(self):
        raw, count = unique_window()
        for key, value in (("field_name", b"UniqueId"), ("group_path", 2),
                           ("value_bool", False), ("value_i64", 0), ("value_f64", 0.),
                           ("value_str", typed_json().encode())):
            with self.subTest(key=key):
                self.write([row(100, 1, 10, "UniqueId", raw, count, typed_json())])
                path = self.export / "fields.parquet"
                table = read_parquet(path)
                pq.write_table(table.set_column(table.schema.get_field_index(key), key,
                                                pa.array([value])), path)
                self.assert_export_refused(unique_ids.main, self.export, self.root / "report.json",
                                           prior=b"previous")

    def test_projection_checked_even_if_no_identity_row_was_selected(self):
        self.write([])
        path = self.export / "fields.parquet"
        pq.write_table(read_parquet(path).drop(["raw_bits"]), path)
        self.assert_export_refused(unique_ids.main, self.export, self.root / "report.json", prior=b"previous")

    def test_an_unsupported_arrow_cast_is_a_clean_input_failure(self):
        self.write([])
        pq.write_table(pa.table({"field_name": [[1]]}), self.export / "fields.parquet")
        out = self.root / "report.json"
        self.assert_export_refused(unique_ids.main, self.export, out, prior=b"previous")

    def test_cli_writes_json_prints_every_counter_including_zeros_and_is_deterministic(self):
        raw, count = unique_window()
        self.write([row(100, 1, 10, "UniqueId", raw, count, typed_json())])
        out = self.root / "unique_ids.json"
        self.assert_json_counts(
            unique_ids, out,
            "  prefixes: {'248': 1}",
            "  types: {'Riot': 1}",
            "1 row(s): 1 decoded, 1 main, 0 checkpoint")

    def test_denied_checkpoint_table_fails_instead_of_publishing_main_only(self):
        raw, count = unique_window()
        export = self.write([row(100, 1, 10, "UniqueId", raw, count, typed_json())],
                            checkpoint_rows=[checkpoint_row(100, 1, 20, SUBJECT_FIELD, raw, count)])
        out = self.root / "unique_ids.json"
        with denied_stat(export / "checkpoint_fields.parquet"):
            self.assert_export_refused(unique_ids.main, export, out)

    def test_unusable_input_exits_one_and_writes_nothing(self):
        out = self.root / "unique_ids.json"
        code, stdout, stderr = run_cli(unique_ids.main, "--export", self.export, "--out", out)
        self.assertEqual((code, stdout), (1, ""))
        self.assertIn("FAILED:", stderr)
        self.assertFalse(out.exists())

        self.export.mkdir(exist_ok=True)
        (self.export / "manifest.json").write_text("{}", encoding="utf-8")
        code, stdout, stderr = run_cli(unique_ids.main, "--export", self.export, "--out", out)
        self.assertEqual((code, stdout), (1, ""))
        self.assertIn("fields.parquet", stderr)
        self.assertFalse(out.exists())

    def test_invalid_manifest_text_does_not_replace_an_identity_report(self):
        out = self.root / "unique_ids.json"
        result = self.build([], build=None, players=[{}, {"subject": ""}, {"subject": None}])
        self.assertIsNone(result["build"])
        self.assertEqual(result["counts"]["manifest players without a subject"], 3)
        for key in ("subject", "replay_build"):
            for value in (0, False, ["other"], {}, 123):
                with self.subTest(key=key, value=value):
                    options = {"players": [{"subject": value}]} if key == "subject" else {"build": value}
                    self.write([], **options)
                    stderr = self.assert_export_refused(unique_ids.main, self.export, out, prior=b"previous")
                    self.assertIn(key, stderr)

    def test_duplicate_manifest_keys_are_rejected_as_unusable_input(self):
        raw, count = unique_window()
        export = self.write([row(100, 1, 10, "UniqueId", raw, count)])
        manifest = ('{"replay_build":"x",'
                    '"players":[{"subject":"' + SUBJECT_B + '"}],'
                    '"players":[{"subject":"' + SUBJECT_A + '"}]}')
        (export / "manifest.json").write_text(manifest, encoding="utf-8", newline="\n")
        out = self.root / "unique_ids.json"
        code, stdout, stderr = run_cli(unique_ids.main, "--export", export, "--out", out)
        self.assertEqual((code, stdout), (1, ""))
        self.assertIn("cannot read manifest.json", stderr)
        self.assertFalse(out.exists())

    def test_the_output_may_not_overwrite_its_inputs_or_its_source(self):
        raw, count = unique_window()
        self.write([row(100, 1, 10, "UniqueId", raw, count)])
        self.assert_output_aliases_refused(unique_ids, "fields.parquet")
