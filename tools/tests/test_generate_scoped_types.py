import copy
import json
import os
from pathlib import Path
from unittest import mock

from support import TempDirTestCase, run_cli
import generate_scoped_types as gen


class ScopedTypeGenerationTests(TempDirTestCase):
    def test_evidence_rejects_ambiguous_or_nonfinite_json_before_writing(self):
        root = self.tmp()
        source, table = root / "evidence.json", root / "table.rs"
        entry = json.dumps(gen.load(gen.EVIDENCE)[0])
        for header in ('"schema_version":true', '"schema_version":1,"schema_version":1',
                       '"schema_version":1,"extra":NaN', '"schema_version":1,"extra":1e500'):
            with self.subTest(header=header):
                raw = "{" + header + ',"entries":[' + entry + "]}"
                source.write_text(raw, encoding="utf-8")
                self.assertEqual(run_cli(gen.main, "--evidence", source, "--output", table)[0], 1)
                self.assertEqual(source.read_text(encoding="utf-8"), raw)
                self.assertFalse(table.exists())

    def test_failed_evidence_publish_restores_the_old_table(self):
        root = self.tmp()
        source, table = root / "evidence.json", root / "generated.rs"
        source.write_bytes(gen.EVIDENCE.read_bytes())
        table.write_bytes(b"previous table")
        replace = os.replace

        def refuse_evidence(src, dst):
            if Path(dst) == source:
                raise OSError("busy evidence")
            replace(src, dst)

        with mock.patch.object(os, "replace", side_effect=refuse_evidence):
            code, _, err = run_cli(gen.main, "--evidence", source, "--output", table)
        self.assertEqual(code, 1)
        self.assertIn("busy evidence", err)
        self.assertEqual(table.read_bytes(), b"previous table")
        self.assertEqual(source.read_bytes(), gen.EVIDENCE.read_bytes())
        self.assertEqual(set(root.iterdir()), {source, table})

    def test_generated_table_must_not_alias_its_evidence(self):
        root = self.tmp()
        source = root / "evidence.json"
        before = gen.EVIDENCE.read_bytes()
        for out in (source, root / "missing" / ".." / source.name):
            with self.subTest(out=out):
                source.write_bytes(before)
                code, _, err = run_cli(gen.main, "--evidence", source, "--output", out)
                self.assertEqual(code, 1)
                self.assertIn("aliases an input", err)
                self.assertEqual(source.read_bytes(), before)
        self.assertFalse((root / "missing").exists())

    def test_committed_table_matches_complete_evidence(self):
        self.assertEqual(gen.main(["--check"]), 0)
        entries = gen.load(gen.EVIDENCE)
        # 943211507 is the 32-bit B -- the second player-state GUID word, not
        # the byte-shaped B fields. It may only ever be UInt32, and only on the
        # two player-state groups.
        wide_b = sorted((e["group"].rsplit(".", 1)[-1], e["field"], e["type"])
                        for e in entries if e["checksum"] == 943211507)
        self.assertEqual(wide_b, [("BombPlayerState_C", "B", "UInt32"),
                                  ("Swiftplay_EoRCredits_PlayerState_C", "B", "UInt32")])
        self.assertEqual(len({(e["group"], e["field"], e["checksum"]) for e in entries}), len(entries))

    def test_rejects_ambiguous_identity_and_unproven_entries(self):
        entry = gen.load(gen.EVIDENCE)[0]
        cases = [[entry, {**entry, "type": "Float"}]]
        for key, value in [("checksum", True), ("checksum", 2**32), ("evidence", ""), ("observed_builds", []), ("type", "Raw")]:
            mutant = copy.deepcopy(entry)
            mutant[key] = value
            cases.append([mutant])
        temp = self.tmp()
        path = temp / "evidence.json"
        for entries in cases:
            with self.subTest(entries=entries):
                path.write_text(json.dumps({"schema_version": 1, "entries": entries}), encoding="utf-8")
                with self.assertRaises(ValueError):
                    gen.load(path)

    def test_invalid_checksums_and_missing_evidence_scope_are_rejected(self):
        entry = gen.load(gen.EVIDENCE)[0]

        def load(**overrides):
            return gen._entries({"schema_version": 1, "entries": [dict(entry, **overrides)]})

        for value in (0, 2**32, -1, 1.0, False):
            with self.subTest(value=value), self.assertRaisesRegex(ValueError, "nonzero u32"):
                load(checksum=value)
        self.assertEqual(load(checksum=2**32 - 1)[0]["checksum"], 2**32 - 1)
        for builds in ([" "], ["b", "\t"], ["b", "b"]):
            with self.subTest(builds=builds), self.assertRaisesRegex(ValueError, "observed_builds"):
                load(observed_builds=builds)

    def test_check_fails_for_a_changed_type(self):
        temp = self.tmp()
        path = temp / "scoped.rs"
        path.write_text(gen.render(gen.load(gen.EVIDENCE)).replace("FieldType::Byte", "FieldType::Float", 1), encoding="utf-8")
        self.assertEqual(gen.main(["--output", str(path), "--check"]), 1)

    def test_the_fixture_keeps_its_own_layout(self):
        """A plain re-dump (one build per line) fails --check; a write restores
        the committed layout without changing the parsed document."""
        document = json.loads(gen.EVIDENCE.read_text(encoding="utf-8"))
        self.assertEqual(json.loads(gen.dump_evidence(document)), document)
        temp = self.tmp()
        evidence, output = temp / "evidence.json", temp / "scoped.rs"
        evidence.write_text(json.dumps(document, indent=2) + "\n", encoding="utf-8")
        output.write_text(gen.render(gen.load(gen.EVIDENCE)), encoding="utf-8")
        args = ["--evidence", str(evidence), "--output", str(output)]
        self.assertEqual(gen.main([*args, "--check"]), 1)
        self.assertEqual(gen.main(args), 0)
        self.assertEqual(evidence.read_text(encoding="utf-8"),
                         gen.EVIDENCE.read_text(encoding="utf-8"))
        self.assertEqual(gen.main([*args, "--check"]), 0)

    def test_every_type_name_is_a_live_field_type_variant(self):
        from check_checksum_types import DECODE_RS, parse_field_type_variants
        variants = parse_field_type_variants(DECODE_RS.read_text(encoding="utf-8"))
        for name, (expression,) in gen.TYPES.items():
            with self.subTest(name=name):
                self.assertTrue(expression.startswith("FieldType::"))
                self.assertIn(expression.removeprefix("FieldType::").split(" ")[0], variants)

    def test_every_type_name_has_an_independent_decoder(self):
        # The module docs require it before an entry may use a type.
        import validate_type_evidence
        missing = sorted(set(gen.TYPES) - set(validate_type_evidence.TYPED_COLUMNS))
        self.assertEqual(missing, [])

    def test_rotator_quantization_import_only_when_an_entry_needs_it(self):
        base = {"group": "/G.G_C", "field": "ReplicatedMovement", "checksum": 2749104612,
                "observed_builds": ["b"], "evidence": "e",
                "location_quantization": "RoundWholeNumber"}
        byte = gen.render([{**base, "type": "RepMovementByte"}])
        self.assertIn("use crate::types::{RotatorQuantization, VectorQuantization};", byte)
        self.assertIn(', 2749104612, FieldType::RepMovement { rotation: RotatorQuantization::'
                      'ByteComponents, location: VectorQuantization::RoundWholeNumber }),\n', byte)
        short = gen.render([{**base, "type": "RepMovementShort",
                             "location_quantization": "RoundTwoDecimals"}])
        self.assertIn("RotatorQuantization::ShortComponents", short)
        self.assertIn("location: VectorQuantization::RoundTwoDecimals }", short)
        still = gen.render([{**base, "type": "RepMovementStationary"}])
        self.assertIn("use crate::types::VectorQuantization;", still)
        self.assertNotIn("RotatorQuantization", still)
        self.assertIn("FieldType::StationaryRepMovement { location: VectorQuantization::RoundWholeNumber }", still)
        plain = gen.render([{"group": "/G.G_C", "field": "Scale", "checksum": 2749104612,
                             "observed_builds": ["b"], "evidence": "e",
                             "type": "VectorNetQuantize100"}])
        self.assertNotIn("RotatorQuantization", plain)
        self.assertNotIn("VectorQuantization", plain)
        self.assertIn(", 2749104612, FieldType::VectorNetQuantize { scale: 100 }),\n", plain)

    def test_quantization_is_part_of_the_scoped_identity_type(self):
        # One group may not carry both quantizations for one checksum: the
        # identity is exact, so the second entry is a duplicate, not a choice.
        base = {"group": "/G.G_C", "field": "ReplicatedMovement", "checksum": 2749104612,
                "observed_builds": ["b"], "evidence": "e",
                "location_quantization": "RoundWholeNumber"}
        temp = self.tmp()
        path = temp / "evidence.json"
        path.write_text(json.dumps({"schema_version": 1, "entries": [
            {**base, "type": "RepMovementByte"}, {**base, "type": "RepMovementShort"}]}), encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "duplicate"):
            gen.load(path)

    def test_a_rep_movement_entry_must_state_a_measured_location_level(self):
        # The level is not on the wire and changes no width, so nothing
        # downstream could catch a defaulted one: the fixture states it, and
        # only a RepMovement entry may.
        base = {"group": "/G.G_C", "field": "ReplicatedMovement", "checksum": 2749104612,
                "observed_builds": ["b"], "evidence": "e", "type": "RepMovementShort"}
        scalar = {"group": "/G.G_C", "field": "Seed", "checksum": 1,
                  "observed_builds": ["b"], "evidence": "e", "type": "Int32"}
        temp = self.tmp()
        path = temp / "evidence.json"
        for entry, message in (
            (base, "needs a measured location_quantization"),
            ({**base, "type": "RepMovementStationary"}, "needs a measured location_quantization"),
            ({**base, "location_quantization": "RoundHalves"}, "needs a measured"),
            ({**scalar, "location_quantization": "RoundWholeNumber"}, "only to RepMovement"),
        ):
            with self.subTest(entry=entry):
                path.write_text(json.dumps({"schema_version": 1, "entries": [entry]}), encoding="utf-8")
                with self.assertRaisesRegex(ValueError, message):
                    gen.load(path)
        path.write_text(json.dumps({"schema_version": 1, "entries": [
            {**base, "location_quantization": "RoundOneDecimal"}]}), encoding="utf-8")
        self.assertIn("location: VectorQuantization::RoundOneDecimal }",
                      gen.render(gen.load(path)))


class MalformedEvidenceTests(TempDirTestCase):
    def test_non_object_evidence_and_entries_are_rejected(self):
        temp = self.tmp()
        path = temp / "evidence.json"
        cases = [[], None, "evidence", 1,
                 {"schema_version": 1, "entries": [[]]},
                 {"schema_version": 1, "entries": [None]},
                 {"schema_version": 1, "entries": ["entry"]}]
        for document in cases:
            with self.subTest(document=document):
                path.write_text(json.dumps(document), encoding="utf-8")
                with self.assertRaises(ValueError):
                    gen.load(path)

    def test_ascii_control_characters_cannot_reach_rust_output(self):
        entry = gen.load(gen.EVIDENCE)[0]
        temp = self.tmp()
        path = temp / "evidence.json"
        for key, bad in (("field", "\x01"), ("field", "\x7f"), ("field", "\n"),
                         ("group", "\x00"), ("group", "\t")):
            mutant = {**entry, key: entry[key] + bad + "x"}
            with self.subTest(key=key, bad=bad):
                path.write_text(json.dumps({"schema_version": 1, "entries": [mutant]}),
                                encoding="utf-8")
                with self.assertRaises(ValueError):
                    gen.load(path)

    def test_malformed_evidence_is_a_reported_failure(self):
        temp = self.tmp()
        path = temp / "evidence.json"
        for document in ([], {"schema_version": 1, "entries": [[]]}):
            with self.subTest(document=document):
                path.write_text(json.dumps(document), encoding="utf-8")
                code, _out, err = run_cli(
                    gen.main, "--evidence", str(path),
                    "--output", str(temp / "scoped.rs"), "--check")
                self.assertEqual(code, 1)
                self.assertNotIn("Traceback", err)
