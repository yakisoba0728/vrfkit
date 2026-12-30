"""Checkpoint scope, dictionary values, raw signatures and contradictory metadata."""

from __future__ import annotations

import json
import struct
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory

import pyarrow as pa
import pyarrow.parquet as pq

from tests.stdlib.patch_fixture import catalog, document, groups
from vrfkit_tools.core.errors import InvalidInput
from vrfkit_tools.ops import compare_patch


class Checkpoints(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(TemporaryDirectory())).resolve()
        self.catalog = catalog()
        self.before, self.after = self.root / "baseline", self.root / "candidate"
        for directory in (self.before, self.after):
            directory.mkdir()
            manifest = document()
            manifest["net_field_export_groups"] = []
            del manifest["checkpoint_export_groups"]
            (directory / "manifest.json").write_text(json.dumps(manifest), encoding="utf-8")
            self.tables(directory, [groups()])

    def tables(self, directory, snapshots, mutate=None):
        parents, members = [], []
        for cp, current in enumerate(snapshots):
            for ordinal, group in enumerate(current):
                coord = {"checkpoint_index": cp, "checkpoint_id": "example", "path_name_index": ordinal}
                parents.append(dict(coord, group_path=group["path"], ordinal=ordinal, declared_slots=8))
                for row in group["fields"]:
                    members.append(
                        dict(
                            coord,
                            group_ordinal=ordinal,
                            handle=row["handle"],
                            slot=row["handle"],
                            rendered_name=row["name"],
                            compatible_checksum=row["compatible_checksum"],
                        )
                    )
        if mutate is not None:
            mutate(parents, members)
        for key, rows in (("groups", parents), ("fields", members)):
            pq.write_table(
                pa.Table.from_pylist(rows), directory / f"checkpoint_export_{key}.parquet", row_group_size=1
            )

    def report(self):
        return compare_patch(self.before, self.after, catalog=self.catalog)

    def test_repeated_members_with_different_declared_bounds_are_checked(self):
        def shrink(parents, members):
            parents[len(groups())]["declared_slots"] = members[0]["handle"]

        self.tables(self.after, [groups(), groups()], shrink)
        self.assertIn("invalid_slot", self.report()["target"]["issues"])

    def test_disjoint_snapshots_are_not_joined_for_readiness(self):
        self.assertEqual(self.report()["routes"]["motion"]["verdict"], "READY")
        self.tables(self.after, [[g] for g in groups()])
        result = self.report()
        self.assertFalse(result["changes"])
        self.assertEqual(result["routes"]["motion"]["witnesses"], [])
        self.assertIn("witness_coverage_changed", result["routes"]["motion"]["reasons"])

    def test_slot_or_ordinal_disagreement(self):
        for change, reason in (
            ({"slot": 6}, "invalid_slot"),
            ({"path_name_index": 1}, "checkpoint_index_conflict"),
        ):
            self.tables(self.after, [groups()], lambda _, f, change=change: f[0].update(change))
            result = self.report()
            self.assertIn(reason, result["target"]["issues"])
            self.assertEqual(result["routes"]["motion"]["verdict"], "HOLD")
        self.tables(self.after, [groups()], lambda _, f: f[0].update(checkpoint_index=8))
        with self.assertRaises(InvalidInput):
            self.report()

    def test_absent_slot_differs_from_a_null_or_conflicting_repeat(self):
        path = self.after / "checkpoint_export_fields.parquet"
        table = pq.read_table(path)
        pq.write_table(table.drop(["slot"]), path)
        self.assertNotIn("invalid_slot", self.report()["target"]["issues"])
        for slot in (None, 7):
            self.tables(self.after, [groups(), groups()], lambda _, rows, slot=slot: rows[-1].update(slot=slot))
            self.assertIn("invalid_slot", self.report()["target"]["issues"])

    def test_missing_companion_or_duplicate_member(self):
        (self.after / "checkpoint_export_groups.parquet").unlink()
        result = self.report()
        self.assertFalse(result["changes"])
        self.assertIn("incomplete_checkpoint_pair", result["target"]["issues"])
        self.tables(self.after, [groups()], lambda _, f: f.append(f[0]))
        self.assertIn("duplicate_handle", self.report()["target"]["issues"])

    def test_dictionary_fields_and_dynamic_classes(self):
        sample = {
            "group_path": "Arguments",
            "field_name": "flag",
            "handle": 2,
            "compatible_checksum": 5,
            "bit_count": 2,
            "raw_bits": b"\x01",
            "value_bool": None,
            "value_str": None,
            "value_i64": None,
            "value_f64": None,
        }
        raw = pa.Table.from_pylist(
            [
                sample,
                dict(sample, field_name="Other", value_i64=2),
                dict(sample, field_name=None, compatible_checksum=None),
            ]
        )
        raw = raw.set_column(1, "field_name", raw["field_name"].dictionary_encode())
        pq.write_table(raw, self.after / "fields.parquet", row_group_size=1)
        actors = [
            {"class_path": "CANARY" + str(guid), "actor_net_guid": guid, "event": key}
            for guid, key in ((1, "open"), (2, "close"), (4, "open"))
        ]
        pq.write_table(pa.Table.from_pylist(actors), self.after / "actors.parquet")
        result = self.report()
        self.assertEqual(len(result["discoveries"]), 1)
        self.assertNotIn("CANARY", json.dumps(result))
        self.assertEqual(
            result["enum_codes"],
            [{"checksum": 5, "code": 1, "new_to_sample": True, "outside_observed": True}],
        )
        self.assertEqual({r["kind"] for r in result["new_unparsed"]}, {"raw_candidate", "unnamed"})
        self.assertIn("unseen_enum_code", result["routes"]["motion"]["reasons"])
        self.assertIn("new_raw_signature", result["routes"]["motion"]["reasons"])

    def test_bookmarks_never_attest_to_container_framing(self):
        payload = struct.pack("<II", 12, 37) + b"-".join(b"0" * n for n in (8, 4, 4, 4, 12)) + b"\0"
        group = b"EReplayEventGroup::Bookmark\0"
        payload += struct.pack("<I", len(group)) + group + struct.pack("<f", 2.5)
        row = {
            "group": "bookmark",
            "metadata": "",
            "time1": 2500,
            "time2": 2500,
            "raw_payload": payload,
            "payload_size": len(payload),
        }
        file = self.after / "events.parquet"
        pq.write_table(pa.Table.from_pylist([row]), file)
        result = self.report()
        self.assertEqual(result["target"]["bookmarks"], 1)
        self.assertEqual(result["routes"]["bookmarks"]["reasons"], ["verify_container_framing"])
        pq.write_table(pa.Table.from_pylist([dict(row, time1=4500, time2=4500)]), file)
        self.assertIn("bookmark_layout", self.report()["target"]["issues"])

    def test_repeated_raw_signatures_keep_every_distinct_code_and_nullable_identity(self):
        row = dict(group_path="Arguments", field_name="flag", handle=2, compatible_checksum=5,
                   bit_count=2, raw_bits=b"\x01", value_bool=None, value_i64=None,
                   value_str=None, value_f64=None)
        rows = [row] * 150 + [
            dict(row, raw_bits=b"\x02"),
            dict(row, handle=3),
            dict(row, field_name=None, compatible_checksum=None),
            dict(row, field_name="__vrfkit_unknown", value_i64=1),
        ]
        table = pa.Table.from_pylist(rows)
        for name in ("group_path", "field_name"):
            table = table.set_column(table.schema.get_field_index(name), name, table[name].dictionary_encode())
        pq.write_table(table, self.after / "fields.parquet", row_group_size=80)
        result = self.report()
        self.assertEqual([item["code"] for item in result["enum_codes"]], [1, 2])
        self.assertCountEqual(
            [(item["kind"], item["handle"]) for item in result["new_unparsed"]],
            [("raw_candidate", 2), ("raw_candidate", 3), ("unnamed", 2), ("preserved", 2)],
        )

    def test_physical_scope_rejects_unmeasured_codes_even_when_globally_known(self):
        from tests.stdlib.patch_fixture import group
        from tests.stdlib.test_requirements import CompanionContractTests
        from vrfkit_tools.core.catalog import load_catalog

        spec = CompanionContractTests.contract()
        for row in spec["routes"]:
            row["groups"][0]["slots"] = 8
        self.catalog = load_catalog(spec)
        owner = "/Script/Example.Player"
        live = [group(owner, (1, "flag", 5)) | {"declared_slots": 8}]
        baseline = document() | {"net_field_export_groups": live}
        for folder in (self.before, self.after):
            (folder / "manifest.json").write_text(json.dumps(baseline), encoding="utf-8")
            self.tables(folder, [live])
        row = {
            "group_path": owner,
            "field_name": "flag",
            "handle": 1,
            "compatible_checksum": 5,
            "bit_count": 2,
            "raw_bits": bytes([3]),
            "value_bool": None,
            "value_i64": 3,
            "value_str": None,
            "value_f64": None,
        }
        for update, saved in (({}, "READY"), ({"bit_count": 3}, "HOLD"), ({"value_i64": 0}, "HOLD")):
            pq.write_table(pa.Table.from_pylist([row]), self.after / "fields.parquet")
            # One contradictory observation must survive reduction of a repeated signature.
            pq.write_table(pa.Table.from_pylist([row] * 80 + [row | update]), self.after / "checkpoint_fields.parquet")
            data = self.report()
            self.assertEqual(data["routes"]["probe_checkpoint"]["verdict"], saved)
            self.assertEqual(data["routes"]["probe_main"]["reasons"], ["route_code_outside_domain"])
