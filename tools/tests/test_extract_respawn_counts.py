"""Character and inventory snapshots never share packet order with reset calls."""
from __future__ import annotations

import hashlib
import json
import struct
import unittest

from support import TempDirTestCase, expected_source_hashes, rewrite_parquet, run_cli, write_rows
from test_extract_lives import fixture as life_fixture
from test_resource_respawns import CRC, INVENTORY, respawn
from wire_fixtures import CHECKPOINT_FIELD_SCHEMA, field_row, write_checkpoint_declarations
import extract_respawn_counts as tool

BODY = "/Game/Characters/Phoenix/Phoenix_PC.Phoenix_PC_C"
COUNTER = "NumResetsForRespawn"
PREFIX = "++Ares-Core+release-"


def checkpoint(src, *cases):
    groups, fields, actors, net, data = [], [], [], [], []
    for scope, case in enumerate(cases, start=1):
        def push(table, row, edits=None):
            table.append(dict(row, checkpoint_index=scope, checkpoint_id="same") | (edits or {}))

        push(groups, dict(ordinal=1, path_name_index=1, group_path=BODY, declared_slots=62), case.get("group"))
        push(groups, dict(ordinal=2, path_name_index=2, group_path=INVENTORY, declared_slots=33))
        push(fields, dict(group_ordinal=1, path_name_index=1, handle=51, rendered_name=COUNTER,
                          compatible_checksum=1094152307), case.get("declaration"))
        push(fields, dict(group_ordinal=2, path_name_index=2, handle=24, rendered_name="RespawnNumber",
                          compatible_checksum=CRC))
        push(actors, dict(actor_net_guid=300, channel_index=6, time_ms=5, packet_id=1,
                          event="open", class_path=BODY), case.get("actor"))
        push(net, dict(net_guid=304, path="InventoryComponent", outer_net_guid=300))
        t, n = case.get("time", 1300), case.get("value", 2)
        inv = case.get("inventory", 2)
        for _ in range(case.get("repeats", 1)):
            push(data, field_row(actor_net_guid=300, channel_index=6, time_ms=t, packet_id=3, group_path=BODY,
                                 field_name=COUNTER, handle=51, compatible_checksum=1094152307, bit_count=32,
                                 raw_bits=struct.pack("<i", n)), case.get("row"))
        if inv is not None:
            push(data, respawn(t, inv, 4, actor_net_guid=300, object_net_guid=304, channel_index=6, handle=24))
    write_checkpoint_declarations(src, groups, fields)
    write_rows(src / "checkpoint_actors.parquet", actors)
    write_rows(src / "checkpoint_net_guids.parquet", net)
    write_rows(src / "checkpoint_fields.parquet", data, CHECKPOINT_FIELD_SCHEMA, row_group_size=2)
    return src


def rows(out, name):
    return list(map(json.loads, (out / f"{name}.ndjson").read_bytes().splitlines()))


class CounterTests(TempDirTestCase):
    def read(self, *cases, code=0, bad=None):
        root = self.tmp()
        src, out = checkpoint(life_fixture(root, bad), *cases), root / "out"
        rewrite_parquet(src / "checkpoint_fields.parquet", "field_name", "group_path")
        status, stdout, stderr = run_cli(tool.main, "--export-dir", src, "--out-dir", out)
        self.assertEqual((status, stderr), (code, ""))
        doc = json.loads((out / "receipt.json").read_bytes())
        self.assertEqual(list(map(json.loads, stdout.splitlines())), [doc["counts"], doc["rejection_reasons"]])
        self.assertEqual(set(doc["counts"]), set(tool.COUNTS))
        self.assertEqual(set(doc["input_sha256_before"]), set(tool.INPUTS))
        self.assertEqual(doc["input_sha256_before"], doc["input_sha256_after"])
        self.assertEqual(doc["source_sha256"], expected_source_hashes(tool.__file__))
        for name in tool.OUTPUTS:
            file = out / f"{name}.ndjson"
            data = file.read_bytes()
            self.assertEqual(doc["output_sha256"][file.name], hashlib.sha256(data).hexdigest())
            self.assertEqual(len(data.splitlines()), doc["counts"][name])
            self.assertNotIn(b"raw_bits", data)
            self.assertNotIn(b"private", data)
        self.assertEqual(doc["counts"]["rejected"], sum(doc["rejection_reasons"].values()))
        return out, doc["counts"]

    def test_independent_property_type_and_build_slots(self):
        from check_checksum_types import compatible_checksum

        self.assertEqual(compatible_checksum(COUNTER, "int32"), 1094152307)
        for version, expected in (("11.06", 58), ("11.11", 58), ("12.00", 60), ("12.03", 60),
                                  ("12.04", 51), ("12.11", 51), ("13.11", 51), ("china-13.11", 51)):
            self.assertEqual(tool._handle(PREFIX + version), expected)
        with self.assertRaises(ValueError):
            tool._handle(PREFIX + "13.12")

    def test_counter_matches_the_prior_calls_when_inventory_has_not_advanced(self):
        out, counts = self.read({}, {"inventory": 1}, {"row": {"value_i64": 2}})
        resets = rows(out, "resets")
        snapshots = rows(out, "snapshots")
        self.assertEqual([r["time_ms"] for r in resets], [500, 1000])
        self.assertEqual([r["physical_row_ordinal"] for r in snapshots], [0, 2, 4])
        self.assertEqual([r["actor_open_ordinal"] for r in snapshots], [0, 1, 2])
        self.assertEqual([r["inventory_row_ordinal"] for r in snapshots], [1, 3, 5])
        self.assertEqual([r["inventory_agrees"] for r in snapshots], [True, False, True])
        for item in snapshots:
            self.assertEqual((item["main_reset_count"], item["value"], item["preceding_reset_ms"]), (2, 2, 1000))
            self.assertEqual(item["preceding_reset"], resets[1]["first_row_ordinal"])
        self.assertEqual((counts["reset_matches"], counts["inventory_disagreements"], counts["typed_snapshots"]),
                         (3, 1, 1))

    def test_reset_ties_are_unknown_and_missing_inventory_is_independent(self):
        out, counts = self.read({"time": 1000}, {"inventory": None}, {"time": 600, "value": 9, "inventory": 9})
        tie, absent, disagree = rows(out, "snapshots")
        self.assertIsNone(tie["reset_agrees"])
        self.assertIsNone(tie["preceding_reset"])
        self.assertIs(tie["inventory_agrees"], True)
        self.assertIs(absent["reset_agrees"], True)
        self.assertIsNone(absent["inventory_value"])
        self.assertIs(disagree["reset_agrees"], False)
        self.assertEqual(disagree["main_reset_count"], 1)
        self.assertEqual((counts["reset_ties"], counts["missing_inventory"], counts["reset_disagreements"]),
                         (1, 1, 1))

    def test_omitted_character_counter_is_distinct_from_a_written_zero(self):
        out, counts = self.read({"time": 250, "value": 0, "inventory": 0}, {"repeats": 0, "inventory": 0})
        first, = rows(out, "snapshots")
        self.assertEqual(first["value"], 0)
        self.assertIsNone(first["preceding_reset"])
        self.assertEqual((counts["inventory_without_character"], counts["unpaired_zero_inventory"]), (1, 1))

    def test_missing_or_changed_declarations_cannot_borrow_from_repeated_checkpoint_ids(self):
        for case in ({"declaration": {"path_name_index": 9}}, {"declaration": {"compatible_checksum": 1}},
                     {"declaration": {"rendered_name": "Other"}}, {"group": {"declared_slots": 51}},
                     {"row": {"channel_index": 8}}, {"row": {"object_net_guid": 304}},
                     {"row": {"actor_net_guid": 301}}, {"row": {"field_name": "Other", "compatible_checksum": 1}}):
            with self.subTest(case=case):
                out, _ = self.read({}, case, {}, code=1)
                self.assertEqual([r["checkpoint_index"] for r in rows(out, "snapshots")], [1, 3])

    def test_duplicate_writes_reject_both_without_guessing_a_winner(self):
        out, counts = self.read({"repeats": 2}, code=1)
        self.assertEqual(rows(out, "snapshots"), [])
        self.assertEqual((counts["rejected"], counts["rejections"]), (2, 2))

    def test_counter_width_sign_and_optional_projection_must_all_agree(self):
        changes = [{"row": {key: value}} for key, value in
                   (("raw_bits", b"a"), ("bit_count", 31), ("value_i64", 3), ("value_bool", False), ("value_f64", 2.))]
        out, counts = self.read({"value": -1}, *changes, code=1)
        self.assertEqual(counts["rejected"], 6)
        self.assertEqual(rows(out, "snapshots"), [])

    def test_bad_reset_suppresses_comparisons_without_hiding_checkpoint_values(self):
        out, counts = self.read({}, bad="reset", code=1)
        item, = rows(out, "snapshots")
        self.assertIsNone(item["main_reset_count"])
        self.assertIsNone(item["reset_agrees"])
        self.assertIs(item["inventory_agrees"], True)
        self.assertEqual(counts["invalid_history"], 1)


if __name__ == "__main__":
    unittest.main()
