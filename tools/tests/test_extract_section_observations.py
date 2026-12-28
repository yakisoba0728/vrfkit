import copy
import json
import struct
from unittest import mock

import pyarrow as pa
import pyarrow.parquet as pq

import support
import extract_section_observations as tool
import section_timeline
from wire_fixtures import BitWriter, CHECKPOINT_FIELD_SCHEMA, FIELD_SCHEMA, field_row, packed


def row(name, raw, width, **typed):
    return field_row(dict(time_ms=1, packet_id=2, channel_index=3, actor_net_guid=4, object_net_guid=5,
                          group_path=tool.OUTER_GROUP, handle=6, field_name=name, bit_count=width,
                          raw_bits=raw), **typed)


RULES = {
    "MulticastNotifyHeal": (6, 791426194, "LifeChangeBySection", "HealTaken", 1, [1894010429, 163390906, 432306714, 1180204994, 3211876783, 2136162893]),
    "MulticastNotifyOverhealDecay": (7, 1072798296, "LifeChangeBySection", "DecayApplied", 1, [1863096949, 163390906, 432306714, 1180204994, 3211876783, 2136162893]),
    "MulticastNotifyDamage_Base": (0, 3601293819, "LifeChangeEvents", "DamageTaken", 9, [2316259323, 771135212, 1477578271, 1537455328, 4098809706, 3883502598]),
    "MulticastNotifyDamage_Point": (1, 457657198, "LifeChangeEvents", "DamageTaken", 9, [373546733, 314962236, 1435614478, 3234979, 3709621854, 3155865075]),
    "MulticastSectionLifeChange": (8, 1280092974, "LifeChangeEvents", None, 0, [None, 785272984, 1916404200, 2548634715, 1295195562, 68895389]),
}


def fixture(route="MulticastNotifyHeal", sections=None, *, build=None, shifted=False, scalar_override=None):
    """Independent bit writer for a complete parent and its emitted children."""
    if sections is None:
        sections = [(1, 50.0, -10.0 if "Damage_" in route else 10.0, True)]
    outer, outer_crc, parent, scalar, parent_handle, checksums = RULES[route]
    if shifted:
        parent_handle = 10
    member_names = ("ChangedComponent", "LifeResult", "DeltaLife", "bAliveAfterChange")
    manifest_fields = [(parent_handle, parent, checksums[1])]
    manifest_fields += [(parent_handle + i + 1, n, checksums[i + 2]) for i, n in enumerate(member_names)]
    rows = []
    if scalar:
        amount = scalar_override
        if amount is None:
            amount = sum(s[2] for s in sections)
            if "Damage_" in route:
                amount = -amount
        amount = struct.unpack("<f", struct.pack("<f", amount))[0]
        manifest_fields.append((0, scalar, checksums[0]))
        rows.append(row(route + "." + scalar, struct.pack("<f", amount), 32,
                        value_f64=amount, compatible_checksum=checksums[0], handle=outer))
    wire = BitWriter().packed(len(sections))
    for index, (ref, life, delta, alive) in enumerate(sections):
        wire.packed(index + 1)
        for i, (name, value) in enumerate(zip(member_names, (ref, life, delta, alive))):
            if i == 0:
                payload = packed(value); width = len(payload) * 8; typed = {"value_i64": value}
            elif i == 3:
                payload = bytes([int(value)]); width = 1; typed = {"value_bool": value}
            else:
                payload = struct.pack("<f", value); width = 32; typed = {"value_f64": struct.unpack("<f", payload)[0]}
            wire.packed(parent_handle + i + 2).packed(width).raw(payload, width)
            rows.append(row(f"{route}.{parent}[{index}].{name}", payload, width, handle=outer, **typed))
        wire.packed(0)
    payload, width = wire.packed(0).to_bytes()
    rows.append(row(route + "." + parent, payload, width, handle=outer, compatible_checksum=checksums[1]))
    manifest = {"replay_build": build, "net_field_export_groups": [
        {"path": tool.OUTER_GROUP, "fields": [{"handle": outer, "name": route, "compatible_checksum": outer_crc}]},
        {"path": "/Script/ShooterGame.DamageableComponent:" + route,
         "fields": [{"handle": h, "name": n, "compatible_checksum": c} for h, n, c in manifest_fields]},
    ]}
    return route, list(enumerate(rows)), manifest


def parse_fixture(data, paths=None, segments=1):
    route, rows, manifest = data
    r = rows[0][1]
    key = (r[:len(tool.COORDINATE_COLUMNS)] if isinstance(r, tuple)
           else tuple(r[k] for k in tool.COORDINATE_COLUMNS))
    return tool.parse_group(route, key, rows, {1: "HealthDamageSection"} if paths is None else paths,
                            segments, tool.declarations(manifest))


def as_tuples(rows):
    return [(ordinal, tuple(row[name] for name in tool.FIELDS)) for ordinal, row in rows]


def write_actors(export):
    pq.write_table(pa.table({
        "actor_net_guid": [4], "channel_index": [3], "packet_id": [0],
        "time_ms": [1], "event": ["open"], "class_path": ["Declared"],
    }), export / "actors.parquet")


class SectionObservationTests(support.TempDirTestCase):
    def respawn_fixture(self):
        route, rows, manifest = fixture()
        manifest["net_field_export_groups"][1]["fields"].append({"handle": 10, "name": "RespawnNumber", "compatible_checksum": 44})
        return route, rows, manifest, row(route + ".RespawnNumber", b"\x01", 1, compatible_checksum=44)

    def export(self, rows, manifest, checkpoint=()):
        export = self.tmp()
        support.write_manifest(export, manifest)
        pq.write_table(pa.table({"net_guid": [1], "path": [tool.HEALTH_SECTION_PATH]}),
                       export / "net_guids.parquet")
        for table, items, schema in (("fields", rows, FIELD_SCHEMA),
                                     ("checkpoint_fields", checkpoint, CHECKPOINT_FIELD_SCHEMA)):
            physical = [field_row(packet_id=2, field_name="Unrelated")] * (items[-1][0] + 1 if items else 0)
            for ordinal, record in items:
                physical[ordinal] = record
            support.write_rows(export / f"{table}.parquet", physical, schema, row_group_size=2)
        return export

    def test_both_section_clis_write_the_library_document_across_array_batches(self):
        route, items, manifest = fixture()
        rows = []
        for packet in range(1, 67):
            for _, item in items:
                rows.append((len(rows), {**item, "packet_id": packet, "time_ms": 10 + packet // 2}))
        checkpoints = [(i, {**item, "checkpoint_index": 2, "checkpoint_id": "snapshot"})
                       for i, item in items]
        export = self.export(rows, manifest, checkpoints)
        write_actors(export)
        for module in (tool, section_timeline):
            with self.subTest(module=module.__name__):
                output = export / "document.json"
                expected = module.extract(export)
                if module is tool:
                    self.assertEqual(expected["counts"]["by_route"][route]["coordinate_groups"], 66)
                    self.assertEqual(expected["counts"]["checkpoint_selected_rows"], len(items))
                else:
                    self.assertEqual(len(expected["nodes"]), 66)
                    self.assertEqual(expected["packet_counts"]["eligible"], 65)
                    self.assertEqual(expected["packet_counts"]["packet_view_eligible_arithmetic_false"], 65)
                code, _, error = support.run_cli(module.main, "--export", export, "--out", output)
                self.assertEqual((code, error), (0, ""))
                self.assertEqual(output.read_bytes(),
                                 (json.dumps(expected, indent=2, sort_keys=True) + "\n").encode())

    def test_default_export_without_checkpoint_table_matches_empty_table(self):
        _, rows, manifest = fixture()
        manifest["quality"] = {"checkpoints_enabled": False, "checkpoints": None}
        export = self.export(rows, manifest)
        write_actors(export)
        expected = {module: module.extract(export) for module in (tool, section_timeline)}
        with support.denied_stat(export / "checkpoint_fields.parquet"), self.assertRaises(PermissionError):
            tool.extract(export, hash_inputs=False)
        (export / "checkpoint_fields.parquet").unlink()
        for module, baseline in expected.items():
            with self.subTest(module=module.__name__):
                for key in ("input_sha256_before", "input_sha256_after"):
                    del baseline["provenance"][key]["checkpoint_fields.parquet"]
                document = module.extract(export)
                self.assertEqual(document, baseline)
                if module is tool:
                    self.assertEqual(document["checkpoint_observations"], [])
                    self.assertEqual(document["counts"]["checkpoint_selected_rows"], 0)
                else:
                    counts = document["provenance"]["raw_observation_counts"]
                    self.assertEqual(counts["checkpoint_selected_rows"], 0)

    def test_explicit_checkpoints_enabled_without_checkpoint_table_still_fails(self):
        _, rows, manifest = fixture()
        manifest["quality"] = {"checkpoints_enabled": True, "checkpoints": None}
        export = self.export(rows, manifest)
        write_actors(export)
        (export / "checkpoint_fields.parquet").unlink()
        for module in (tool, section_timeline):
            with self.subTest(module=module.__name__):
                with self.assertRaisesRegex(FileNotFoundError, r"checkpoint_fields\.parquet"):
                    module.extract(export)

    def test_a_late_packet_revisit_or_null_cannot_split_a_coordinate(self):
        _, items, manifest = fixture()
        for packet in (3, None):
            rows = [items[0], (1, {**items[0][1], "packet_id": packet})]
            rows.extend((ordinal + 1, record) for ordinal, record in items[1:])
            export = self.export(rows, manifest)
            with self.subTest(packet=packet):
                self.assertFalse(tool._packets_in_order(export / "fields.parquet"))
                result = tool.extract(export, timeline_only=True)
                self.assertEqual(len(result["observations"]), 2)
                first, second = result["observations"]
                self.assertEqual(first["physical_row_ordinals"], [0, 2, 3, 4, 5, 6])
                self.assertIn("disjoint_physical_segments", first["ambiguity_reasons"])
                self.assertEqual(second["physical_row_ordinals"], [1])

    def test_timeline_projection_keeps_every_ordinal_token_barrier_and_count(self):
        route, rows, manifest = fixture()
        manifest["net_field_export_groups"][1]["fields"].append(
            {"handle": 10, "name": "RespawnNumber", "compatible_checksum": 44})
        token = row(route + ".RespawnNumber", b"\x01", 1, compatible_checksum=44)
        # An invalid intervening group splits the first coordinate's rows.
        rows += [(10, {**token, "time_ms": 2, "handle": 99}), (11, token)]
        checkpoint = [(7, {**token, "checkpoint_index": 0, "checkpoint_id": "snapshot"})]
        export = self.export(rows, manifest, checkpoint)
        self.assertTrue(tool._packets_in_order(export / "fields.parquet"))
        full = tool.extract(export)
        projected = tool.extract(export, hash_inputs=False, timeline_only=True)
        self.assertNotIn("kind", projected)
        self.assertEqual(projected["counts"], full["counts"])
        self.assertEqual(projected["counts"]["checkpoint_selected_rows"], 1)
        self.assertEqual(full["checkpoint_observations"][0]["checkpoint_id"], "snapshot")
        self.assertEqual(section_timeline.build(projected, []), section_timeline.build(full, []))
        first, invalid = projected["observations"]
        self.assertEqual(first["physical_row_ordinals"],
                         [n for n, _ in rows if n != 10])
        self.assertIn("disjoint_physical_segments", first["ambiguity_reasons"])
        self.assertTrue(invalid["schema_errors"])
        self.assertNotIn("source_rows", first)
        self.assertIn("raw_bits_hex", full["observations"][0]["source_rows"][0])
        self.assertEqual(first["raw_lifecycle_tokens"]["RespawnNumber"][0]["raw_bits_hex"], "01")

    def test_timeline_projection_still_rejects_typed_raw_mismatches(self):
        _, rows, manifest = fixture()
        rows[0][1]["value_f64"] = -1.0
        # A later packet leaves the main reader active when the first group fails.
        rows.extend((6 + ordinal, {**record, "packet_id": 3}) for ordinal, record in rows.copy())
        export = self.export(rows, manifest)
        with support.retained_parquet_readers() as readers:
            with self.assertRaisesRegex(tool.IntegrityError, "f32 typed/raw mismatch"):
                tool.extract(export, hash_inputs=False, timeline_only=True)
            self.assertTrue(readers)
            self.assertTrue(all(reader.closed for reader in readers))

    def test_a_delta_sum_that_overflows_f32_is_invalid_not_a_crash(self):
        data = fixture("MulticastNotifyHeal",
                       sections=[(1, 50.0, 3e38, True), (2, 50.0, 3e38, True)],
                       scalar_override=0.0)
        result = parse_fixture(data)
        self.assertEqual(result["section_state"]["status"], "invalid")
        self.assertIn("delta sum overflows f32", result["section_state"]["error"])
        self.assertIn("array_validation_failed", result["ambiguity_reasons"])

    def test_legacy_outer_handles_are_matched_by_exact_name_and_checksum(self):
        for route, legacy in (("MulticastNotifyHeal", 3), ("MulticastNotifyOverhealDecay", 4),
                              ("MulticastSectionLifeChange", 5)):
            with self.subTest(route=route):
                route, rows, manifest = fixture(route)
                for _, r in rows:
                    r["handle"] = legacy
                manifest["net_field_export_groups"][0]["fields"][0]["handle"] = legacy
                result = parse_fixture((route, rows, manifest))
                self.assertEqual(result["schema_errors"], [])
                self.assertTrue(result["section_state"]["eligible_for_state_comparison"])

    def test_damage_shift_is_scoped_to_build_and_rpc(self):
        for build in (
            "++Ares-Core+release-13.10",
            "++Ares-Core+release-13.11",
            "++Ares-Core+release-china-13.11",
            "++Ares-Core+release-13.09",
        ):
            for route in RULES:
                with self.subTest(build=build, route=route):
                    shifted = "Damage_" in route and not build.endswith("13.09")
                    result = parse_fixture(fixture(route, build=build, shifted=shifted))
                    self.assertEqual(result["schema_errors"], [])
                    state = result["section_state"]
                    self.assertTrue(state["eligible_for_state_comparison"])
                    if shifted:
                        self.assertEqual(state["scalar"], 10.0)
                        self.assertTrue(state["relation"]["matches_iterative_f32"])
                        self.assertEqual(state["sections"][0]["delta_life"], -10.0)

    def test_shifted_damage_requires_exact_branch_and_checksums(self):
        route = "MulticastNotifyDamage_Point"
        for build in (None, "13.11", "++Ares-Core+release-13.11-extra", "++Ares-Core+release-13.12"):
            with self.subTest(build=build):
                result = parse_fixture(fixture(route, build=build, shifted=True))
                self.assertFalse(result["section_state"]["eligible_for_state_comparison"])
                self.assertIn("unsupported damage array layout for replay build",
                              [e["error"] for e in result["schema_errors"]])
        data = fixture(route, build="++Ares-Core+release-13.11", shifted=True)
        data[2]["net_field_export_groups"][1]["fields"][4]["compatible_checksum"] ^= 1
        result = parse_fixture(data)
        self.assertFalse(result["section_state"]["eligible_for_state_comparison"])
        self.assertEqual(result["schema_errors"][0]["error"], "section child declaration/handle differs")

    def test_legacy_damage_bits_stay_invalid_with_shifted_declaration(self):
        route = "MulticastNotifyDamage_Base"
        _, legacy_rows, _ = fixture(route)
        _, _, manifest = fixture(route, build="++Ares-Core+release-13.10", shifted=True)
        result = parse_fixture((route, legacy_rows, manifest))
        self.assertEqual(result["schema_errors"], [])
        self.assertEqual(result["section_state"]["error"], "unexpected nested handle 10")
        self.assertFalse(result["section_state"]["eligible_for_state_comparison"])

    def test_cli_reports_wrong_damage_layout_and_retains_source(self):
        route, rows, manifest = fixture("MulticastNotifyDamage_Base", build="++Ares-Core+release-13.11")
        export = self.export(rows, manifest)
        out = export / "sections.json"
        code, stdout, stderr = support.run_cli(tool.main, "--export", export, "--out", out)
        self.assertEqual(code, 0, stderr)
        self.assertIn("invalid arrays=1", stdout)
        self.assertIn("unsupported damage array layout for replay build", stdout)
        document = json.loads(out.read_text(encoding="utf-8"))
        self.assertEqual(document["counts"]["invalid_reasons"]["section child declaration/handle differs"], 1)
        self.assertEqual(len(document["observations"][0]["source_rows"]), len(rows))
        self.assertEqual(set(document["route_declarations"][route]), {"outer", "parameters"})

    def test_only_canonical_array_indexes_and_names_authorize_state(self):
        for label in ("[00].ChangedComponent", "[\u0660].ChangedComponent", "[0].ChangedComponent\n",
                      "[" + "0" * 5000 + "].ChangedComponent"):
            data = fixture()
            child = data[1][1][1]
            child["field_name"] = child["field_name"].split("[")[0] + label
            with self.subTest(label=label[:25]):
                result = parse_fixture(data)
                self.assertFalse(result["section_state"]["eligible_for_state_comparison"])
                self.assertEqual(result["source_rows"][1]["field_name"], child["field_name"])

    def test_nonminimal_parent_and_high_padding_bits_are_invalid(self):
        for malformed in ("index", "padding"):
            data = fixture()
            parent = data[1][-1][1]
            raw = parent["raw_bits"]
            if malformed == "index":
                parent["raw_bits"] = raw[:1] + b"\x03\0" + raw[2:]
                parent["bit_count"] += 8
            else:
                self.assertNotEqual(parent["bit_count"] % 8, 0)
                parent["raw_bits"] = raw[:-1] + bytes([raw[-1] | 128])
            with self.subTest(malformed=malformed):
                self.assertEqual(parse_fixture(data)["section_state"]["status"], "invalid")

    def test_shared_actor_and_component_guid_is_invalid_for_state(self):
        route, rows, manifest = fixture()
        for _, row in rows:
            row["object_net_guid"] = row["actor_net_guid"]
        for records in (rows, as_tuples(rows)):
            with self.subTest(type=type(records[0][1])):
                result = parse_fixture((route, records, manifest))
                self.assertTrue(result["schema_errors"])
                self.assertFalse(result["section_state"]["eligible_for_state_comparison"])

    def test_coordinate_aliases_and_missing_clocks_cannot_authorize_state(self):
        for name in (*tool.COORDINATE_COLUMNS[:5], "handle", "compatible_checksum"):
            for value in (None, -1, 2**32, float(fixture()[1][0][1][name])):
                if value is None and name == "object_net_guid":
                    continue
                data = fixture()
                for _, r in data[1]:
                    if name != "compatible_checksum" or r["compatible_checksum"] is not None:
                        r[name] = value
                for rows in (data[1], as_tuples(data[1])):
                    with self.subTest(name=name, value=value, packed=isinstance(rows[0][1], tuple)):
                        result = parse_fixture((data[0], rows, data[2]))
                        self.assertTrue(result["schema_errors"])
                        self.assertFalse(result["section_state"]["eligible_for_state_comparison"])

    def test_reset_never_treats_an_unrelated_parameter_as_a_scalar(self):
        route, rows, manifest = fixture("MulticastSectionLifeChange")
        for name in ("AnotherRoute.LifeResult", None, 123):
            bad = dict(rows[-1][1], field_name=name)
            items = [*rows, (len(rows), bad)]
            for group in (items, as_tuples(items)):
                with self.subTest(name=name, tuples=group is not items):
                    observation = parse_fixture((route, group, manifest))
                    self.assertTrue(observation["schema_errors"])
                    self.assertFalse(observation["section_state"]["eligible_for_state_comparison"])
                    self.assertEqual(observation["source_rows"][-1]["field_name"], name)

    def test_group_identifiers_cannot_coerce_row_coordinates(self):
        route, rows, manifest = fixture()
        identity = tool.coordinate_key(rows[0][1])
        for i in (0, 1, 2, 3, 4, 6):
            wrong = (*identity[:i], float(identity[i]), *identity[i + 1:])
            with self.subTest(index=i):
                item = tool.parse_group(route, wrong, rows, {}, 1, tool.declarations(manifest))
                self.assertTrue(item["schema_errors"])
                self.assertFalse(item["section_state"]["eligible_for_state_comparison"])

    def test_duplicate_route_name_or_checksum_cannot_shadow_an_exact_outer_entry(self):
        for change in ({"name": "Foreign"}, {"compatible_checksum": 0}):
            _, _, manifest = fixture()
            fields = manifest["net_field_export_groups"][0]["fields"]
            fields.append(dict(fields[0], handle=83, **change))
            with self.subTest(change=change), self.assertRaisesRegex(ValueError, "outer"):
                tool.declarations(manifest)

    def test_all_five_complete_raw_arrays_match(self):
        for route in RULES:
            with self.subTest(route=route):
                result = parse_fixture(fixture(route))
                self.assertEqual(result["schema_errors"], [])
                self.assertEqual(result["ambiguity_reasons"], [])
                self.assertTrue(result["section_state"]["eligible_for_state_comparison"])
                self.assertEqual(result["section_state"]["sections"][0]["life_result"], 50.0)

    def test_changed_member_crc_does_not_authorize_state(self):
        data = fixture()
        data[2]["net_field_export_groups"][1]["fields"][2]["compatible_checksum"] ^= 1
        result = parse_fixture(data)
        self.assertTrue(result["schema_errors"])
        self.assertFalse(result["section_state"]["eligible_for_state_comparison"])

    def test_matching_forged_parent_crc_and_declaration_are_rejected(self):
        data = fixture()
        data[1][-1][1]["compatible_checksum"] ^= 1
        data[2]["net_field_export_groups"][1]["fields"][0]["compatible_checksum"] ^= 1
        self.assertFalse(parse_fixture(data)["section_state"]["eligible_for_state_comparison"])

    def test_unknown_child_is_retained_invalid(self):
        data = fixture()
        data[1][1][1]["field_name"] = "MulticastNotifyHeal.LifeChangeBySection[0].Unknown"
        result = parse_fixture(data)
        self.assertEqual(result["section_state"]["error"], "unknown section child name")

    def test_actual_parent_child_raw_mismatch_is_rejected(self):
        data = fixture()
        data[1][2][1].update(raw_bits=struct.pack("<f", 51.0), value_f64=51.0)
        result = parse_fixture(data)
        self.assertEqual(result["section_state"]["status"], "invalid")
        self.assertEqual(result["section_state"]["error"], "parent/child raw mismatch")

    def test_orphan_children_are_not_parentless_rpc(self):
        route, rows, manifest = fixture()
        result = parse_fixture((route, rows[:-1], manifest))
        self.assertEqual(result["section_state"]["error"], "orphan section children without parent")

    def test_strict_bool_raw_typed_mismatch(self):
        for key, value in (("value_bool", 1), ("bit_count", True), ("bit_count", 1.0)):
            with self.subTest(key=key, value=value):
                data = fixture()
                data[1][4][1][key] = value
                self.assertEqual(parse_fixture(data)["section_state"]["error"], "bool typed/raw mismatch")

    def test_reordering_children_changes_wire_order(self):
        route, rows, manifest = fixture()
        rows[1], rows[2] = (1, rows[2][1]), (2, rows[1][1])
        result = parse_fixture((route, rows, manifest))
        self.assertEqual(result["section_state"]["error"], "child physical order differs from parent wire order")

    def test_physical_gap_preserves_wire_order_but_rejects_contiguity(self):
        route, rows, manifest = fixture()
        rows = [(o + (1 if o >= 3 else 0), r) for o, r in rows]
        result = parse_fixture((route, rows, manifest))
        self.assertEqual(result["section_state"]["error"], "children are not contiguous immediately before parent")

    def test_duplicate_ordinals_order_by_ordinal_not_payload(self):
        route, rows, manifest, token = self.respawn_fixture()
        for label, extra in (
            ("child", [(1, token)]),
            ("payload", [(20, token), (20, {**token, "value_i64": 0})]),
        ):
            for tuples in (False, True):
                with self.subTest(kind=label, tuples=tuples):
                    changed = [*rows, *extra]
                    if tuples:
                        changed = as_tuples(changed)
                    result = parse_fixture((route, changed, manifest))
                    self.assertEqual(result["section_state"]["status"], "validated_array")
                    self.assertIn("invalid_physical_row_order", result["ambiguity_reasons"])
                    self.assertFalse(result["section_state"]["eligible_for_state_comparison"])

    def test_noncomparable_ordinals_are_invalid_not_type_errors(self):
        route, rows, manifest = fixture()
        for label, changed in (
            ("mixed", [(("x" if i == 1 else o), r) for i, (o, r) in enumerate(rows)]),
            ("none", [(None, r) for _, r in rows]),
            ("str", [(chr(97 + i), r) for i, (_, r) in enumerate(rows)]),
        ):
            for tuples in (False, True):
                with self.subTest(kind=label, tuples=tuples):
                    group = as_tuples(changed) if tuples else changed
                    result = parse_fixture((route, group, manifest))
                    self.assertEqual(result["section_state"]["status"], "invalid")
                    self.assertEqual(result["section_state"]["error"], "invalid physical row order")
                    self.assertIn("invalid_physical_row_order", result["ambiguity_reasons"])

    def test_extract_rejects_unsortable_ordinals_without_type_errors(self):
        _, rows, manifest, token = self.respawn_fixture()
        export = self.export(rows, manifest)
        for label, changed in (
            ("duplicate", [*rows, (20, token), (20, {**token, "value_i64": 0})]),
            ("mixed", [(("x" if i == 1 else o), r) for i, (o, r) in enumerate(rows)]),
            ("none", [(None, r) for _, r in rows]),
        ):
            with self.subTest(kind=label):
                def altered(path, columns, *, as_tuple=False):
                    yield from ((o, tuple(r[name] for name in tool.FIELDS)) for o, r in changed)
                with mock.patch.object(tool, "selected_rows", altered):
                    result = tool.extract(export, hash_inputs=False, timeline_only=True)
                observation = result["observations"][0]
                self.assertIn("invalid_physical_row_order", observation["ambiguity_reasons"])
                self.assertFalse(observation["section_state"]["eligible_for_state_comparison"])

    def test_changed_coordinates_do_not_authorize_state(self):
        for name in tool.COORDINATE_COLUMNS:
            with self.subTest(name=name):
                data = fixture()
                data[1][2][1][name] = 999
                result = parse_fixture(data)
                self.assertIn({"source_row": 2, "error": "row coordinate differs from group"},
                              result["schema_errors"])
                self.assertFalse(result["section_state"]["eligible_for_state_comparison"])
        data = fixture()
        del data[1][2][1]["object_net_guid"]
        self.assertFalse(parse_fixture(data)["section_state"]["eligible_for_state_comparison"])
        for _, row in data[1]:
            if "object_net_guid" in row:
                row["object_net_guid"] = None
        self.assertTrue(parse_fixture(data)["section_state"]["eligible_for_state_comparison"])

    def test_unknown_and_known_nonhealth_and_ambiguous_health(self):
        data = fixture()
        self.assertEqual(parse_fixture(data, {})["section_state"]["health_section_status"], "unknown_section_identity")
        self.assertEqual(parse_fixture(data, {1: "NotHealthDamageSection"})["section_state"]["health_section_status"], "array_without_health_section")
        two = fixture(sections=[(1, 10.0, 1.0, True), (2, 20.0, 1.0, True)])
        self.assertEqual(parse_fixture(two, {1: "HealthDamageSection", 2: "HealthDamageSection"})["section_state"]["health_section_status"], "multiple_exact_health_sections")

    def test_two_slots_cannot_claim_one_interpreted_top_level_parameter(self):
        for route in RULES:
            for name in RULES[route][2:4]:
                if name is None:
                    continue
                _, _, manifest = fixture(route)
                fields = manifest["net_field_export_groups"][1]["fields"]
                fields.append(dict(next(f for f in fields if f["name"] == name), handle=80))
                with self.subTest(route=route, name=name), self.assertRaisesRegex(tool.InputError, "duplicate"):
                    tool.declarations(manifest)

    def test_unrelated_repeated_parameter_identities_are_preserved(self):
        route, rows, manifest = fixture()
        fields = manifest["net_field_export_groups"][1]["fields"]
        for handle in (70, 71):
            fields.append({"handle": handle, "name": "Opaque", "compatible_checksum": 1234})
        self.assertEqual(len(tool.declarations(manifest)[route]["parameters"]), 8)
        self.assertTrue(parse_fixture((route, rows, manifest))["section_state"]["eligible_for_state_comparison"])

    def test_duplicate_outer_handle_is_rejected(self):
        data = fixture()
        fields = data[2]["net_field_export_groups"][0]["fields"]
        fields.append(copy.deepcopy(fields[0]))
        with self.assertRaisesRegex(tool.InputError, "duplicate outer declaration handle"):
            tool.declarations(data[2])

    def test_malformed_declaration_objects_fail_controlled(self):
        for label, mutate in (
            ("group", lambda m: m.update(net_field_export_groups=[1])),
            ("outer field", lambda m: m["net_field_export_groups"][0]["fields"].__setitem__(0, 1)),
            ("route field", lambda m: m["net_field_export_groups"][1]["fields"].__setitem__(0, 1)),
        ):
            with self.subTest(label=label):
                _, rows, manifest = fixture()
                mutate(manifest)
                export = self.export(rows, manifest)
                out = export / "sections.json"
                self.assert_export_refused(tool.main, export, out)

    def test_aliased_declarations_fail_before_receipt(self):
        cases = (
            ("outer float handle", lambda g: g[0]["fields"][0].update(handle=6.0)),
            ("missing parameter handle", lambda g: g[1]["fields"][0].pop("handle")),
            ("parameter bool handle", lambda g: g[1]["fields"][0].update(handle=True)),
            ("parameter float handle", lambda g: g[1]["fields"][5].update(handle=0.0)),
            ("parameter float checksum", lambda g: g[1]["fields"][0].update(compatible_checksum=163390906.0)),
            ("parameter bool checksum", lambda g: g[1]["fields"][5].update(compatible_checksum=True)),
        )
        for label, mutate in cases:
            with self.subTest(label=label):
                _, rows, manifest = fixture()
                mutate(manifest["net_field_export_groups"])
                with self.assertRaises(ValueError):
                    tool.declarations(manifest)
                export = self.export(rows, manifest)
                out = export / "sections.json"
                self.assert_export_refused(tool.main, export, out)

    def test_omitted_declaration_fields_keep_legacy_behavior(self):
        _, _, manifest = fixture()
        groups = manifest["net_field_export_groups"]
        groups[0]["fields"].append({"handle": 100})
        groups[1].pop("fields")
        self.assertEqual(tool.declarations(manifest)["MulticastNotifyHeal"]["parameters"], [])
        _, _, manifest = fixture()
        groups = manifest["net_field_export_groups"]
        groups[1]["fields"][5].pop("compatible_checksum")
        parameters = tool.declarations(manifest)["MulticastNotifyHeal"]["parameters"]
        self.assertEqual((parameters[0]["handle"], parameters[0]["compatible_checksum"]), (0, None))

    def test_f32_rejects_conflicting_typed_column_and_preserves_signed_zero(self):
        wire = struct.pack("<f", -0.0)
        self.assertEqual(struct.pack("<f", tool.f32(row("x", wire, 32, value_f64=-0.0))), wire)
        with self.assertRaises(tool.IntegrityError):
            tool.f32(row("x", wire, 32, value_f64=0.0))
        with self.assertRaises(tool.InputError):
            tool.f32(row("x", wire, 32, value_f64=-0.0, value_i64=0))
        # A typed value that rounds to the wire f32 is still not that value.
        with self.assertRaises(tool.IntegrityError):
            tool.f32(row("x", struct.pack("<f", 1.0), 32, value_f64=1.0 + 1e-9))

    def test_a_typed_raw_conflict_in_a_group_stops_the_parse(self):
        data = fixture()
        data[1][0][1]["value_f64"] = 2.0
        with self.assertRaises(tool.IntegrityError):
            parse_fixture(data)

    def test_parentless_rpc_is_visible_not_missing_health(self):
        scalar = row("MulticastNotifyHeal.HealTaken", struct.pack("<f", 5.0), 32,
                     compatible_checksum=1894010429, value_f64=5.0)
        declared = {route: {"_fields": {}, "outer": {"name": route, "compatible_checksum": tool.ROUTES[route][1]}} for route in tool.ROUTES}
        declared["MulticastNotifyHeal"]["_fields"] = {0: ("HealTaken", 1894010429)}
        got = tool.parse_group("MulticastNotifyHeal", (1,2,3,4,5,tool.OUTER_GROUP,6), [(9, scalar)], {}, 1, declared)
        self.assertEqual(got["section_state"]["status"], "parentless_rpc")
        self.assertEqual(got["section_state"]["scalar"], 5.0)
        self.assertEqual(got["source_rows"][0]["physical_row_ordinal"], 9)

    def test_parent_child_payload_mismatch_is_retained_invalid(self):
        # A valid-looking parent with no emitted flattened leaf cannot silently
        # become a zero section array.
        parent = row("MulticastNotifyHeal.LifeChangeBySection", packed(1, 1, 3, 8, 2, 0, 0), 56,
                     compatible_checksum=163390906)
        declared = {route: {"_fields": {}, "outer": {"name": route, "compatible_checksum": tool.ROUTES[route][1]}} for route in tool.ROUTES}
        declared["MulticastNotifyHeal"]["_fields"] = {1: ("LifeChangeBySection", 163390906)}
        got = tool.parse_group("MulticastNotifyHeal", (1,2,3,4,5,tool.OUTER_GROUP,6), [(4, parent)], {}, 1, declared)
        self.assertEqual(got["section_state"]["status"], "invalid")
        self.assertIn("array_validation_failed", got["ambiguity_reasons"])

    def test_packed_reference_requires_exact_typed_value(self):
        payload = packed(60)
        with self.assertRaises(tool.IntegrityError):
            tool.reference(row("x", payload, 8, value_i64=61))

    def test_invalid_scalar_and_reference_buffers_are_input_errors(self):
        for bad in (1, 1.5, "xxxx"):
            for parse in (tool.f32, tool.reference):
                with self.subTest(bad=bad, parse=parse.__name__), self.assertRaises(tool.InputError):
                    parse(row("x", bad, 32, value_f64=0.0))

    def test_tuple_rows_match_dict_parse_for_all_routes_and_errors(self):
        for route in RULES:
            with self.subTest(route=route):
                route, rows, manifest = fixture(route)
                declared = tool.declarations(manifest)
                key = tuple(rows[0][1][name] for name in tool.COORDINATE_COLUMNS)
                paths = {1: tool.HEALTH_SECTION_PATH}
                self.assertEqual(
                    tool.parse_group(route, key, rows, paths, 1, declared),
                    tool.parse_group(route, key, as_tuples(rows), paths, 1, declared))
        route, rows, manifest = fixture()
        declared = tool.declarations(manifest)
        key = tuple(rows[0][1][name] for name in tool.COORDINATE_COLUMNS)
        paths = {1: tool.HEALTH_SECTION_PATH}
        def outcome(group_rows):
            try:
                return ("ok", tool.parse_group(route, key, group_rows, paths, 1, declared))
            except tool.InputError as error:
                return ("error", type(error), str(error))
        for name, change in (
            ("bool", lambda rs: rs[4][1].update(value_bool=1)),
            ("f32", lambda rs: rs[0][1].update(value_f64=-1.0)),
            ("reference", lambda rs: rs[1][1].update(value_i64=61)),
            ("null", lambda rs: rs[2][1].update(value_f64=None)),
        ):
            with self.subTest(error=name):
                changed = copy.deepcopy(rows)
                change(changed)
                self.assertEqual(outcome(changed),
                                 outcome(as_tuples(changed)))

    def test_tuple_extraction_matches_dictionary_encoding_and_nulls(self):
        route, items, manifest = fixture()
        rows = [(o, {**item, "packet_id": 1}) for o, item in items]
        rows.append((len(rows), {**rows[0][1], "object_net_guid": None,
                                 "value_f64": None, "value_str": None, "packet_id": 2}))
        export = self.export(rows, manifest)
        plain = tool.extract(export, hash_inputs=False)
        table = support.dictionary_columns(support.read_parquet(export / "fields.parquet"),
                                           "field_name", "group_path")
        pq.write_table(table, export / "fields.parquet")
        self.assertEqual(plain, tool.extract(export, hash_inputs=False))

    def test_malformed_selected_raw_bits_fail_controlled(self):
        _, _, manifest, token = self.respawn_fixture()
        for bad in ("not-bytes", 1.5):
            with self.subTest(raw_bits=bad):
                export = self.export([(0, token)], manifest)
                support.replace_column_value(export / "fields.parquet", "raw_bits", bad)
                with self.assertRaises(ValueError):
                    tool.extract(export, hash_inputs=False)
        export = self.export([(0, {**token, "raw_bits": None})], manifest)
        result = tool.extract(export, hash_inputs=False)
        self.assertIsNone(result["observations"][0]["raw_lifecycle_tokens"]["RespawnNumber"][0]["raw_bits_hex"])

    def test_missing_optional_column_keeps_tuple_order_and_physical_ordinals(self):
        _, items, manifest = fixture()
        export = self.export(items, manifest)
        path = export / "fields.parquet"
        complete = tool.extract(export, hash_inputs=False)
        table = support.read_parquet(path).drop(["value_str"])
        pq.write_table(table.select(table.column_names[::-1]), path, row_group_size=2)
        with support.retained_parquet_readers() as readers:
            result = tool.extract(export, hash_inputs=False)
            self.assertEqual(sum(r.test_path == str(path) for r in readers), 2)
            self.assertTrue(all(r.closed for r in readers))
        self.assertEqual(result, complete)
        self.assertEqual(result["counts"]["main_coordinate_groups"], 1)
        self.assertIsNone(result["observations"][0]["source_rows"][0]["value_str"])
