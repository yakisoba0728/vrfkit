"""Synthetic ActiveGameplayEffects windows. All names and IDs are invented."""
import json
import struct
import unittest

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase, run_cli
from check_checksum_types import chain_checksum
import extract_gameplay_effects as extract
import gameplay_effects as gas
from wire_bits import WireError
from wire_fixtures import BitWriter, FIELD_SCHEMA, CHECKPOINT_FIELD_SCHEMA, field_row


ROOT = (("ActiveGameplayEffects", "FActiveGameplayEffectsContainer"),
        ("GameplayEffects_Internal", "TArray"), ("GameplayEffects_Internal", "FActiveGameplayEffect"))
SPEC = (*ROOT, ("Spec", "FGameplayEffectSpec"))
MODIFIED = (*SPEC, ("ModifiedAttributes", "TArray"),
            ("ModifiedAttributes", "FGameplayEffectModifiedAttribute"))
ATTR = (*MODIFIED, ("Attribute", "FGameplayAttribute"))
MODIFIER = (*SPEC, ("Modifiers", "TArray"), ("Modifiers", "FModifierSpec"))
CHAINS = {
    26: (SPEC, "Def", "UGameplayEffect*"), 27: (SPEC, "ModifiedAttributes", "TArray"),
    28: (ATTR, "AttributeName", "FString"), 29: (ATTR, "Attribute", "TFieldPath"),
    30: (ATTR, "AttributeOwner", "UStruct*"), 31: (MODIFIED, "TotalMagnitude", "float"),
    33: (SPEC, "Duration", "float"), 34: (SPEC, "Period", "float"),
    35: (SPEC, "ChanceToApplyToTarget", "float"), 36: (SPEC, "DynamicGrantedTags", "FGameplayTagContainer"),
    37: (SPEC, "DynamicAssetTags", "FGameplayTagContainer"), 38: (SPEC, "Modifiers", "TArray"),
    39: (MODIFIER, "EvaluatedMagnitude", "float"), 41: (SPEC, "StackCount", "int32"),
    42: (SPEC, "GrantedAbilitySpecs", "TArray"), 45: (SPEC, "EffectContext", "FGameplayEffectContextHandle"),
    46: (SPEC, "Level", "float"), 47: (ROOT, "PredictionKey", "FPredictionKey"),
    48: (ROOT, "GrantedAbilityHandles", "TArray"), 51: (ROOT, "StartServerWorldTime", "float"),
}
DECLARED = {h: (name, chain_checksum([*parents, (name, typ)]))
            for h, (parents, name, typ) in CHAINS.items()}
SCHEMA = gas.Schema(DECLARED, ("ActiveGameplayEffects", 1607966964), 37)
BUILD = "++Ares-Core+release-13.11"
GROUP = "/Script/ShooterGame.AresAbilitySystemComponent"
CNC = GROUP + "_ClassNetCache"


def number(value):
    return BitWriter().raw(struct.pack("<f", value), 32)


def string(value):
    data = value.encode() + b"\0"
    return BitWriter().write(len(data), 32).raw(data, 8 * len(data))


def members(entries):
    out = BitWriter()
    for handle, bits in entries:
        out.packed(handle + 1).packed(len(bits)).extend(bits)
    return out.packed(0)


def attributes(name="Example", owner=333):
    path = BitWriter().write(1, 32).write(0, 1).extend(string(name)).write(0, 32).packed(owner)
    record = members([(28, string("Example")), (29, path),
                      (30, BitWriter().packed(333)), (31, number(-0.25))])
    return BitWriter().packed(1).packed(1).extend(record).packed(0)


def fields(start=20.5):
    mods = BitWriter().packed(2)
    for i, value in enumerate((0.5, -1.0)):
        mods.packed(i + 1).extend(members([(39, number(value))]))
    mods.packed(0)
    context = (BitWriter().write(3, 9).write(3, 7).packed(80).packed(300)
               .write(3, 2).write(2, 32).packed(34000))
    return {26: BitWriter().packed(321), 27: attributes(),
            33: number(2.5), 34: number(0.125), 35: number(1.0),
            36: BitWriter().write(1, 1), 37: BitWriter().write(1, 1),
            38: mods, 41: BitWriter().write(3, 32), 42: BitWriter().packed(0).packed(0),
            45: context, 46: number(1.25), 47: BitWriter().write(0, 2),
            48: BitWriter().packed(0).packed(0), 51: number(start)}


def body(key=2, base=0, changes=None, deleted=()):
    if changes is None:
        changes = [(7, fields().items())]
    bits = (BitWriter().write(1, 1).write(key, 32).write(base, 32)
            .write(len(deleted), 32).write(len(changes), 32))
    for rid in deleted:
        bits.write(rid, 32)
    for rid, entries in changes:
        bits.write(rid, 32).extend(members(entries))
    return bits


def tail(data, handle=1):
    return BitWriter().write(handle, 6).packed(len(data)).extend(data)


def read(bits, *, wrapped=False, schema=SCHEMA):
    return gas.decode(*bits.to_bytes(), schema, wrapped=wrapped)


class DecoderTests(unittest.TestCase):
    def test_attribute_names_link_only_unique_adjacent_leaves_in_the_same_scope(self):
        name = "Example"
        base, current = [(leaf, chain_checksum([(name, "FGameplayAttributeData"), (leaf, "float")]))
                         for leaf in ("BaseValue", "CurrentValue")]
        declared = {None: {4: base, 5: current}, 0: {4: base}, 1: {5: current},
                    2: {4: base, 5: current, 6: base}, 3: {4: base, 7: current}, 4: {8: base, 9: current}}
        witnessed = {i: {name} for i in (None, 0, 1, 2, 3)}
        (binding,) = extract.attribute_bindings(declared, witnessed)
        self.assertEqual(binding["population"], "fields")
        self.assertEqual(binding["leaves"]["CurrentValue"]["handle"], 5)
        self.assertEqual(binding["attribute_name"], name)

    def test_declarations_reproduce_the_full_struct_chain(self):
        self.assertEqual(len(DECLARED), 20)
        self.assertEqual(DECLARED, gas.MEMBERS)
        for h, (parents, name, typ) in CHAINS.items():
            self.assertNotEqual(chain_checksum([*parents[:-1], (name, typ)]), gas.MEMBERS[h][1])

    def test_update_values_and_tail_are_equal(self):
        data = body(deleted=(4, 5))
        result = read(data)
        self.assertEqual(result, read(tail(data), wrapped=True))
        self.assertEqual(result["deleted_replication_ids"], [4, 5])
        self.assertEqual(result["changed_items"], [{
            "replication_id": 7, "definition_net_guid": 321, "duration": 2.5, "period": 0.125,
            "level": 1.25, "chance_to_apply_to_target": 1.0, "start_server_world_time": 20.5,
            "stack_count": 3, "evaluated_magnitudes": [0.5, -1.0],
            "modified_attributes": [{"name": "Example", "owner_net_guid": 333, "total_magnitude": -0.25}],
            "context": {"source_net_guid": 80, "causer_net_guid": 300, "extra_word": 2,
                        "associated_net_guid": 34000},
        }])

    def test_missing_nested_declarations_are_allowed_only_for_empty_arrays(self):
        m = fields()
        sparse = gas.Schema({k: v for k, v in DECLARED.items() if k not in (28, 29, 30, 31, 39)},
                            SCHEMA.active, 37)
        with self.assertRaisesRegex(WireError, "member_declaration_28"):
            read(body(), schema=sparse)
        m[27] = BitWriter().write(0, 16)
        with self.assertRaisesRegex(WireError, "member_declaration_39"):
            read(body(changes=[(1, m.items())]), schema=sparse)
        m[38] = BitWriter().write(0, 16)
        m[45] = BitWriter().write(3, 18)
        item = read(body(changes=[(1, m.items())]), schema=sparse)["changed_items"][0]
        self.assertFalse(item["modified_attributes"] or item["evaluated_magnitudes"])
        self.assertTrue(all(v is None for v in item["context"].values()))

    def test_compatible_checksum_and_name_gate_every_serialized_member(self):
        for h, (name, checksum) in DECLARED.items():
            for wrong in ((name, checksum ^ 1), ("Wrong", checksum)):
                with self.subTest(handle=h, wrong=wrong), self.assertRaisesRegex(WireError, "member_declaration"):
                    read(body(), schema=gas.Schema({**DECLARED, h: wrong}, SCHEMA.active, 37))
        for active, slots in ((("Other", 1607966964), 37), (("ActiveGameplayEffects", 0), 37),
                              (SCHEMA.active, 38), (SCHEMA.active, None)):
            with self.assertRaisesRegex(WireError, "cnc_"):
                read(body(), schema=gas.Schema(DECLARED, active, slots))

    def test_bad_paths_widths_float_and_flags_reject_the_whole_delta(self):
        for handle, value in (
                (26, BitWriter().packed(0)), (26, BitWriter().packed(322)),
                (45, BitWriter().write(3, 9).write(1, 7).packed(0).write(0, 2)),
                (45, BitWriter().write(3, 9).write(0, 7).write(2, 2).packed(80)),
                (26, BitWriter().write(1, 8).write(0, 8)), (27, attributes(name="Another")),
                (27, attributes(owner=335)), (33, number(float("inf"))), (37, BitWriter().write(0, 1)),
                (38, BitWriter().packed(1).packed(0)), (41, BitWriter().write(3, 31)),
                (42, BitWriter().packed(1).packed(0)), (45, BitWriter().write(3, 9).write(4, 7).write(0, 2)),
                (47, BitWriter().write(1, 2)), (48, BitWriter().packed(0).packed(1))):
            bad = {**fields(), handle: value}
            with self.subTest(handle=handle), self.assertRaises(WireError):
                read(body(changes=[(1, fields().items()), (2, bad.items())]))
        for h in fields():
            bad = fields()
            bad[h].write(0, 1)
            with self.subTest(suffix=h), self.assertRaises(WireError):
                read(body(changes=[(1, bad.items())]))

    def test_unused_high_bits_must_be_zero_for_native_and_wrapped_deltas(self):
        for bits, wrapped in ((body(changes=[], deleted=[7]), False), (tail(body()), True)):
            raw, width = bits.to_bytes()
            self.assertNotEqual(width % 8, 0)
            raw = raw[:-1] + bytes([raw[-1] | 128])
            with self.subTest(wrapped=wrapped), self.assertRaisesRegex(WireError, "padding"):
                gas.decode(raw, width, SCHEMA, wrapped=wrapped)

    def test_residual_bits_are_deferred_within_items_but_not_within_arrays(self):
        outer = fields()
        outer[26].write(0, 1)
        outer[33] = number(float("inf"))
        with self.assertRaisesRegex(WireError, "nonfinite_float"):
            read(body(changes=[(1, outer.items())]))

        nested = fields()
        nested[27] = BitWriter().packed(1).packed(1).extend(members([
            (28, BitWriter().extend(string("Example")).write(0, 1)),
            (29, BitWriter().write(1, 32).write(0, 1).extend(string("Example"))
             .write(0, 32).packed(333)),
            (30, BitWriter().packed(333)), (31, number(-0.25))])).packed(0)
        nested[51] = number(float("inf"))
        with self.assertRaisesRegex(WireError, "residual_bits"):
            read(body(changes=[(1, nested.items())]))

        array = fields()
        array[27].write(0, 1)
        array[33] = number(float("inf"))
        with self.assertRaisesRegex(WireError, "nonfinite_float"):
            read(body(changes=[(1, array.items())]))

    def test_conflicting_replication_ids_do_not_create_ambiguous_histories(self):
        change = (7, fields().items())
        for data in (body(changes=[], deleted=(2, 2)), body(deleted=(7,)),
                     body(changes=[change, change])):
            with self.assertRaisesRegex(WireError, "duplicate_replication_id"):
                read(data)

    def test_member_order_terminators_and_envelopes_are_exact(self):
        original = list(fields().items())
        for bad in (original[1:], original[::-1], [original[0], *original], original + [original[-1]]):
            with self.assertRaises(WireError):
                read(body(changes=[(1, bad)]))
        for wrapped in (False, True):
            bits = tail(body()) if wrapped else body()
            raw, n = bits.to_bytes()
            for m in (0, 1, 128, n - 8, n - 1):
                with self.assertRaises(WireError):
                    gas.decode(raw[:(m + 7) // 8], m, SCHEMA, wrapped=wrapped)
            with self.assertRaises(WireError):
                read(bits.write(0, 1), wrapped=wrapped)
        with self.assertRaisesRegex(WireError, "cnc_handle"):
            read(tail(body(), 0), wrapped=True)
        with self.assertRaisesRegex(WireError, "item_count"):
            read(BitWriter().write(1, 1).write(0, 64).write(5000, 32).write(0, 32))


def row(group, name, handle, bits, obj, time, **kw):
    raw, count = bits.to_bytes()
    return field_row(time_ms=time, packet_id=time, actor_net_guid=20, object_net_guid=obj,
                     channel_index=5, group_path=group, field_name=name, handle=handle,
                     raw_bits=raw, bit_count=count, **kw)


def native(bits, time=10):
    return row(CNC, "ActiveGameplayEffects", 1, bits, 32, time)


def chained(bits, time=10):
    return row(GROUP, "__vrfkit_chained_cnc_h1__", 1, bits, 30, time)


def fixture(main, snapshots=(), *, build=BUILD, wrong_outer=False, wrong_checkpoint=False,
            target="ExampleCharacter"):
    declared = [
        {"path": path, "fields": [{"handle": h, "name": n, "compatible_checksum": c}
                                  for h, (n, c) in entries.items()]}
        for path, entries in ((GROUP, DECLARED), (CNC, {1: SCHEMA.active}))]
    manifest = {"replay_build": build, "net_field_export_groups": declared}
    tables = {"fields": (main, FIELD_SCHEMA),
              "checkpoint_fields": (snapshots, CHECKPOINT_FIELD_SCHEMA)}
    groups, exported = [], []
    for i in (0, 1):
        for o, group in enumerate(declared):
            groups.append(dict(checkpoint_index=i, ordinal=o, path_name_index=9 + o,
                               group_path=group["path"], declared_slots=37 if o else 63))
            for f in group["fields"]:
                exported.append(dict(checkpoint_index=i, group_ordinal=o, path_name_index=9 + o,
                                     handle=f["handle"], rendered_name=f["name"],
                                     compatible_checksum=f["compatible_checksum"] ^
                                     int(wrong_checkpoint and not i and f["handle"] == 26)))
    tables["checkpoint_export_groups"] = (groups, None)
    tables["checkpoint_export_fields"] = (exported, None)
    for cp in (False, True):
        guids, actors = [], []
        for i in ((0, 1) if cp else (None,)):
            scope = {"checkpoint_index": i} if cp else {}
            for guid, name, outer in ((30, "AbilitiesAndBuffsComponent", 20),
                                      (32, "AresAbilitySystem", 22 if wrong_outer else 20),
                                      (34, "AbilitySystemComp", 20),
                                      (321, f"Definition{i}", 333), (333, "ExampleClass", None)):
                guids.append(dict(**scope, net_guid=guid, path=name, outer_net_guid=outer))
            actors.append(dict(**scope, event="open", actor_net_guid=80, class_path=f"Source{i}"))
            actors.append(dict(**scope, event="open", actor_net_guid=20, class_path=target))
        prefix = "checkpoint_" if cp else ""
        tables[prefix + "net_guids"] = (guids, None)
        tables[prefix + "actors"] = (actors, None)
    return manifest, tables


def write_fixture(root, manifest, tables):
    src = root / "source"
    src.mkdir()
    (src / "manifest.json").write_text(json.dumps(manifest), encoding="utf-8")
    for name, (rows, schema) in tables.items():
        pq.write_table(pa.Table.from_pylist(rows, schema=schema), src / f"{name}.parquet")
    return src


def generate(root, main, snapshots=(), *, build=BUILD, wrong_outer=False, wrong_checkpoint=False,
             target="ExampleCharacter"):
    return write_fixture(root, *fixture(main, snapshots, build=build, wrong_outer=wrong_outer,
                                        wrong_checkpoint=wrong_checkpoint, target=target))


def records(out, name):
    return [json.loads(line) for line in (out / f"{name}.ndjson").read_text(encoding="utf-8").splitlines()]


class ExportTests(TempDirTestCase):
    def test_selected_window_requires_binary_data(self):
        self.assert_rejects_nonbinary_window(extract.extract, generate(self.tmp(), [native(body())]))

    def test_optional_projections_never_bless_raw_only_fast_arrays(self):
        root = self.tmp()
        main = [dict(native(body()), **{key: value}) for key, value in (
            ("value_i64", 7), ("value_f64", 0.), ("value_bool", False), ("value_str", ""))]
        snapshot = dict(chained(body()), checkpoint_index=0, checkpoint_id="snapshot", value_i64=0)
        src = generate(root, main, [snapshot])
        doc = extract.extract(src, root / "out")
        self.assertEqual(doc["rejection_reasons"], {"effect_projection": 5})
        for record in records(root / "out", "windows"):
            self.assertIsNone(record["delta"])
            self.assertNotIn("projected", record["identity"])

    def test_reversed_updates_do_not_terminate_a_later_history(self):
        for key in ("time_ms", "packet_id"):
            root = self.tmp()
            rows = [native(body(), 10), native(body(3, 2, [], (7,)), 12)]
            rows[-1][key] = 9
            src = generate(root, rows)
            with self.subTest(key=key), self.assertRaisesRegex(ValueError, "order"):
                extract.extract(src, root / "out")
            self.assertFalse((root / "out").exists())

    def test_coercible_keys_cannot_select_a_registry_or_snapshot(self):
        for key in ("actor_net_guid", "object_net_guid", "time_ms", "packet_id", "channel_index",
                    "checkpoint_index", "handle"):
            for bad in (None, 0.):
                row = dict(chained(body()), checkpoint_id="snapshot", checkpoint_index=0)
                row[key] = None if bad is None else float(row[key])
                with self.subTest(key=key, value=bad):
                    doc = extract.observation(row, 1, "checkpoint_fields", BUILD, SCHEMA,
                                              {30: ("AbilitiesAndBuffsComponent", 20)}, {})
                    self.assertIsNone(doc["delta"])

    def test_wall_trap_whole_cnc_and_tail_require_the_specific_actor_and_envelope(self):
        cls = "/Game/Characters/Nox/S0/Ability_Q/GameObject_Nox_WallTrap.GameObject_Nox_WallTrap_C"
        for target in (cls, "Unrelated"):
            root = self.tmp()
            rows = [row("AbilitySystemComp", "__vrfkit_unresolved_class_net_cache_payload__",
                        0xffffffff, tail(body()), 34, 10),
                    row("AbilitySystemComp", "__vrfkit_unparsed_rep_layout_tail__",
                        0, tail(body(3, 2, [], (7,))), 34, 11)]
            rows.extend([dict(rows[0], object_net_guid=32), dict(rows[1], handle=1),
                         row("AbilitySystemComp", "__vrfkit_unresolved_class_net_cache_payload__",
                             0xffffffff, tail(body(), 2), 34, 13)])
            source = generate(root, rows, build="++Ares-Core+release-13.05", target=target)
            receipt = extract.extract(source, root / "out")
            self.assertEqual(receipt["counts"]["windows"], 5)
            result = records(root / "out", "windows")
            for record, original in zip(result, rows):
                self.assertEqual(bytes.fromhex(record["raw_bits_hex"]), original["raw_bits"])
            if target == cls:
                self.assertEqual([r["status"] for r in result],
                                 ["decoded", "decoded", "component_identity", "route_identity", "cnc_handle"])
                self.assertEqual(receipt["counts"]["deleted_histories"], 1)
            else:
                self.assertTrue(all(r["delta"] is None for r in result))

    def test_four_main_routes_one_history_per_component_and_two_independent_snapshots(self):
        root = self.tmp()
        first, refresh = body(), body(3, 2, [(7, fields(22.5).items())])
        delete = body(4, 3, [], (7,))
        main = [chained(first), row("AbilitiesAndBuffsComponent",
                                   "__vrfkit_unresolved_class_net_cache_payload__", 0xffffffff,
                                   tail(refresh), 30, 12),
                row("AbilitiesAndBuffsComponent", "_cnc_h1", 1, refresh, 30, 12),
                row(CNC, "ActiveGameplayEffects._h0", 1, BitWriter(), 32, 14),
                native(first, 14), row(GROUP, "__vrfkit_unparsed_rep_layout_tail__", 0, tail(refresh), 32, 16),
                native(delete, 18)]
        cps = [dict(chained(first), checkpoint_index=i, checkpoint_id="repeat") for i in (0, 1)]
        src = generate(root, main, cps)
        out = root / "out"
        result = extract.extract(src, out)
        self.assertEqual(result["input_sha256_before"], result["input_sha256_after"])
        self.assertEqual(result["counts"]["windows"], 7)
        self.assertEqual(result["counts"]["changed_items"], 6)
        self.assertEqual(result["counts"]["first_observations"], 2)
        self.assertEqual(result["counts"]["repeated_updates"], 2)
        self.assertEqual(result["counts"]["start_time_changes"], 2)
        self.assertEqual(result["counts"]["deleted_histories"], 1)
        self.assertEqual(result["counts"]["open_at_stream_end"], 1)
        self.assertFalse(result["rejection_reasons"])
        windows = records(out, "windows")
        self.assertEqual([r["physical_row_ordinal"] for r in windows], [0, 2, 4, 5, 6, 0, 1])
        self.assertEqual([r["route"] for r in windows[:4]],
                         ["chained_cnc_h1", "cnc_h1", "named", "rep_layout_tail"])
        for r, i in zip((windows[0], *windows[-2:]), (None, 0, 1)):
            item = r["delta"]["changed_items"][0]
            self.assertEqual(item["definition_path"], f"Definition{i}")
            self.assertEqual(item["context"]["source_class"], f"Source{i}")
        closed, opened = records(out, "histories")
        self.assertEqual((closed["first_time_ms"], closed["last_time_ms"], closed["delete_time_ms"]),
                         (14, 16, 18))
        self.assertEqual(opened["end_reason"], "stream_end")
        self.assertIsNone(opened["delete_time_ms"])
        self.assertEqual(result["routes"]["checkpoint_fields"]["named"]["windows"], 0)

    def test_checkpoint_schema_is_local_and_rejections_keep_raw_bits(self):
        root = self.tmp()
        cp = [dict(chained(body()), checkpoint_index=i, checkpoint_id="repeat") for i in (0, 1)]
        src = generate(root, [chained(body())], cp, wrong_checkpoint=True)
        out = root / "out"
        status, stdout, _ = run_cli(extract.main, "--export-dir", src, "--out-dir", out, prog="gas")
        self.assertEqual(status, 1)
        self.assertEqual(json.loads(stdout.splitlines()[0])["rejected"], 1)
        a, bad, b = records(out, "windows")
        self.assertEqual([a["status"], bad["status"], b["status"]],
                         ["decoded", "member_declaration_26", "decoded"])
        self.assertIsNone(bad["delta"])
        self.assertEqual(bytes.fromhex(bad["raw_bits_hex"]), cp[0]["raw_bits"])

    def test_key_gaps_rejections_and_definition_changes_do_not_join_histories(self):
        root = self.tmp()
        other = {**fields(), 26: BitWriter().packed(325)}
        rows = [native(body()), native(body(3, 2, [(7, other.items())])),
                native(body(9, 8)), native(body().write(0, 1)), native(body(10, 9, [], (7,)))]
        result = extract.extract(generate(root, rows), root / "out")
        c = result["counts"]
        self.assertEqual((c["definition_conflicts"], c["key_gaps"], c["orphan_deletions"]), (1, 2, 1))
        self.assertEqual((c["unresolved_definitions"], c["interrupted_histories"]), (1, 3))
        self.assertEqual([r["end_reason"] for r in records(root / "out", "histories")],
                         ["definition_conflict", "key_gap", "rejected_window"])

    def test_build_handle_and_component_provenance_gate_even_a_valid_body(self):
        for options, error in (({"wrong_outer": True}, "component_identity"),
                               ({"build": "++Ares-Core+release-99.99"}, "unvalidated_build")):
            root = self.tmp()
            src = generate(root, [native(body())], **options)
            result = extract.extract(src, root / "out")
            self.assertEqual(result["rejection_reasons"], {error: 1})
        root = self.tmp()
        src = generate(root, [dict(native(body()), handle=2)],
                       [dict(native(body()), checkpoint_index=0, checkpoint_id="test")])
        result = extract.extract(src, root / "out")
        self.assertEqual(result["rejection_reasons"], {"route_identity": 1, "unvalidated_stream": 1})
        with self.assertRaisesRegex(ValueError, "already exists"):
            extract.extract(src, root / "out")
        with self.assertRaisesRegex(ValueError, "outside"):
            extract.extract(src, src / "inside")

    def test_malformed_manifest_is_rejected(self):
        self.assert_rejects_bad_manifest(extract.extract, generate(self.tmp(), []))
