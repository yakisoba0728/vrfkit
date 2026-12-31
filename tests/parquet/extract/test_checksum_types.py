"""Independent property signatures, scoped carriers and measured mismatch controls."""
from __future__ import annotations

import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import pyarrow as pa
import pyarrow.parquet as pq

from tests.support.catalog import CLASS, GENERATED, contract, signature
from tests.support.evidence import export, write
from tests.support.match import declarations, snapshot
from vrfkit_tools.parquet import _catalog, check_checksum_types as audit
from vrfkit_tools.parquet.export_scan import join_checkpoint_declarations, read_checkpoint_declarations
from vrfkit_tools.wire import InputError


def resolver(entries, *, checksums=None):
    return audit.Resolver({(CLASS, k): v for k, v in entries.items()}, {}, {}, checksums or {}, {}, ())


class PropertyIds(unittest.TestCase):
    def test_catalog_lookup_order(self):
        with patch.object(_catalog, "load", return_value=_catalog.parse(json.dumps(contract()))):
            rules = audit.Resolver.from_repo()
        for args, wanted in [
            ((CLASS, "bReady", 1, 555), ("Bool", "name")),
            ((CLASS, "Count", 3, 555), ("Int32", "name")),
            ((CLASS, "Ready", 3, 555), ("Bool", "b-prefix")),
            (("Alias", "Ready", 0, 555), ("Bool", "alias b-prefix")),
            (("Alias", "222", 3, 555), ("Bool", "alias handle")),
            ((CLASS, None, 3, None), ("Bool", "handle")),
            ((CLASS, "Wrong", 3, None), (None, None)),
            ((CLASS, "Alt", 3, 555), ("Int32", "scoped")),
            ((CLASS, "Owner", 3, 555), ("ObjectNetGuid", "engine reference")),
            ((CLASS, "Wrong", 3, 555), ("Bool", "checksum table")),
        ]:
            self.assertEqual(rules.resolve(*args), wanted)

    def test_indexed_enums_and_spelling_widths(self):
        crc = signature(GENERATED, "ETest", parent=123, width=3)
        term = audit.EnumSignature("Flags_1", "ETest", 3, 123, crc, True)
        self.assertEqual(term.classify(GENERATED, crc), "accepted")
        self.assertEqual(term.classify("Flags_1", crc), "refused")
        self.assertEqual(term.classify("Other", crc), "refused")
        self.assertEqual(term.classify(GENERATED, crc + 1), "unmatched")
        self.assertEqual(term.classify("Other", crc + 1), "unrelated")
        self.assertEqual(term.classify("Other", crc + 1, expected_slot=True), "unmatched")
        self.assertEqual(audit.spec_for("VectorNetQuantize {scale:10}").expected, ("FVector_NetQuantize10",))
        self.assertEqual(audit.spec_for("SerializedInt {max:65536}").expected, ("uint16",))
        self.assertFalse(audit.spec_for("SerializedInt { max: 16 }").expected)
        with self.assertRaises(InputError):
            audit.canonical_type("VectorNetQuantize {scale:1,scale:10}")

    def test_object_arrays_and_strict_untestable_values(self):
        checker = audit.Checker(audit.Seeds(), ("AActor*",))
        self.assertEqual(checker.classify("Int32", "Number", signature("Number", "int32", index=15)).hit.static_index, 15)
        self.assertIsNone(checker.classify("Int32", "Number", signature("Number", "int32", index=16)).hit)
        self.assertEqual(checker.classify("ObjectNetGuid", "Owner", signature("Owner", "AActor*")).verdict, "match")
        self.assertEqual(checker.classify("Bool", "Ready", signature("Ready", "float")).verdict, "mismatch")
        self.assertEqual(checker.classify("Bool", "Ready", signature("Ready", "uint8")).verdict, "match")
        for name, crc in (("999", 1), ("\u00fc", 1), ("Ready", 0)):
            self.assertEqual(checker.classify("Bool", name, crc).verdict, "untestable")
        trials = checker.trials
        checker.classify("Bool", "Ready", signature("Ready", "uint8"))
        self.assertEqual(checker.trials, trials)

    def test_sibling_ambiguity_controls(self):
        seeds = audit.SiblingSeeds(audit.spelling_universe())
        parent = signature("Record", "FRecord")

        def agree(*pairs):
            return seeds.establish((name, signature(name, cpp, parent=parent), (cpp,)) for name, cpp in pairs)

        first = ("A", "uint32")
        self.assertIn(parent, agree(first, ("B", "uint32")).refused)
        self.assertIn(parent, agree(first, ("AA", "int32")).refused)
        self.assertIn(parent, agree(first, ("Longer", "float")).established)
        self.assertNotIn(parent, agree(first, first).established)
        self.assertEqual(seeds.stats["established"], 1)


class DeclarationAudit(unittest.TestCase):
    def setUp(self):
        work = TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.base = Path(work.name)
        self.root = self.base / "source"
        self.labels = {"249": "VectorDouble", "Translation": "VectorDouble", "Scale3D": "VectorDouble"}
        self.groups = {CLASS: {0: ("249", 747197698), 1: ("Translation", 2235276067), 2: ("Scale3D", 2983776962)}}
        self.saved = snapshot(self.groups, [], [])
        self.rules = resolver(self.labels, checksums={747197698: "VectorDouble"})

    def make(self):
        return export(self.root, manifest=declarations(self.groups), **self.saved)

    def test_flattened_rotation_exception_requires_all_keys(self):
        report = audit.check(self.make(), resolver=self.rules, require_complete=True)
        self.assertEqual(report.status, 0)
        self.assertEqual(report.report.by_verdict, {"match": 2, "mismatch": 1})
        self.assertEqual(report.report.chain_rederived["re-derived"], 1)
        self.assertEqual(report.document["tested_identities"], 3)
        self.assertEqual(report.declarations["checkpoint declarations"], 3)
        self.assertEqual(report.document["checksum_table_mismatches"][0]["reproduces"], "FQuat")
        self.assertTrue(report.document["checksum_table_mismatches"][0]["expected"])
        self.assertEqual([entry["state"] for entry in report.document["expected_items"]], ["matched", "not applicable"])
        self.assertEqual(audit.check(self.root, resolver=resolver({"249": "Float"})).status, 1)
        self.assertEqual(audit.check(self.root, resolver=resolver({"Translation": "VectorDouble"})).reason,
                         "stale expected difference")

    def test_smoke_rotation_requires_the_scoped_argument_and_named_parent(self):
        smoke = CLASS + ":MulticastAddSmokeScreenPoint"
        anchor = CLASS + ":MulticastAddAnchor"
        parent = signature("ValveSetTransform", "FTransform")
        rotation = signature("Rotation", "FQuat", parent=parent)
        self.assertEqual(rotation, 177696787)
        slots = {0: ("249", rotation), 1: ("Translation", 2794273677), 2: ("Scale3D", 1639439377)}
        self.groups = {smoke: slots, anchor: slots}
        self.saved = snapshot(self.groups, [], [])
        rules = resolver({}, checksums={slots[i][1]: "VectorDouble" for i in (1, 2)})
        rules.scoped["249", smoke, rotation] = "VectorDouble"
        report = audit.check(self.make(), resolver=rules, require_complete=True)
        self.assertEqual(report.status, 0)
        self.assertEqual(report.report.by_verdict, {"match": 4, "mismatch": 1})
        self.assertEqual(report.report.mismatches[0]["seed"], "ValveSetTransform:FTransform")
        self.assertEqual(report.document["expected_items"][-1]["state"], "matched")
        custom = self.base / "empty"
        custom.write_text('{"expected":[]}', encoding="ascii")
        self.assertEqual(audit.check(self.root, resolver=rules, expected=custom).status, 1)
        rules.scoped["249", anchor, rotation] = "VectorDouble"
        self.assertEqual(audit.check(self.root, resolver=rules).status, 1)
        del rules.scoped["249", anchor, rotation]
        rules.scoped["249", smoke, rotation] = "Float"
        self.assertEqual(audit.check(self.root, resolver=rules).status, 1)

    def test_exception_shape_and_duplicate_keys(self):
        path = self.base / "expected"
        one = audit.EXPECTED[0]._asdict()
        path.write_bytes(json.dumps({"expected": [one]}).encode())
        self.assertEqual(audit.check(self.make(), resolver=self.rules, expected=path).status, 0)
        for rows in ([one, one], [dict(one, checksum=True)], [dict(one, extra=3)], [dict(one, parent="Unknown")],
                     [dict(one, reason="")], [dict(one, vrfkit_type="Unknown")]):
            path.write_bytes(json.dumps({"expected": rows}).encode())
            with self.assertRaises(audit.ExpectedListError):
                audit.check(self.root, resolver=self.rules, expected=path)

    def test_sibling_establishment_and_mismatch_witnesses(self):
        parent = signature("Item", "FItem")
        props = [("Total", "int32", "Int32"), ("Longer", "float", "Float"), ("Cost", "int64", "Int32")]
        self.groups = {CLASS: {i: (k, signature(k, typ, parent=parent)) for i, (k, typ, _) in enumerate(props)}}
        self.saved = snapshot(self.groups, [], [])
        rules = resolver({name: typ for name, _, typ in props})
        result = audit.check(self.make(), resolver=rules)
        self.assertEqual(result.status, 1)
        self.assertEqual(result.report.by_verdict, {"match": 2, "mismatch": 1})
        self.assertEqual(result.report.mismatches[0]["detail"], "int64")
        self.assertTrue(result.report.mismatches[0]["seed"].startswith("sibling seed "))
        self.assertEqual(result.report.sibling_seeds[CLASS][0][1], parent)

    def test_unreadable_group_and_orphan_policy(self):
        self.saved["checkpoint_export_fields"][0]["group_ordinal"] = 99
        report = audit.check(self.make(), resolver=self.rules)
        self.assertEqual((report.status, report.document["orphan_checkpoint_fields"]), (0, 1))
        self.assertEqual(audit.check(self.root, resolver=self.rules, require_complete=True).status, 1)
        self.saved["checkpoint_export_fields"][0]["checkpoint_index"] = None
        with self.assertRaises(InputError):
            audit.check(self.make(), resolver=self.rules)
        (self.root / "checkpoint_export_fields.parquet").unlink()
        with self.assertRaises(InputError):
            audit.check(self.root, resolver=self.rules)

    def test_no_duplicate_group_and_correct_ordinal_join(self):
        self.saved["checkpoint_export_groups"] *= 2
        with self.assertRaises(InputError):
            audit.check(self.make(), resolver=self.rules)
        args = self.root / "checkpoint_export_groups.parquet", self.root / "checkpoint_export_fields.parquet"
        groups, fields = read_checkpoint_declarations(*args, path_index=True)
        joined, repeated = join_checkpoint_declarations(groups, fields, allow_repeated=True)
        self.assertEqual((len(joined), repeated), (6, 1))
        self.assertEqual(joined["group_path_index"], joined["path_name_index"])
        write(self.root, "checkpoint_export_groups", self.saved["checkpoint_export_groups"][:1])
        table = pq.read_table(args[1])
        column = table.schema.get_field_index("group_ordinal")
        wide = table.set_column(column, "group_ordinal", pa.array([0, 0, 0], pa.int64()))
        pq.write_table(wide, args[1])
        self.assertEqual(audit.check(self.root, resolver=self.rules).status, 0)
        pq.write_table(wide.set_column(column, "group_ordinal", pa.array([0, 0, 1 << 32])), args[1])
        with self.assertRaises(InputError):
            audit.check(self.root, resolver=self.rules)

    def test_discovery_counts_and_untyped_groups(self):
        self.make()
        export(self.base / ".pending.vrfkit-previous-1-1")
        spare = self.base / "unfinished"
        spare.mkdir()
        write(spare, "events", [])
        report = audit.check(corpus=self.base, resolver=self.rules)
        self.assertEqual((report.skipped, report.unfinished), (1, 1))
        self.assertEqual(audit.check(self.root, resolver=resolver({})).status, 1)
