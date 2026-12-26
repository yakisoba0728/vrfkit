"""Guards for the CombatReport comparison, a regression gate docs/USAGE.md
lists: its verdict must reach the exit code, and comparing nothing is no
match."""
import collections
import io
import unittest
from pathlib import Path
from unittest import mock

import pyarrow as pa
import pyarrow.parquet as pq

import support  # puts tools/ on sys.path

import compare_combat_report as guard
from test_to_valplay_bundle import write_export

SHAPE = "Rounds[].Reports[].Interactions[].DamageDealt"


def counters(pairs):
    return collections.defaultdict(collections.Counter,
                                   {s: collections.Counter(c) for s, c in pairs})


class CompareTests(unittest.TestCase):
    def test_default_scope_and_three_decimal_precision_are_part_of_the_gate(self):
        root = "Rounds[].Reports[].Interactions[]."
        direct = {"DamageDealt", "HitsDealt", "DamageReceived", "HitsReceived", "DidKill", "AssistType"}
        regional = {f"{side}Interactions[].Regions[].{leaf}" for side in ("Dealt", "Received")
                    for leaf in ("Damage", "Hits")}
        self.assertEqual(guard.INTERESTING, {root + suffix for suffix in direct | regional})
        self.assertEqual(guard.norm(12.3454, SHAPE), 12.345)
        self.assertEqual(guard.norm(12.3456, SHAPE), 12.346)

    def test_the_multisets_decide_the_verdict(self):
        for label, ours, theirs, expected in (
                ("identical", {35: 2, 40: 1}, {35: 2, 40: 1}, True),
                ("a differing count", {35: 2}, {35: 1}, False),
                ("absent on both sides", None, None, True),
                ("present on one side only", {35: 1}, None, False)):
            with self.subTest(label):
                sides = (counters([] if side is None else [(SHAPE, side)])
                         for side in (ours, theirs))
                _rows, ok, _ = guard.compare(*sides, {SHAPE})
                self.assertIs(bool(ok), expected)


class VacuousMatchTests(unittest.TestCase):
    """Empty counters satisfy `a == b`, so a replay carrying none of the
    shapes must not read as a match, and the `absent both sides` arm must be
    reached before the equality test."""

    def test_nothing_to_compare_is_counted_as_nothing_compared(self):
        self.assertEqual(guard.compare(counters([]), counters([]), {SHAPE})[2], 0)

    def test_a_shape_on_either_side_counts_as_compared(self):
        one = counters([(SHAPE, {35: 1})])
        self.assertEqual(guard.compare(one, counters([]), {SHAPE})[2], 1)
        self.assertEqual(guard.compare(counters([]), one, {SHAPE})[2], 1)

    def test_the_absent_on_both_sides_verdict_comes_before_equality(self):
        rows, _ok, _checked = guard.compare(counters([]), counters([]), {SHAPE})
        self.assertIn("absent both sides", " ".join(rows))
        self.assertNotIn("MATCH", " ".join(rows))


class ExitCodeTests(unittest.TestCase):
    """The verdict must reach the caller as the exit code."""

    def test_each_outcome_has_its_exit_code(self):
        both = [(SHAPE, {35: 2})]
        other = "Rounds[].Reports[].Interactions[].DidKill"
        for label, ours, theirs, shapes, expected in (
                ("matching data", both, both, {SHAPE}, 0),
                ("differing data", both, [(SHAPE, {35: 1})], {SHAPE}, 1),
                ("nothing compared", [], [], {SHAPE}, 2),
                # A matching shape must not carry the run past one nobody compared.
                ("one shape missing from both sides", both, both, {SHAPE, other}, 2),
                ("a disagreement outranks a missing shape", both, [(SHAPE, {35: 1})],
                 {SHAPE, other}, 1)):
            with self.subTest(label):
                self.assertEqual(guard.main(counters(ours), counters(theirs), shapes), expected)


class InputTests(unittest.TestCase):
    def test_a_missing_reference_exits_2_and_says_where_it_looked(self):
        missing = Path(__file__).with_name("no-such-reference.ndjson")
        with mock.patch("sys.stderr", new_callable=io.StringIO) as err:
            code = guard.main(argv=["--reference", str(missing), "--ours", str(missing)])
        self.assertEqual(code, 2)
        self.assertIn(str(missing), err.getvalue())

    def test_the_default_reference_is_not_the_valplay_bundle(self):
        self.assertNotIn("valplay", guard.DEFAULT_REFERENCE.lower())
        self.assertIn("csharp-reference", guard.DEFAULT_REFERENCE)


class DeclaredLayoutTests(support.TempDirTestCase):
    def test_shifted_handles_use_the_export_declarations(self):
        group = "/Game/Test.CombatReportComponent_C"
        prefix = "Rounds[0].Reports[0].Interactions[0]."
        fields = [
            {"group_path": group, "field_name": prefix + "HitsDealt", "handle": 200,
             "value_i64": 7},
            {"group_path": group, "field_name": prefix +
             "DealtInteractions[0].RegionalDamageInteractions[0].Hits", "handle": 47,
             "value_i64": 3},
            {"group_path": group, "field_name": prefix +
             "DealtInteractions[0].RegionalDamageInteractions[0].Damage", "handle": 48,
             "value_f64": 120.0},
        ]
        manifest = {"net_field_export_groups": [{"path": group, "fields": [
            {"handle": 200, "name": "HitsDealt"},
            {"handle": 47, "name": "Hits"},
            {"handle": 48, "name": "Damage"},
        ]}]}
        export = write_export(self.tmp() / "export", fields, manifest=manifest)
        ours = guard.load_ours(export / "fields.parquet")
        self.assertEqual(ours["Rounds[].Reports[].Interactions[].HitsDealt"], {7: 1})
        regional = "Rounds[].Reports[].Interactions[].DealtInteractions[].Regions[]."
        self.assertEqual(ours[regional + "Hits"], {3: 1})
        self.assertEqual(ours[regional + "Damage"], {120.0: 1})

    def test_incomplete_columns_do_not_pass_as_an_empty_comparison(self):
        path = self.tmp() / "fields.parquet"
        pq.write_table(pa.table({"field_name": ["Other"], "group_path": ["Other"]}), path)
        with self.assertRaises((KeyError, pa.ArrowInvalid)):
            guard.load_ours(path)

    def test_dictionary_columns_match_plain_strings(self):
        group = "/Game/Test.CombatReportComponent_C"
        prefix = "Rounds[0].Reports[0].Interactions[0]."
        fields = [
            {"group_path": group, "field_name": prefix + "DamageDealt", "handle": 18,
             "value_i64": 35},
            {"group_path": group, "field_name": prefix + "DidKill", "handle": 22,
             "value_bool": True},
            {"group_path": group, "field_name": None, "handle": 18, "value_i64": 99},
            {"group_path": None, "field_name": prefix + "DamageDealt", "handle": 18,
             "value_i64": 99},
            {"group_path": "Other", "field_name": prefix + "DamageDealt", "handle": 18,
             "value_i64": 99},
        ]
        export = write_export(self.tmp() / "export", fields)
        path = export / "fields.parquet"
        expected = guard.load_ours(path)
        support.rewrite_parquet(path, "group_path", "field_name", "value_str", row_group_size=2)
        self.assertEqual(guard.load_ours(path), expected)
        self.assertEqual(expected["Rounds[].Reports[].Interactions[].DamageDealt"], {35: 1})
        self.assertEqual(expected["Rounds[].Reports[].Interactions[].DidKill"], {1: 1})


class ReferenceInputTests(support.TempDirTestCase):
    VALID = '{"CombatReportComponent":1,"payload":{"Rounds":[{"Reports":[{"Interactions":[{"DamageDealt":35.0}]}]}]}}'

    def damage_export(self):
        return write_export(self.tmp() / "export", [{
            "group_path": "/Game/Test.CombatReportComponent_C",
            "field_name": "Rounds[0].Reports[0].Interactions[0].DamageDealt",
            "handle": 18, "value_i64": 35}])

    def test_reference_input_errors_and_tolerances(self):
        export = self.damage_export()
        valid = self.VALID
        bracket = '{"CombatReportComponent":1,"payload":{"Rounds":[{"Reports[0]":{"Interactions[0]":{"DamageDealt":35.0}}}]}}'
        deep = '{"CombatReportComponent":1,"payload":{"Rounds":' + "[" * 2000 + "35.0" + "]" * 2000 + "}}"
        cases = [
            ("valid, missing manifest keys", valid, 0),
            ("utf-8 bom", "\ufeff" + valid, 0),
            ("missing leaf key", valid + "\n" + valid.replace('"DamageDealt":35.0', '"Unrelated":35.0'), 0),
            ("null leaf", valid + "\n" + valid.replace("35.0", "null"), 0),
            ("bracket key", bracket, 2),
            ("wrong rounds shape", valid + '\n{"CombatReportComponent":1,"payload":{"Rounds":{}}}', 2),
            ("duplicate key", valid.replace("35.0", '1,"DamageDealt":35.0'), 2),
            *((f"nonfinite {t}", valid.replace("35.0", t), 2)
              for t in ("NaN", "Infinity", "1e309")),
            ("deep nesting in flatten", deep, 2),
            ("deep nesting in decoder", valid.replace("35.0", support.DEEP_JSON), 2),
            ("undecoded RPC", valid + '\n{"CombatReportComponent":1,"payload":null}', 0),
            ("invalid payload", valid + '\n{"CombatReportComponent":1,"payload":[]}', 2),
        ]
        for label, text, expected in cases:
            with self.subTest(label=label):
                reference = self.tmp() / "reference.ndjson"
                reference.write_text(text + "\n", encoding="utf-8")
                code, _, error = support.run_cli(
                    lambda args: guard.main(argv=args, interesting={SHAPE}),
                    "--reference", reference, "--ours", export / "fields.parquet")
                self.assertEqual(code, expected)
                if expected:
                    self.assertIn("FAILED:", error)

    def test_malformed_our_rows_cannot_supply_a_match(self):
        ref = self.tmp() / "reference.ndjson"
        ref.write_text(self.VALID + "\n", encoding="utf-8")
        export = self.damage_export()
        path = export / "fields.parquet"
        table = support.read_parquet(path)
        for column, bad in (
            ("handle", 18.0), ("value_f64", 200.0), ("value_i64", 35.0),
            *(("field_name", table["field_name"][0].as_py().replace("[0]", f"[{index}]", 1))
              for index in ("", "-1", "x", "00", "4096")),
        ):
            with self.subTest(column=column, bad=bad):
                pq.write_table(table.set_column(table.schema.get_field_index(column), column,
                                                pa.array([bad])), path)
                code, _, error = support.run_cli(
                    lambda args: guard.main(argv=args, interesting={SHAPE}), "--reference", ref, "--ours", path)
                self.assertEqual(code, 2)
                self.assertIn("FAILED:", error)

    def test_a_marker_in_an_unrelated_record_is_not_combat_report_evidence(self):
        ref = self.tmp() / "reference.ndjson"
        for extra in ('"type":"rpc_received",', '"export_group_path":"Other",'):
            with self.subTest(extra=extra):
                ref.write_text(self.VALID.replace("{", "{" + extra, 1), encoding="utf-8")
                self.assertEqual(guard.load_cs(ref), {})

    def test_broken_manifest_cannot_select_legacy_handles(self):
        export = self.damage_export()
        path = export / "manifest.json"
        path.unlink()
        path.mkdir()
        with self.assertRaises((OSError, ValueError)):
            guard.load_ours(export / "fields.parquet")

    def test_an_invalid_additional_leaf_is_not_silently_skipped(self):
        ref = self.tmp() / "reference.ndjson"
        export = self.damage_export()
        for value in ("{}", "[35.0]", "true"):
            with self.subTest(value=value):
                ref.write_text(self.VALID + "\n" + self.VALID.replace("35.0", value), encoding="utf-8")
                code, _, error = support.run_cli(
                    lambda args: guard.main(argv=args, interesting={SHAPE}), "--reference", ref,
                    "--ours", export / "fields.parquet")
                self.assertEqual(code, 2)
                self.assertIn("FAILED:", error)

    def test_legacy_missing_manifest_and_present_malformed_manifest(self):
        root = write_export(self.tmp() / "export", [])
        manifest = root / "manifest.json"
        manifest.unlink()
        self.assertEqual(guard.load_ours(root / "fields.parquet"), {})
        for data in ('{"x":0,"x":1}', '[]', '{"net_field_export_groups":false}'):
            manifest.write_text(data, encoding="utf-8")
            with self.assertRaises(ValueError):
                guard.load_ours(root / "fields.parquet")

    def test_denied_manifest_is_refused_instead_of_using_legacy_handles(self):
        export = self.damage_export()
        manifest = export / "manifest.json"
        reference = self.tmp() / "reference.ndjson"
        reference.write_text(self.VALID + "\n", encoding="utf-8")
        with support.denied_stat(manifest):
            code, stdout, stderr = support.run_cli(
                lambda args: guard.main(argv=args, interesting={SHAPE}),
                "--reference", reference, "--ours", export / "fields.parquet")
        self.assertEqual((code, stdout), (2, ""))
        self.assertIn("FAILED:", stderr)
