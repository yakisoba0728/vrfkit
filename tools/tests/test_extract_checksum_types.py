"""Guards for the checksum-table generator.

A different set of replays teaches a different subset of the same
content-addressed table, so byte equality with a fresh render can never hold.
`--check` catches disagreement instead -- a checksum both the file and the
manifests know, mapped two ways -- which is portable: it compares only the
overlap.
"""
import json
import sys
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from support import DEEP_JSON, TOOLS, TempDirTestCase, denied_stat, run_cli
import extract_checksum_types as gen

#: The one multi-field braced type, in the one-line spelling `render` writes.
BYTE_WHOLE = ("FieldType::RepMovement { rotation: RotatorQuantization::ByteComponents, "
              "location: VectorQuantization::RoundWholeNumber }")


def read_with(attribute: str, text: str, reader):
    """`reader()` with the module's `attribute` path pointing at `text`."""
    with tempfile.TemporaryDirectory() as temp:
        path = Path(temp) / "table.rs"
        path.write_text(text, encoding="utf-8")
        with mock.patch.object(gen, attribute, path):
            return reader()


class ReconcileTests(unittest.TestCase):
    def test_a_wider_basis_is_not_staleness(self):
        """Learning more than the file holds is coverage, not drift."""
        verdict = gen.reconcile(
            committed={1: "FieldType::Int32"},
            learned={1: "FieldType::Int32", 2: "FieldType::Float"},
        )
        self.assertEqual(verdict.disagreed, {})
        self.assertEqual(verdict.new, {2: "FieldType::Float"})
        self.assertTrue(verdict.ok)

    def test_a_narrower_basis_is_not_staleness_either(self):
        """One replay cannot teach what seventy-one did. That is not an error."""
        verdict = gen.reconcile(
            committed={1: "FieldType::Int32", 2: "FieldType::Float"},
            learned={1: "FieldType::Int32"},
        )
        self.assertEqual(verdict.disagreed, {})
        self.assertEqual(verdict.unseen, {2: "FieldType::Float"})
        self.assertTrue(verdict.ok)

    def test_a_type_that_changed_is_caught(self):
        """The one thing that is real drift."""
        verdict = gen.reconcile(
            committed={1: "FieldType::Int32"},
            learned={1: "FieldType::Float"},
        )
        self.assertEqual(
            verdict.disagreed, {1: ("FieldType::Int32", "FieldType::Float")})
        self.assertFalse(verdict.ok)

    def test_an_empty_basis_settles_nothing(self):
        verdict = gen.reconcile(committed={1: "FieldType::Int32"}, learned={})
        self.assertTrue(verdict.ok)
        self.assertEqual(verdict.unseen, {1: "FieldType::Int32"})


class MergeTests(unittest.TestCase):
    """Widening must not drop what a narrower basis cannot re-derive."""

    def test_merge_keeps_what_the_basis_did_not_see(self):
        merged = gen.merge({1: "FieldType::Int32"}, {2: "FieldType::Float"})
        self.assertEqual(merged, {1: "FieldType::Int32", 2: "FieldType::Float"})

    def test_merge_refuses_to_overwrite_a_disagreement(self):
        with self.assertRaises(ValueError):
            gen.merge({1: "FieldType::Int32"}, {1: "FieldType::Float"})


class RetypeTests(unittest.TestCase):
    """`--retype`, the one deliberate way to change a committed type: a
    retyped donor (the `EffectID`s, UInt64 -> Int64) teaches a type `merge`
    refuses, and the table must never be fixed by hand."""

    def test_a_named_disagreement_takes_the_learned_type(self):
        merged = gen.merge(
            {1: "FieldType::UInt64", 2: "FieldType::Float"},
            {1: "FieldType::Int64"},
            retype={1},
        )
        self.assertEqual(merged, {1: "FieldType::Int64", 2: "FieldType::Float"})

    def test_an_unnamed_disagreement_is_still_refused(self):
        with self.assertRaises(ValueError):
            gen.merge(
                {1: "FieldType::UInt64", 2: "FieldType::Int32"},
                {1: "FieldType::Int64", 2: "FieldType::UInt32"},
                retype={1},
            )

    def test_a_retype_the_basis_does_not_teach_cannot_delete_the_entry(self):
        with self.assertRaises(ValueError):
            gen.merge({1: "FieldType::UInt64"}, {}, retype={1})

    def test_only_a_real_disagreement_may_be_retyped(self):
        verdict = gen.reconcile(
            committed={1: "FieldType::UInt64", 2: "FieldType::Int32", 3: "FieldType::Float"},
            learned={1: "FieldType::Int64", 2: "FieldType::Int32"},
            conflicts={3: (["FieldType::Double", "FieldType::Float"], ["X"])},
        )
        self.assertEqual(gen.retype_problems(verdict, {1}), [])
        # agrees already / not learned at all / donors conflict: all refused
        for checksum in (2, 4, 3):
            self.assertEqual(len(gen.retype_problems(verdict, {checksum})), 1, checksum)

    def test_retype_is_refused_in_check_mode(self):
        export = TOOLS / "fixtures" / "checksum_export"
        result = subprocess.run(
            [sys.executable, str(Path(gen.__file__)), "--export", str(export),
             "--check", "--retype", "24357661"],
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=30,
        )
        self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
        self.assertIn("--retype", result.stderr)


class ConflictTests(unittest.TestCase):
    """`learn()`'s `conflicts` reach the verdict too: dropping a conflict is
    right for NEW evidence, but a committed type its donors now rule out, or
    no longer settle, must fail `--check` and leave the table on write."""

    def test_a_committed_type_the_evidence_rules_out_is_caught(self):
        verdict = gen.reconcile(
            committed={1: "FieldType::Float"},
            learned={},
            conflicts={1: (["FieldType::Int32", "FieldType::UInt32"], ["Foo"])},
        )
        self.assertIn(1, verdict.contradicted)
        self.assertFalse(verdict.ok)

    def test_a_committed_type_among_conflicting_donors_fails_closed(self):
        """Once donors disagree, no candidate remains safe to publish."""
        verdict = gen.reconcile(
            committed={1: "FieldType::Int32"},
            learned={},
            conflicts={1: (["FieldType::Int32", "FieldType::UInt32"], ["Foo"])},
        )
        self.assertEqual(verdict.contradicted, {})
        self.assertIn(1, verdict.ambiguous)
        self.assertFalse(verdict.ok)

    def test_a_conflict_the_file_never_committed_is_not_a_problem(self):
        """The safety property stays: an unwritten checksum stays unwritten."""
        verdict = gen.reconcile(
            committed={},
            learned={},
            conflicts={1: (["FieldType::Int32", "FieldType::UInt32"], ["Foo"])},
        )
        self.assertTrue(verdict.ok)
        self.assertEqual(verdict.ambiguous, {})

    def test_merge_drops_an_existing_mapping_when_widened_donors_conflict(self):
        """Write mode heals the file by omitting the unsafe checksum."""
        merged = gen.merge(
            {1: "FieldType::Int32", 2: "FieldType::Float"},
            {},
            conflicts={1: (["FieldType::Int32", "FieldType::UInt32"], ["Foo"])},
        )
        self.assertEqual(merged, {2: "FieldType::Float"})


class ParseTests(unittest.TestCase):
    def test_the_committed_table_parses(self):
        committed = gen.load_committed()
        self.assertGreater(len(committed), 300, "expected a populated table")
        for checksum, ftype in committed.items():
            self.assertIsInstance(checksum, int)
            self.assertTrue(ftype.startswith("FieldType::"), ftype)

    def test_the_overlay_table_is_read_in_the_spelling_render_writes(self):
        """A braced type broken over lines with a trailing comma reads as the
        one-line spelling `render` writes, and an escaped key is unescaped."""
        table = (
            "pub static OVERLAY_TABLE: [OverlayEntry; 2] = [\n"
            "    OverlayEntry {\n"
            '        group_path: "/Game/A.A_C",\n'
            '        field_name: "ReplicatedMovement",\n'
            "        field_type: FieldType::RepMovement {\n"
            "            rotation: RotatorQuantization::ByteComponents,\n"
            "            location: VectorQuantization::RoundWholeNumber,\n"
            "        },\n"
            "    },\n"
            '    OverlayEntry { group_path: "/Game/B.B_C", field_name: "Origin", '
            "field_type: FieldType::VectorNetQuantize { scale: 100 } },\n"
            "];\n"
        )
        self.assertEqual(read_with("TABLE_RS", table, gen.load_overlay_table), {
            ("/Game/A.A_C", "ReplicatedMovement"): BYTE_WHOLE,
            ("/Game/B.B_C", "Origin"): "FieldType::VectorNetQuantize { scale: 100 }",
        })
        escaped = table.replace('"/Game/B.B_C"', '"/Game/B\\"B_C"')
        self.assertIn(("/Game/B\"B_C", "Origin"),
                      read_with("TABLE_RS", escaped, gen.load_overlay_table))
        with self.assertRaises(SystemExit):
            read_with("TABLE_RS", table.replace("; 2]", "; 3]"), gen.load_overlay_table)

    def test_every_committed_row_is_read_or_reading_fails(self):
        """A row broken over lines is still read, or --check would skip it and
        the next write drop it; a read short of the declared length fails."""
        head = gen.render({}).split("pub static")[0]
        rows = (
            "    (5, FieldType::Float),\n"
            "    (\n"
            "        6,\n"
            "        FieldType::RepMovement {\n"
            "            rotation: RotatorQuantization::ByteComponents,\n"
            "            location: VectorQuantization::RoundWholeNumber,\n"
            "        },\n"
            "    ),\n"
            "];\n"
        )
        table = f"{head}pub static CHECKSUM_TYPES: [(u32, FieldType); 2] = [\n{rows}"
        self.assertEqual(read_with("OUT_RS", table, gen.load_committed),
                         {5: "FieldType::Float", 6: BYTE_WHOLE})
        with self.assertRaises(SystemExit):
            read_with("OUT_RS", table.replace("; 2]", "; 3]"), gen.load_committed)


class RenderTests(unittest.TestCase):
    def test_a_quantized_type_brings_its_import(self):
        """RepMovement names RotatorQuantization and VectorQuantization, so it
        needs their import -- only then: an unused `use` fails clippy -D
        warnings."""
        self.assertIn(
            "use crate::types::{RotatorQuantization, VectorQuantization};",
            gen.render({1: "FieldType::Int32", 2: BYTE_WHOLE}))
        self.assertNotIn("crate::types", gen.render({1: "FieldType::Int32"}))


class LearnTests(TempDirTestCase):
    def test_only_raw_and_skip_teach_nothing(self):
        """Raw and Skip carry no decode, so they are not donors; a type whose
        name merely contains one of them still is."""
        temp = self.tmp()
        manifest = temp / "manifest.json"
        manifest.write_text(json.dumps({"net_field_export_groups": [
            {"path": "/g", "fields": [
                {"name": name, "compatible_checksum": checksum}
                for checksum, name in enumerate(("raw", "skip", "raw_like"), 1)
            ]},
        ]}), encoding="utf-8")
        resolved, conflicts = gen.learn([manifest], {
            ("/g", "raw"): "FieldType::Raw",
            ("/g", "skip"): "FieldType::Skip",
            ("/g", "raw_like"): "FieldType::RawBits",
        })
        self.assertEqual((resolved, conflicts), ({3: "FieldType::RawBits"}, {}))

    def test_a_scoped_checksum_is_never_learned(self):
        """Scoped types must not become reachable by checksum alone, even when
        an exact table entry shares the checksum."""
        temp = self.tmp()
        manifest = temp / "manifest.json"
        manifest.write_text(json.dumps({"net_field_export_groups": [
            {"path": "/g", "fields": [
                {"name": "Scoped", "compatible_checksum": 7},
                {"name": "Other", "compatible_checksum": 8},
            ]},
        ]}), encoding="utf-8")
        resolved, conflicts = gen.learn([manifest], {
            ("/g", "Scoped"): "FieldType::Bool",
            ("/g", "Other"): "FieldType::Int32",
        }, {7})
        self.assertEqual((resolved, conflicts), ({8: "FieldType::Int32"}, {}))
        self.assertIn(988169428, gen.load_scoped_checksums())


class CliGuardTests(TempDirTestCase):
    def test_missing_manifest_is_a_failure_not_a_successful_skip(self):
        temp = self.tmp()
        export = temp / "missing-export"
        result = subprocess.run(
            [sys.executable, str(Path(gen.__file__)), "--export", str(export),
             "--check"],
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=30,
        )
        self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertNotIn("SKIP:", result.stdout + result.stderr)

    def test_committed_ci_fixture_exercises_the_generator_guard(self):
        export = TOOLS / "fixtures" / "checksum_export"
        result = subprocess.run(
            [sys.executable, str(Path(gen.__file__)), "--export", str(export),
             "--check"],
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=30,
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("OK:", result.stdout)
        self.assertNotIn("SKIP:", result.stdout + result.stderr)
        # Verify the tiny offline smoke fixture independently. CI also checks
        # the union of the pinned public exports with a larger minimum.
        table = gen.load_overlay_table()
        resolved, conflicts = gen.learn([export / "manifest.json"], table)
        overlap = gen.load_committed().keys() & resolved.keys()
        self.assertEqual(overlap, {24357661, 1992268157, 2035145197, 111823753, 1473289183})
        self.assertFalse(overlap & gen.load_scoped_checksums())
        self.assertFalse(conflicts)

    def test_check_refuses_each_unsafe_committed_mapping_despite_a_safe_overlap(self):
        root = self.tmp()
        out = root / "checksum_table.rs"
        table = {("/g", "first"): "FieldType::Int32", ("/g", "other"): "FieldType::Float",
                 ("/g", "safe"): "FieldType::Bool"}
        for selected, committed, scoped, marker in (
                (["first"], "Float", set(), "DISAGREE 7"),
                (["first", "other"], "Int32", set(), "AMBIGUOUS 7"),
                (["first", "other"], "Bool", set(), "RULED OUT 7"),
                (["first"], "Int32", {7}, "scoped or ambiguous")):
            with (self.subTest(case=marker), mock.patch.object(gen, "OUT_RS", out),
                  mock.patch.object(gen, "load_overlay_table", return_value=table),
                  mock.patch.object(gen, "load_scoped_checksums", return_value=scoped)):
                fields = [{"name": name, "compatible_checksum": 7} for name in selected]
                fields.append({"name": "safe", "compatible_checksum": 8})
                (root / "manifest.json").write_text(json.dumps({"net_field_export_groups": [
                    {"path": "/g", "fields": fields}]}), encoding="utf-8")
                out.write_text(gen.render({7: f"FieldType::{committed}", 8: "FieldType::Bool"}), encoding="utf-8")
                before = out.read_bytes()
                code, stdout, stderr = run_cli(gen.main, "--export", root, "--check", prog="extract_checksum_types")
                self.assertEqual(code, 1, stdout + stderr)
                self.assertIn(marker, stdout + stderr)
                self.assertIn("FAILED:", stderr)
                self.assertNotIn("OK:", stdout)
                self.assertEqual(out.read_bytes(), before)

    def test_a_check_requires_real_overlap_and_honors_its_floor(self):
        export = TOOLS / "fixtures" / "checksum_export"
        out = self.tmp() / "table.rs"
        with mock.patch.object(gen, "OUT_RS", out):
            for table, options, status in [
                ({123: "FieldType::Float"}, [], 1),
                ({24357661: "FieldType::ObjectNetGuid"}, ["--min-overlap", "2"], 1),
                ({24357661: "FieldType::ObjectNetGuid"}, ["--min-overlap", "1"], 0),
                ({24357661: "FieldType::ObjectNetGuid"}, ["--min-overlap", "0"], 2),
            ]:
                with self.subTest(options=options):
                    original = gen.render(table)
                    out.write_text(original, encoding="utf-8")
                    code, stdout, stderr = run_cli(gen.main, "--export", export, "--check",
                                                   *options, prog="extract_checksum_types")
                    self.assertEqual(code, status, stdout + stderr)
                    self.assertIn("overlap", stdout + stderr)
                    self.assertEqual(out.read_text(encoding="utf-8"), original)

    def test_a_dropped_checksum_cannot_return_on_a_narrower_basis(self):
        root = self.tmp()
        out = root / "checksum_table.rs"
        manifest = root / "manifest.json"
        def teach(names):
            fields = [{"name": name, "compatible_checksum": 7} for name in names]
            fields.append({"name": "safe", "compatible_checksum": 8})
            manifest.write_text(json.dumps({"net_field_export_groups": [
                {"path": "/g", "fields": fields}]}), encoding="utf-8")

        table = {("/g", "first"): "FieldType::Int32", ("/g", "other"): "FieldType::Float",
                 ("/g", "safe"): "FieldType::Bool"}
        with mock.patch.object(gen, "OUT_RS", out), \
             mock.patch.object(gen, "load_overlay_table", return_value=table), \
             mock.patch.object(gen, "load_scoped_checksums", return_value=set()):
            out.write_text(gen.render({7: "FieldType::Int32"}), encoding="utf-8")
            for names in (["first", "other"], ["first"], ["other"]):
                teach(names)
                code, stdout, stderr = run_cli(gen.main, "--export", root, prog="extract_checksum_types")
                self.assertEqual(code, 0, stdout + stderr)
                self.assertEqual(gen.load_committed(), {8: "FieldType::Bool"})
                self.assertIn("7", out.read_text(encoding="utf-8"))
                if len(names) == 1:
                    self.assertIn(names[0], stdout)
            before = out.read_bytes()
            code, _, _ = run_cli(gen.main, "--export", root, "--retype", "7", prog="extract_checksum_types")
            self.assertEqual(code, 1)
            self.assertEqual(out.read_bytes(), before)

    def test_a_check_that_learned_nothing_fails(self):
        export = self.tmp()
        (export / "manifest.json").write_text('{"net_field_export_groups": []}', encoding="utf-8")
        code, stdout, stderr = run_cli(gen.main, "--export", str(export), "--check",
                                       prog="extract_checksum_types")
        self.assertEqual(code, 1, stdout + stderr)
        self.assertIn("teach no checksum", stderr)
        self.assertNotIn("OK:", stdout)


class MalformedEvidenceTests(TempDirTestCase):
    def test_non_object_manifests_groups_and_fields_are_rejected(self):
        temp = self.tmp()
        path = temp / "manifest.json"
        cases = [
            [],
            {"net_field_export_groups": {}},
            {"net_field_export_groups": [None]},
            {"net_field_export_groups": [{"path": "/g", "fields": {}}]},
            {"net_field_export_groups": [{"path": "/g", "fields": [None]}]},
            {"net_field_export_groups": [{"path": [], "fields": []}]},
            {"net_field_export_groups": [{"path": "/g", "fields": [
                {"name": [], "compatible_checksum": 1}]}]},
        ]
        for value in (True, 1.0, -1, 2 ** 32):
            field = {"name": "f", "compatible_checksum": value}
            cases.append({"net_field_export_groups": [{"path": "/g", "fields": [field]}]})
        for document in cases:
            with self.subTest(document=document):
                path.write_text(json.dumps(document), encoding="utf-8", newline="\n")
                with self.assertRaises(ValueError):
                    gen.learn([path], {})

    def test_ambiguous_or_nonfinite_json_is_rejected(self):
        path = self.tmp() / "manifest.json"
        base = '{"net_field_export_groups": []'
        cases = (
            ("duplicate", base + ', "extra": 1, "extra": 2}', "duplicate JSON key"),
            ("NaN", base + ', "extra": NaN}', "nonfinite JSON value"),
            ("overflow", base + ', "extra": 1e309}', "nonfinite JSON value"),
            ("deep nesting", base + ', "extra": ' + DEEP_JSON + "}",
             "JSON nesting is too deep"),
        )
        for name, text, message in cases:
            with self.subTest(name):
                path.write_text(text, encoding="utf-8", newline="\n")
                with self.assertRaises(ValueError) as caught:
                    gen.learn([path], {})
                self.assertIn(f"{path}: {message}", str(caught.exception))

    def test_malformed_manifest_cli_is_a_failure_not_a_traceback(self):
        temp = self.tmp()
        export = temp / "export"
        export.mkdir()
        (export / "manifest.json").write_text("[]", encoding="utf-8", newline="\n")
        code, _, stderr = run_cli(gen.main, "--export", str(export), "--check", prog="extract_checksum_types")
        self.assertEqual(code, 2, stderr)
        self.assertIn("FAILED:", stderr)

    def test_malformed_manifest_with_unencodable_path_fails_cleanly_on_cp1252(self):
        export = self.tmp() / "결과"
        export.mkdir()
        manifest = export / "manifest.json"
        manifest.write_text("[]", encoding="utf-8", newline="\n")
        with mock.patch.object(gen, "atomic_write_text") as write:
            code, _, stderr = run_cli(
                gen.main, "--export", str(export), "--check",
                prog="extract_checksum_types", encoding="cp1252")
        self.assertEqual(code, 2, stderr)
        self.assertIn("FAILED:", stderr)
        self.assertIn("\\uacb0\\uacfc", stderr)
        self.assertNotIn("Traceback", stderr)
        write.assert_not_called()
        self.assertEqual(manifest.read_text(encoding="utf-8"), "[]")

    def test_write_mode_merge_conflict_without_retype_is_refused(self):
        temp = self.tmp()
        export = temp / "export"
        export.mkdir()
        manifest = {"net_field_export_groups": [{"path": "/g", "fields": [
            {"name": "f", "compatible_checksum": 1}]}]}
        (export / "manifest.json").write_text(json.dumps(manifest), encoding="utf-8", newline="\n")
        out = temp / "checksum_table.rs"
        out.write_text(gen.render({1: "FieldType::Float"}), encoding="utf-8", newline="\n")
        before = out.read_text(encoding="utf-8")
        with mock.patch.object(gen, "OUT_RS", out), \
             mock.patch.object(gen, "load_overlay_table",
                               return_value={("/g", "f"): "FieldType::Int32"}), \
             mock.patch.object(gen, "load_scoped_checksums", return_value=set()):
            code, stdout, stderr = run_cli(
                gen.main, "--export", str(export), prog=str(Path(gen.__file__)))
        self.assertEqual(code, 1, stdout + stderr)
        self.assertIn("disagree", stderr)
        self.assertNotIn("Traceback", stderr)
        self.assertEqual(out.read_text(encoding="utf-8"), before)


class TableAccessTests(TempDirTestCase):
    def setUp(self):
        self.export = self.tmp()
        (self.export / "manifest.json").write_text(json.dumps({
            "net_field_export_groups": [{"path": "/g", "fields": [
                {"name": "f", "compatible_checksum": 1}]}],
        }), encoding="utf-8")
        tables = {
            "TABLE_RS": ('pub static OVERLAY_TABLE: [OverlayEntry; 1] = [\n'
                         '    OverlayEntry { group_path: "/g", field_name: "f", field_type: FieldType::Int32 },\n];\n'),
            "SCOPED_RS": ('static SCOPED_TYPES: [(&str, &str, u32, FieldType); 1] = [\n'
                          '    ("scoped", "/g", 2, FieldType::Int32),\n];\n'),
            "OUT_RS": gen.render({1: "FieldType::Int32"}),
        }
        for name, text in tables.items():
            path = self.export / getattr(gen, name).name
            path.write_text(text, encoding="utf-8", newline="\n")
            self.enterContext(mock.patch.object(gen, name, path))
        self.write = self.enterContext(mock.patch.object(gen, "atomic_write_text"))

    def invoke(self, *args):
        return run_cli(gen.main, "--export", self.export, *args, prog="extract_checksum_types")

    def assert_refused(self, *args):
        self.write.reset_mock()
        code, stdout, stderr = self.invoke(*args)
        self.assertEqual(code, 2, stdout + stderr)
        self.assertIn("FAILED:", stderr)
        self.assertNotIn("Traceback", stderr)
        self.write.assert_not_called()
        return stderr

    def test_denied_inputs_cannot_pass_or_trigger_a_rewrite(self):
        for path in (gen.OUT_RS, gen.SCOPED_RS, self.export / "manifest.json"):
            for args in (("--check",), ()):
                with self.subTest(path=path.name, args=args), denied_stat(path):
                    self.assertIn("Permission denied", self.assert_refused(*args))

    def test_check_requires_a_regular_committed_table(self):
        gen.OUT_RS.unlink()
        self.assert_refused("--check")
        gen.OUT_RS.mkdir()
        self.assert_refused("--check")
        self.assert_refused()

    def test_scoped_exclusions_are_required_even_in_write_mode(self):
        gen.SCOPED_RS.unlink()
        for args in (("--check",), ()):
            with self.subTest(args=args):
                self.assert_refused(*args)

    def test_table_read_failures_are_reported(self):
        with mock.patch.object(Path, "read_text", side_effect=OSError("unreadable table")):
            self.assertIn("unreadable table", self.assert_refused("--check"))
        gen.OUT_RS.write_bytes(b"\xff")
        self.assert_refused("--check")

    def test_a_missing_or_malformed_exclusion_list_cannot_be_forgotten_on_write(self):
        text = gen.OUT_RS.read_text(encoding="utf-8")
        marker = "// Ambiguous checksums: []"
        self.assertIn(marker, text)
        for value in ("", marker + "\n" + marker, "// Ambiguous checksums: [3, 3]",
                      "// Ambiguous checksums: [true]", "// Ambiguous checksums: [-1]",
                      "// Ambiguous checksums: [4294967296]"):
            with self.subTest(value=value):
                gen.OUT_RS.write_text(text.replace(marker, value), encoding="utf-8")
                self.assert_refused()
                self.assert_refused("--check")

    def test_missing_out_rs_bootstraps_in_write_mode(self):
        gen.OUT_RS.unlink()
        code, stdout, stderr = self.invoke()
        self.assertEqual(code, 0, stdout + stderr)
        self.write.assert_called_once_with(gen.OUT_RS, gen.render({1: "FieldType::Int32"}))

    def test_write_error_is_reported(self):
        self.write.side_effect = OSError("disk full")
        code, _, stderr = self.invoke()
        self.assertEqual(code, 2)
        self.assertIn("FAILED: disk full", stderr)
