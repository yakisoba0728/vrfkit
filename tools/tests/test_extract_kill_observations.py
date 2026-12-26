import copy, json, tempfile, unittest
from pathlib import Path
from unittest import mock
import pyarrow as pa, pyarrow.parquet as pq

from support import TempDirTestCase, read_parquet, run_cli
import extract_kill_observations as tool
from wire_fixtures import (EMPTY_TABLE_SCHEMAS, FIELD_SCHEMA as SCHEMA, array, field_row, rpc_key_aliases,
                           write_checkpoint_declarations, write_empty_tables)


def row(**kw):
    return field_row(dict(time_ms=1000, packet_id=2, channel_index=3, actor_net_guid=4, object_net_guid=5,
                          group_path=tool.GROUP, handle=15, field_name="KillData[0].bDidKillTriggerFinisher",
                          bit_count=1, raw_bits=b"\1", value_bool=True), **kw)


def fixture(two=False):
    raw, width = array([(0, [(15, 1, b"\1")])])
    child = row()
    parent = row(
        handle=0,
        field_name="KillData",
        compatible_checksum=tool.PARENT[1],
        bit_count=width,
        raw_bits=raw,
        value_bool=None,
    )
    return [child, parent] + (
        [copy.deepcopy(child), copy.deepcopy(parent)] if two else []
    )


DECL = {None: {0: tool.PARENT, **tool.DECL}}


class ParserTests(unittest.TestCase):
    def test_exact_array_and_truncation(self):
        raw, width = array([(0, [(15, 1, b"\1")])])
        self.assertEqual(tool.parse_array(raw, width)[2][0][:3], (0, 15, 1))
        with self.assertRaises(tool.InputError):
            tool.parse_array(raw, width - 1)
        with self.assertRaisesRegex(tool.InputError, "residual"):
            tool.parse_array(raw + b"\0", width + 8)

    def test_nested_unexpected_handle_and_nonexact_ref(self):
        raw, width = array([(0, [(8, 8, b"\0")])])
        with self.assertRaises(tool.InputError):
            tool.parse_array(raw, width, {7})
        with self.assertRaises(tool.InputError):
            tool.exact_ref(b"\0\0", 16)


#: Measured legacy builds, listed explicitly: iterating the tool's own set
#: would test nothing.
LEGACY_BUILDS = [
    "11.06", "11.07", "11.08", "11.09", "11.10", "11.11", "12.00", "12.01",
    "12.02", "12.03", "12.04", "12.05", "12.06", "12.07", "12.08", "12.09",
]


def build_export(root, build):
    """A minimal export directory: one finisher-only KillData update."""
    root.mkdir()
    fields = [{"handle": h, "name": v[0], "compatible_checksum": v[1]}
              for h, v in DECL[None].items()]
    manifest = {"net_field_export_groups": [{"path": tool.GROUP, "fields": fields}]}
    if build is not None:
        manifest["replay_build"] = build
    (root / "manifest.json").write_text(json.dumps(manifest), encoding="utf-8")
    pq.write_table(pa.Table.from_pylist(fixture(), schema=SCHEMA), root / "fields.parquet")
    write_empty_tables(root)
    pq.write_table(
        pa.Table.from_pylist([{"actor_net_guid": 4}],
                             schema=pa.schema([("actor_net_guid", pa.uint32())])),
        root / "actors.parquet",
    )
    return root


class BuildScopeTests(unittest.TestCase):
    def test_measured_builds_are_accepted(self):
        for build in (*LEGACY_BUILDS, "13.01", "13.02", "13.04", "13.05", "13.06", "13.08", "13.09", "13.10", "13.11"):
            self.assertIn(f"++Ares-Core+release-{build}", tool.MEASURED_BUILDS)
        for build in ("11.06", "13.06", "13.11"):
            branch = f"++Ares-Core+release-{build}"
            with self.subTest(build=build), tempfile.TemporaryDirectory() as t:
                export = build_export(Path(t) / "export", branch)
                out = Path(t) / "observations.json"
                code, printed, _ = run_cli(tool.main, "--export", export, "--out", out, merged=True)
                self.assertEqual(code, 0, printed)
                self.assertIn("1 serialized updates", printed)
                result = json.loads(out.read_text(encoding="utf-8"))
                self.assertEqual(result["provenance"]["replay_build"], branch)
                self.assertEqual(tool.checkpoint_groups.__module__, "wire_bits")
                self.assertEqual(result["provenance"]["wire_bits_sha256"],
                                 tool.sha(Path(tool.__file__).with_name("wire_bits.py")))
                self.assertEqual(result["counts"]["fields"]["parent_rows"], 1)
                [record] = result["observations"]
                self.assertTrue(record["members"]["did_kill_trigger_finisher"])

    def test_unmeasured_builds_are_still_refused(self):
        # 12.10, 12.11 and 13.00 export no KillData children; 13.07 matches
        # every measured identity, but a build must be measured before it is read.
        for build in ("++Ares-Core+release-12.10", "++Ares-Core+release-12.11",
                      "++Ares-Core+release-13.00", "++Ares-Core+release-13.07",
                      "++Ares-Core+release-13.12", "12.09", "++Ares-Core+release-12.09 ", None):
            with self.subTest(build=build), tempfile.TemporaryDirectory() as t:
                export = build_export(Path(t) / "export", build)
                with self.assertRaisesRegex(tool.InputError, "outside the measured"):
                    tool.extract(export)


    def test_cli_prints_every_counter_with_its_zero(self):
        with tempfile.TemporaryDirectory() as t:
            export = build_export(Path(t) / "export", "++Ares-Core+release-13.11")
            out = Path(t) / "observations.json"
            code, printed, _ = run_cli(tool.main, "--export", export, "--out", out, merged=True)
            self.assertEqual(code, 0, printed)
            result = json.loads(out.read_text(encoding="utf-8"))
            for table, counts in result["counts"].items():
                for key in counts:
                    self.assertIn(f"  {table}.{key}: ", printed)


class HashingAndDeclarationTests(TempDirTestCase):
    BUILD = "++Ares-Core+release-13.11"
    GROUP = {"checkpoint_index": 0, "ordinal": 3, "path_name_index": 7, "group_path": tool.GROUP}
    FIELD = {"checkpoint_index": 0, "group_ordinal": 3, "path_name_index": 7, "handle": 15,
             "rendered_name": "bDidKillTriggerFinisher", "compatible_checksum": tool.DECL[15][1]}

    def test_supplied_hashes_replace_the_internal_bracket(self):
        export = build_export(self.tmp() / "export", self.BUILD)
        alone = tool.extract(export)
        names = alone["provenance"]["input_sha256"]
        manifest = alone["provenance"]["manifest_sha256"]
        with mock.patch.object(tool, "sha", wraps=tool.sha) as sha:
            given = tool.extract(export, hashes=(dict(names), manifest))
        hashed = {c.args[0].name for c in sha.call_args_list}
        self.assertEqual(given, alone)
        # No input file is rehashed when hashes are supplied by the ledger.
        self.assertLessEqual({Path(tool.__file__).name, "wire_bits.py", "atomic_io.py", "export_scan.py"}, hashed)
        self.assertEqual(hashed, set(given["provenance"]["source_sha256"]))
        self.assertEqual(len(sha.call_args_list), len(hashed))

    def test_declaration_prefilter_matches_the_unfiltered_scan(self):
        export = build_export(self.tmp() / "export", self.BUILD)
        groups = [{"checkpoint_index": 0, "ordinal": 3, "group_path": tool.GROUP},
                  {"checkpoint_index": 0, "ordinal": 4, "group_path": "Other"},
                  {"checkpoint_index": 1, "ordinal": 3, "group_path": "Other"}]
        pq.write_table(pa.Table.from_pylist(groups, schema=EMPTY_TABLE_SCHEMAS["checkpoint_export_groups"]),
                       export / "checkpoint_export_groups.parquet")

        def field(checkpoint, ordinal, handle, name):
            return {"checkpoint_index": checkpoint, "group_ordinal": ordinal, "handle": handle,
                    "rendered_name": name, "compatible_checksum": 7}

        fields = [field(0, 3, 1, "a"),
                  field(0, 4, 1, "foreign group, same handle"),
                  field(1, 3, 1, "other checkpoint, same ordinal"),
                  field(0, 3, 2, "b")]
        pq.write_table(pa.Table.from_pylist(fields, schema=EMPTY_TABLE_SCHEMAS["checkpoint_export_fields"]),
                       export / "checkpoint_export_fields.parquet")
        _, declared = tool.declarations(export)
        self.assertEqual(declared[0], {1: ("a", 7), 2: ("b", 7)})
        self.assertEqual(set(declared), {0, None})
        # A duplicate handle inside the declaration group is still refused.
        fields.append(field(0, 3, 1, "again"))
        pq.write_table(pa.Table.from_pylist(fields, schema=EMPTY_TABLE_SCHEMAS["checkpoint_export_fields"]),
                       export / "checkpoint_export_fields.parquet")
        with self.assertRaisesRegex(tool.InputError, "duplicate checkpoint declaration handle"):
            tool.declarations(export)

    def test_checkpoint_declaration_defects_are_refused(self):
        cases = [
            ("duplicate key under another path", [self.GROUP, dict(self.GROUP, group_path="Other")], [],
             "conflicting checkpoint declaration groups"),
            ("mismatched path_name_index", [self.GROUP], [dict(self.FIELD, path_name_index=8)],
             "conflicting checkpoint declaration groups"),
            ("null group_path", [dict(self.GROUP, group_path=None)], [], "null group_path"),
            ("null handle", [self.GROUP], [dict(self.FIELD, handle=None)], "null handle"),
            ("null checksum", [self.GROUP], [dict(self.FIELD, compatible_checksum=None)], "null compatible_checksum"),
        ]
        for label, groups, fields, reason in cases:
            with self.subTest(label):
                export = build_export(self.tmp() / "export", self.BUILD)
                write_checkpoint_declarations(export, groups, fields)
                with self.assertRaisesRegex(tool.InputError, reason):
                    tool.declarations(export)
        with self.subTest("empty fields missing a required column"):
            export = build_export(self.tmp() / "export", self.BUILD)
            write_checkpoint_declarations(export, [self.GROUP], [])
            path = export / "checkpoint_export_fields.parquet"
            pq.write_table(read_parquet(path).drop(["handle"]), path)
            with self.assertRaisesRegex(tool.InputError, r"missing checkpoint declaration columns: \['handle'\]"):
                tool.declarations(export)

    def test_malformed_main_declaration_is_controlled(self):
        cases = (
            ("group", lambda m: m.update(net_field_export_groups=[1])),
            ("field", lambda m: m["net_field_export_groups"][0]["fields"].__setitem__(0, 1)),
            ("missing handle", lambda m: m["net_field_export_groups"][0]["fields"][0].pop("handle")),
            ("float handle", lambda m: m["net_field_export_groups"][0]["fields"][1].update(handle=3.0)),
            ("float parent handle", lambda m: m["net_field_export_groups"][0]["fields"][0].update(handle=0.0)),
            ("float checksum", lambda m: m["net_field_export_groups"][0]["fields"][1].update(
                compatible_checksum=float(tool.DECL[3][1]))),
            ("bool extra handle", lambda m: m["net_field_export_groups"][0]["fields"].append(
                {"handle": True, "name": "Extra", "compatible_checksum": 7})),
            ("float extra handle", lambda m: m["net_field_export_groups"][0]["fields"].append(
                {"handle": 99.0, "name": "Extra", "compatible_checksum": 7})),
            ("bool extra checksum", lambda m: m["net_field_export_groups"][0]["fields"].append(
                {"handle": 99, "name": "Extra", "compatible_checksum": True})),
        )
        for label, mutate in cases:
            with self.subTest(label=label):
                export = build_export(self.tmp() / "export", self.BUILD)
                path = export / "manifest.json"
                manifest = json.loads(path.read_text(encoding="utf-8"))
                mutate(manifest)
                path.write_text(json.dumps(manifest), encoding="utf-8")
                with self.assertRaises(ValueError):
                    tool.declarations(export)
                out = export.parent / "observations.json"
                self.assert_export_refused(tool.main, export, out)

    def test_omitted_declaration_keys_keep_legacy_behavior(self):
        export = build_export(self.tmp() / "export", self.BUILD)
        path = export / "manifest.json"
        manifest = json.loads(path.read_text(encoding="utf-8"))
        manifest["net_field_export_groups"][0]["fields"].extend(
            [{"handle": 99, "name": "Extra"}, {"handle": 100}])
        path.write_text(json.dumps(manifest), encoding="utf-8")
        _, declared = tool.declarations(export)
        self.assertEqual(declared[None][99], ("Extra", None))
        self.assertEqual(declared[None][100], (None, None))
        manifest["net_field_export_groups"][0].pop("fields")
        path.write_text(json.dumps(manifest), encoding="utf-8")
        with self.assertRaisesRegex(tool.InputError, "differ from measured identities"):
            tool.declarations(export)

    def test_checkpoint_declaration_positive_control(self):
        export = build_export(self.tmp() / "export", self.BUILD)
        write_checkpoint_declarations(
            export,
            [self.GROUP, dict(self.GROUP, ordinal=4, path_name_index=8, group_path="Other")],
            [self.FIELD, dict(self.FIELD, group_ordinal=4, path_name_index=8, handle=1)],
        )
        _, declared = tool.declarations(export)
        self.assertEqual(declared[0], {15: ("bDidKillTriggerFinisher", tool.DECL[15][1])})
        self.assertEqual(set(declared), {0, None})


class ExtractionTests(TempDirTestCase):
    def run_rows(self, rows, decl=DECL, refs=None):
        root = self.tmp()
        pq.write_table(
            pa.Table.from_pylist(rows, schema=SCHEMA), root / "fields.parquet"
        )
        return tool.extract_table(
            root, "fields", decl, refs or {None: ({4}, set())}
        )

    def test_parent_and_leaf_reject_numeric_aliases_and_stray_projections(self):
        rows = fixture()
        refs = {None: ({4}, set())}
        for key, changed in rpc_key_aliases(rows):
            with self.subTest(key=key), self.assertRaises(tool.InputError):
                tool.extract_rows(enumerate(changed), "fields", DECL, refs)
        for j in range(len(rows)):
            for key, value in (("bit_count", float(rows[j]["bit_count"])),
                               ("raw_bits", bytearray(rows[j]["raw_bits"]))):
                changed = fixture()
                changed[j][key] = value
                with self.subTest(j=j, key=key), self.assertRaises(tool.InputError):
                    tool.extract_rows(enumerate(changed), "fields", DECL, refs)
        for column, value in (("value_i64", 0), ("value_bool", False), ("value_str", ""), ("value_f64", 0.)):
            with self.subTest(column=column), self.assertRaises(tool.InputError):
                self.run_rows([rows[0], dict(rows[-1], **{column: value})])

    def test_wrong_route_or_name_cannot_hide_a_whole_parent(self):
        for change in (dict(group_path="Other"), dict(field_name=None), dict(field_name="KillData[x]")):
            with self.subTest(change=change), self.assertRaises(tool.InputError):
                self.run_rows([dict(row, **change) for row in fixture()])

    def test_canonical_parent_encoding_padding_and_nonempty_elements(self):
        child, parent = fixture()
        raw, bits = parent["raw_bits"], parent["bit_count"]
        self.assertNotEqual(bits % 8, 0)
        for data, width in ((b"\x03\0" + raw[1:], bits + 8), (raw[:-1] + b"\x80", bits)):
            with self.assertRaises(tool.InputError):
                self.run_rows([child, dict(parent, raw_bits=data, bit_count=width)])
        raw, bits = array([(0, [])])
        with self.assertRaises(tool.InputError):
            self.run_rows([dict(parent, raw_bits=raw, bit_count=bits)])

    def test_canonical_assistant_order_and_nonempty_elements(self):
        _, parent = fixture()
        for elements in ([(1, [(7, 8, b"\0")])], [(0, [])]):
            inner, iw = array(elements)
            raw, width = array([(0, [(6, iw, inner)])])
            container = row(handle=6, field_name="KillData[0].AssistingPlayers", bit_count=iw,
                            raw_bits=inner, value_bool=None)
            nested = [row(handle=7, field_name="KillData[0].AssistingPlayers[1].AssistingPlayers",
                          bit_count=8, raw_bits=b"\0", value_i64=0, value_bool=None)] if elements[0][1] else []
            with self.subTest(elements=elements), self.assertRaises(tool.InputError):
                self.run_rows([container, *nested, dict(parent, raw_bits=raw, bit_count=width)])

    def test_scope_is_required_even_if_declared_and_all_rows_agree(self):
        decl = {None: DECL[None], 0: DECL[None]}
        refs = {None: ({4}, set()), 0: ({4}, set())}
        for table, index, label in (("fields", 0, "cp"), ("checkpoint_fields", None, None),
                                    ("checkpoint_fields", False, "cp"), ("checkpoint_fields", 0, None),
                                    ("checkpoint_fields", 0, ""), ("checkpoint_fields", 0, 2)):
            records = [dict(r, checkpoint_index=index, checkpoint_id=label) for r in fixture()]
            with self.subTest(table=table, index=index, label=label), self.assertRaises(tool.InputError):
                tool.extract_rows(enumerate(records), table, decl, refs)

    def test_a_checkpoint_index_has_one_label_across_parents(self):
        refs = {0: ({4}, set()), 1: ({4}, set())}
        decl = dict.fromkeys(refs, DECL[None])

        def extract(*scopes):
            rows = [dict(row, checkpoint_index=i, checkpoint_id=label)
                    for i, label in scopes for row in fixture()]
            return tool.extract_rows(enumerate(rows), "checkpoint_fields", decl, refs)

        self.assertEqual(extract((0, "cp"), (1, "cp"))[1]["parent_rows"], 2)
        with self.assertRaisesRegex(tool.InputError, "checkpoint"):
            extract((0, "cp"), (0, "other"))

    def test_reference_guids_and_checkpoint_indices_must_be_integer_columns(self):
        for prefix in ("", "checkpoint_"):
            for target in ("actors", "net_guids"):
                for key in (("checkpoint_index", "guid") if prefix else ("guid",)):
                    root = self.tmp()
                    for kind, name in (("actors", "actor_net_guid"), ("net_guids", "net_guid")):
                        invalid = kind == target
                        values = {name: [40. if invalid and key == "guid" else 40]}
                        if prefix:
                            values["checkpoint_index"] = [0. if invalid and key == "checkpoint_index" else 0]
                        pq.write_table(pa.table(values), root / f"{prefix}{kind}.parquet")
                    with self.subTest(table=prefix + target, key=key), self.assertRaises(ValueError):
                        tool.scoped_refs(root, prefix + "fields")

    def test_reference_sets_keep_checkpoint_and_column_scope(self):
        root = self.tmp()
        actors = pa.table({"checkpoint_index": [1, 2, 1], "actor_net_guid": [50, 70, 50]})
        guids = pa.table({"checkpoint_index": [2, 1, 3], "net_guid": [50, 0, 90]})
        pq.write_table(actors, root / "checkpoint_actors.parquet", row_group_size=1)
        pq.write_table(guids, root / "checkpoint_net_guids.parquet", row_group_size=1)
        self.assertEqual(tool.scoped_refs(root, "checkpoint_fields"),
                         {1: ({50}, {0}), 2: ({70}, {50}), 3: (set(), {90})})

    def test_rows_cannot_repeat_or_alias_physical_ordinals(self):
        for keys in ((False, 1), (0, True), (1.0, 2), (0, 1.0), (-1, 0),
                     ((1 << 64) - 1, 1 << 64), (0, 1, 0, 1), (2, 3, 1, 2)):
            rows = zip(keys, fixture(len(keys) == 4), strict=True)
            with self.subTest(keys=keys), self.assertRaisesRegex(tool.InputError, "ordinal"):
                tool.extract_rows(rows, "fields", DECL, {None: ({4}, set())})

    def test_component_and_owner_are_distinct_for_all_children(self):
        rows = [dict(r, object_net_guid=4) for r in fixture()]
        with self.assertRaisesRegex(tool.InputError, "coordinates"):
            self.run_rows(rows)

    def test_partial_stays_null_and_repeated_parents_keep_ordinals(self):
        got, counts = self.run_rows(fixture(True))
        self.assertEqual([x["physical_parent_row_ordinal"] for x in got], [1, 3])
        self.assertFalse(got[0]["members_complete"])
        self.assertIn("victim_ref", got[0]["members"])
        self.assertIsNone(got[0]["members"]["victim_ref"])
        self.assertEqual(got[0]["members"]["victim_ref_resolution"], "missing")
        self.assertIsNone(got[0]["members"]["assisting_players"])
        self.assertEqual(counts["partial_updates"], 2)

    def test_observed_empty_assistant_container_is_an_empty_list(self):
        _, parent = fixture()
        raw, bits = array([(0, [(7, 8, b"\0")])])
        with self.assert_parquet_error(tool.InputError, "unexpected KillData handle 7"):
            self.run_rows([dict(parent, raw_bits=raw, bit_count=bits)])
        inner, inner_width = array([])
        outer, outer_width = array([(0, [(6, inner_width, inner)])])
        container = row(
            handle=6,
            field_name="KillData[0].AssistingPlayers",
            bit_count=inner_width,
            raw_bits=inner,
            value_bool=None,
        )
        parent = row(
            handle=0,
            field_name="KillData",
            compatible_checksum=tool.PARENT[1],
            bit_count=outer_width,
            raw_bits=outer,
            value_bool=None,
        )
        got, _ = self.run_rows([container, parent])
        self.assertEqual(got[0]["members"]["assisting_players"], [])

    def test_float_negative_zero_is_bit_exact(self):
        raw_value = b"\x00\x00\x00\x80"
        outer, outer_width = array([(0, [(10, 32, raw_value)])])
        child = row(
            handle=10,
            field_name="KillData[0].DamageTaken",
            bit_count=32,
            raw_bits=raw_value,
            value_bool=None,
            value_f64=0.0,
        )
        parent = row(
            handle=0,
            field_name="KillData",
            compatible_checksum=tool.PARENT[1],
            bit_count=outer_width,
            raw_bits=outer,
            value_bool=None,
        )
        with self.assertRaisesRegex(tool.InputError, "typed value"):
            self.run_rows([child, parent])

    def test_wrong_scope_coordinates_are_rejected(self):
        rows = fixture()
        rows[0]["packet_id"] = 99
        with self.assertRaisesRegex(tool.InputError, "scope/coordinates"):
            self.run_rows(rows)

    def test_direct_wrong_null_and_extra_typed_slots_are_rejected(self):
        for changes in ({"value_bool": False}, {"value_bool": None}, {"value_i64": 1}):
            with self.subTest(changes=changes):
                rows = fixture()
                rows[0].update(changes)
                with self.assertRaises(tool.InputError):
                    self.run_rows(rows)

    def test_nonadjacent_child_is_rejected(self):
        rows = fixture()
        rows.insert(
            1,
            row(
                group_path=tool.GROUP,
                field_name="KillData[9].Victim",
                handle=3,
                value_bool=None,
                value_i64=7,
                raw_bits=b"\x0e",
                bit_count=8,
            ),
        )
        with self.assertRaises(tool.InputError):
            self.run_rows(rows)

    def test_wrong_typed_value_is_rejected_for_nested_reference(self):
        inner, iw = array([(0, [(7, 8, b"\x64")])])
        outer, ow = array([(0, [(6, iw, inner)])])
        container = row(
            handle=6,
            field_name="KillData[0].AssistingPlayers",
            bit_count=iw,
            raw_bits=inner,
            value_bool=None,
        )
        nested = row(
            handle=7,
            field_name="KillData[0].AssistingPlayers[0].AssistingPlayers",
            bit_count=8,
            raw_bits=b"\x64",
            value_i64=51,
            value_bool=None,
        )
        parent = row(
            handle=0,
            field_name="KillData",
            compatible_checksum=tool.PARENT[1],
            bit_count=ow,
            raw_bits=outer,
            value_bool=None,
        )
        with self.assertRaisesRegex(tool.InputError, "typing mismatch"):
            self.run_rows([container, nested, parent], refs={None: ({50}, set())})

    def test_main_and_checkpoint_declarations_are_distinct(self):
        bad = {None: DECL[None], 0: dict(DECL[None])}
        bad[0][15] = ("wrong", tool.DECL[15][1])
        cp = [dict(r, checkpoint_index=0, checkpoint_id="cp") for r in fixture()]
        schema = pa.schema(
            [
                ("checkpoint_index", pa.uint32()),
                ("checkpoint_id", pa.string()),
                *list(SCHEMA),
            ]
        )
        root = self.tmp()
        pq.write_table(
            pa.Table.from_pylist(cp, schema=schema),
            root / "checkpoint_fields.parquet",
        )
        with self.assertRaisesRegex(tool.InputError, "declaration"):
            tool.extract_table(root, "checkpoint_fields", bad, {0: ({4}, set())})
