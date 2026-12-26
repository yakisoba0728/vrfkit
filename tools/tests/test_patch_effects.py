"""Independent polygons, movement rows and source windows for patch joins."""
import hashlib
import json
import math
import unittest

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase, read_parquet, run_cli
import extract_ground_volumes as ground
import extract_patch_effects as report
import patch_effects as patches
import test_extract_ground_volumes as cells
import test_gameplay_effects as effects
from wire_bits import WireError
from wire_fixtures import field_row, malformed_windows, packed, rpc_key_aliases

CLASS = "/Game/Characters/Deadeye/S0/Ability_4/Patch_Deadeye_E_Slow_Large.Patch_Deadeye_E_Slow_Large_C"
PARENT = 100
COMPONENT = 102
TARGET = 80
DECL = {CLASS: {11: ("Owner", 1022089157), 13: ("Instigator", 220456479)}}
HULL = [[-10.0, -10.0], [10.0, -10.0], [10.0, 10.0], [-10.0, 10.0]]


def cell(item=1, status=2, active=False, points=HULL, row=6, key=1, **overrides):
    data = {"entry_index": 0, "item_index": 0, "item_id": item, "object_net_guid": COMPONENT,
            "object_outer_net_guid": PARENT, "object_path": "PatchVolume", "actor_net_guid": PARENT,
            "complete": True, "owner_class_path": CLASS, "physical_row_ordinal": row,
            "array_replication_key": key, "fields": {"Status": status, "bIsActive": active},
            "status_name": None, "hull": {"points_xy": points, "floor": 15.0, "ceiling": 80.0}}
    return {**data, **overrides}


def window(row=6, key=1, base=0, size=1):
    return {"status": "decoded_exact", "physical_row_ordinal": row,
            "identity": {"object_net_guid": COMPONENT, "actor_net_guid": PARENT, "time_ms": 100},
            "entries": [{"array_replication_key": key, "base_replication_key": base,
                         "deleted_item_ids": [], "changed_items": size}]}


def ref(name, guid, **changes):
    h, checksum = (11, 1022089157) if name == "Owner" else (13, 220456479)
    return field_row(dict(field_name=name, actor_net_guid=PARENT, group_path=CLASS, handle=h,
                          compatible_checksum=checksum, time_ms=100, packet_id=10, channel_index=4, value_i64=guid,
                          raw_bits=packed(guid), bit_count=len(packed(guid)) * 8), **changes)


class GeometryTests(unittest.TestCase):
    def test_contains_includes_edges_and_vertices_in_both_orders(self):
        for points in (HULL, HULL[::-1], HULL + HULL[:1]):
            for x, y in ((0, 0), (-10, -10), (10, 10), (10, 1), (1, -10)):
                self.assertTrue(patches.contains(points, x, y))
            for x, y in ((10.01, 9), (-30, 0), (-10.01, -10.01), (11, 10)):
                self.assertFalse(patches.contains(points, x, y))
        triangle = [[0, 0], [1, 0], [0, 1]]
        self.assertFalse(patches.contains(triangle, 0.8, 0.8))
        self.assertTrue(patches.contains(triangle, 0.5, 0.5))

    def test_false_cell_flag_and_out_of_height_position_do_not_filter_hulls(self):
        p = patches.Patch(PARENT, CLASS, 60, 900)
        p.volume(window(), [cell()])
        first = p.snapshot()
        p.volume(window(9, 2, 1), [cell(row=9, key=2, status=3)])
        for view, status in [(first, 2), (p.snapshot(), 3)]:
            hits = patches.covering(view, {"x": 9.0, "y": 3.0, "z": 130.0})
            self.assertEqual([(x["item_id"], x["status"], x["cell_active"]) for x in hits],
                             [(1, status, False)])
            self.assertEqual(hits[0]["height_above_floor"], 115.0)
            self.assertIsNone(patches.covering(view, None))
            self.assertEqual(patches.covering(view, {"x": 14.0, "y": 3.0, "z": 25.0}), [])

    def test_malformed_hull_dimensions_status_or_heights_invalidate_the_cell(self):
        for item in (cell(points=[[0, 0, 0], [1, 0], [0, 1]]), cell(points=[[0, 0], [True, 0], [0, 1]]),
                     cell(status=True), cell(status=2.0), cell(complete=1),
                     cell(hull={"points_xy": HULL, "floor": False, "ceiling": 20.})):
            patch = patches.Patch(PARENT, CLASS, 60, None)
            with self.subTest(item=item):
                with self.assertRaisesRegex(WireError, "patch_cell_shape"):
                    patch.volume(window(), [item])
                self.assertIsNone(patch.snapshot())

    def test_corrupt_item_or_key_gap_invalidates_the_whole_geometry_without_rewriting_history(self):
        for bad, bad_cells in (
                (window(9, 2, 0), [cell(row=9, key=2)]),
                (window(9, 2, 1), [cell(row=9, key=2, complete=False)]),
                (window(9, 2, 1), [cell(row=9, key=2, object_outer_net_guid=0)]),
                (window(9, 2, 1), [cell(row=8, key=2)]),
                (window(9, 2, 1), [cell(row=9, key=2, points=[[math.nan, 0], [1, 0], [0, 1]])]),
                (window(9, 2, 1, 2), [cell(row=9, key=2)]),
                (dict(window(9, 2, 1), entries=None, status="bad_window"), [])):
            p = patches.Patch(PARENT, CLASS, 60, None)
            p.volume(window(), [cell()])
            saved = p.snapshot()
            with self.assertRaises(WireError):
                p.volume(bad, bad_cells)
            self.assertEqual(len(saved), 1)
            self.assertIsNone(p.snapshot())


class SourcesTests(TempDirTestCase):
    def test_prior_body_positions_keep_physical_order_and_a_fifty_ms_limit(self):
        root = self.tmp()
        rows = [(TARGET, 1, 90), (TARGET + 2, 2, 100), (TARGET, 3, 101),
                (TARGET, 3, 101), (TARGET, 7, 125), (TARGET, 8, 200)]
        pq.write_table(pa.table({
            "character_net_guid": pa.array([a for a, _, _ in rows], type=pa.uint32()),
            "packet_id": [p for _, p, _ in rows],
            "time_ms": pa.array([t for _, _, t in rows], type=pa.uint32()),
            "pos_x": [0.0, 1.0, 2.0, 3.0, 4.0, math.inf],
            "pos_y": [0.0] * 6, "pos_z": [100.0] * 6,
        }), root / "movement.parquet")
        queries = [(TARGET, 2, 100), (TARGET, 3, 101), (TARGET, 6, 125),
                   (TARGET, 7, 175), (TARGET, 7, 176), (TARGET, 8, 201), (TARGET, 9, 98)]
        data = patches.positions(root, queries)
        self.assertEqual([v["physical_row_ordinal"] if v else None for v in data],
                         [0, 3, 3, 4, None, None, 0])
        self.assertEqual(data[3]["age_ms"], 50)

    def test_non_numeric_position_cannot_supply_a_covering_cell(self):
        root = self.tmp()
        for value in (False, "0"):
            pq.write_table(pa.table({
                "character_net_guid": [TARGET], "packet_id": [4], "time_ms": [120],
                "pos_x": [0.], "pos_y": [0.], "pos_z": [value],
            }), root / "movement.parquet")
            with self.subTest(value=value):
                self.assertEqual(patches.positions(root, [(TARGET, 5, 120)]), [None])

    def test_reference_filters_validate_every_coordinate_and_projection(self):
        for name in ("Owner", "Instigator"):
            row = ref(name, 600)
            for key, (bad,) in rpc_key_aliases([row]):
                with self.subTest(name=name, key=key), self.assertRaises(WireError):
                    report.actor_ref(bad, DECL)
            for wrong in (dict(value_bool=False), dict(value_f64=600.), dict(value_str="")):
                with self.subTest(name=name, wrong=wrong), self.assertRaises(WireError):
                    report.actor_ref(row | wrong, DECL)

    def test_actor_reference_requires_the_proper_declaration_and_typed_agreement(self):
        for name in ("Owner", "Instigator"):
            r = ref(name, 600)
            self.assertEqual(report.actor_ref(r, DECL), 600)
            for bad in (dict(r, handle=2), dict(r, compatible_checksum=0), dict(r, object_net_guid=6),
                        dict(r, raw_bits=packed(602)), dict(r, raw_bits=packed(600, 1), bit_count=24)):
                with self.assertRaises(WireError):
                    report.actor_ref(bad, DECL)
            with self.assertRaises(WireError):
                report.actor_ref(r, {})
        self.assertEqual(report.actor_ref(ref("Owner", 0), DECL), 0)


    def test_patch_actor_history_rejects_invalid_keys_and_different_channels(self):
        start = dict(event="open", class_path=CLASS, actor_net_guid=PARENT, time_ms=100, packet_id=10,
                     channel_index=2)
        end = dict(start, event="close", time_ms=105, packet_id=12)
        for key in ("actor_net_guid", "channel_index", "time_ms", "packet_id"):
            for value in (float(start[key]), True, -2, 1 << 32):
                with self.subTest(key=key, value=value), self.assertRaises(WireError):
                    patches.actors([dict(start, **{key: value})])
        for rows in ([start, dict(end, channel_index=3)], [end, start],
                     [start, dict(end, packet_id=9)], [start, dict(end, channel_index=3, event="dormant")],
                     [start, dict(start, event="dormant", time_ms=110, packet_id=11), end]):
            with self.subTest(rows=rows), self.assertRaises(WireError):
                patches.actors(rows)

    def test_damage_coordinates_cannot_alias_identifiers(self):
        declared = {patches.DAMAGE_CNC: {0: patches.DAMAGE_CALL}, patches.DAMAGE_ARGS: {5: patches.DAMAGE_PARAM}}
        row = ref("Owner", PARENT, actor_net_guid=TARGET, object_net_guid=202,
                  group_path=patches.DAMAGE_CNC, field_name=patches.DAMAGE,
                  handle=0, compatible_checksum=2455349017)
        for key, (bad,) in rpc_key_aliases([row]):
            with self.subTest(key=key), self.assertRaises(WireError):
                patches.damage_causer(bad, declared, {202: ("Damageable", TARGET)})

    def test_damage_causer_checks_both_declarations_component_and_outer(self):
        declared = {patches.DAMAGE_CNC: {0: ("MulticastNotifyDamage_Base", 3601293819)},
                    patches.DAMAGE_ARGS: {5: ("DamageCauser", 2455349017)}}
        row = ref("Owner", PARENT, actor_net_guid=TARGET, object_net_guid=202,
                  group_path=patches.DAMAGE_CNC, field_name=patches.DAMAGE,
                  handle=0, compatible_checksum=2455349017)
        for path in ("DamageHandlerComponent", "Damageable"):
            guids = {202: (path, TARGET)}
            self.assertEqual(patches.damage_causer(row, declared, guids), PARENT)
            for bad in (dict(row, handle=1), dict(row, compatible_checksum=1), dict(row, value_i64=1000),
                        dict(row, actor_net_guid=TARGET + 2), dict(row, raw_bits=packed(0))):
                with self.assertRaises(WireError):
                    patches.damage_causer(bad, declared, guids)
            for group in declared:
                with self.assertRaises(WireError):
                    patches.damage_causer(row, {group: declared[group]}, guids)
        with self.assertRaises(WireError):
            patches.damage_causer(row, declared, {202: ("DamageHandlerComponentExtra", TARGET)})

    def test_prefix_distinguishes_the_component_and_fragment_active_fields(self):
        row = field_row(actor_net_guid=PARENT, object_net_guid=COMPONENT, handle=1, group_path="PatchVolume",
                        time_ms=10, packet_id=1, channel_index=4, bit_count=1, raw_bits=bytes([1]))
        guids = {COMPONENT: ("PatchVolume", PARENT)}
        self.assertIs(patches.prefix_value(row, patches.COMPONENT_ACTIVE, guids), True)
        for bad in malformed_windows(row):
            with self.subTest(row=bad), self.assertRaisesRegex(WireError, "^component_active_width$"):
                patches.prefix_value(bad, patches.COMPONENT_ACTIVE, guids)
        for bad in (dict(row, raw_bits=bytes([3])), dict(row, bit_count=2), dict(row, field_name="bIsActive"),
                    dict(row, actor_net_guid=PARENT + 2)):
            with self.assertRaises(WireError):
                patches.prefix_value(bad, patches.COMPONENT_ACTIVE, guids)
        with self.assertRaises(WireError):
            patches.prefix_value(row, ("bIsActive", 518428974), guids)
        final = dict(row, handle=20, field_name="FinalCount", group_path=patches.VOLUME,
                     compatible_checksum=2642881703, bit_count=32, raw_bits=(8).to_bytes(4, "little"))
        guids = {COMPONENT: ("GroundVolume", PARENT)}
        self.assertEqual(patches.prefix_value(final, patches.FINAL_COUNT, guids), 8)
        for bad in malformed_windows(final):
            with self.subTest(row=bad), self.assertRaisesRegex(WireError, "^final_count_width$"):
                patches.prefix_value(bad, patches.FINAL_COUNT, guids)
        for bad in (dict(final, compatible_checksum=1), dict(final, raw_bits=b"\xff" * 4),
                    dict(final, bit_count=31)):
            with self.assertRaises(WireError):
                patches.prefix_value(bad, patches.FINAL_COUNT, guids)

    def test_a_wake_after_dormancy_continues_the_patch_on_its_new_channel(self):
        opening = dict(event="open", class_path=CLASS, actor_net_guid=PARENT, time_ms=100, packet_id=1,
                       channel_index=4)
        asleep = dict(opening, event="dormant", time_ms=110, packet_id=2)
        woke = dict(opening, time_ms=120, packet_id=3, channel_index=9)
        p = patches.actors([opening, asleep, woke])[PARENT]
        self.assertEqual((p.opened, p.closed), (100, None))
        moments = ((110, 2), (120, 3), (130, 4))
        self.assertEqual([p.channel(dict(time_ms=t, packet_id=k), opening) for t, k in moments], [4, 9, 9])
        for rows in ([opening, woke], [opening, asleep, dict(woke, class_path="/Other")]):
            with self.assertRaises(WireError):
                patches.actors(rows)

    def test_duplicate_actors_or_an_inverted_lifetime_cannot_create_associations(self):
        opening = dict(event="open", class_path=CLASS, actor_net_guid=PARENT, time_ms=100)
        close = dict(opening, event="close", class_path=None, time_ms=120)
        p = patches.actors([opening, close])[PARENT]
        self.assertTrue(p.live(100))
        self.assertTrue(p.live(120))
        self.assertFalse(p.live(121))
        self.assertEqual(patches.actors([dict(opening, class_path="/Other.Patch_Deadeye_E_Slow_Large_C")]), {})
        for rows in ([opening, opening], [opening, close, close], [opening, dict(opening, class_path=None)],
                     [opening, dict(close, time_ms=99)], [dict(opening, actor_net_guid=1)]):
            with self.assertRaises(WireError):
                patches.actors(rows)


def synthetic_export(root, *, break_key=False, break_damage=False, break_owner=False, short_window=False):
    # The independent effect fixture has source 80, causer 300, associated 34000.
    patch, target, item = 300, 20, 34000

    def write(name, rows):
        pq.write_table(pa.Table.from_pylist(rows), src / f"{name}.parquet")

    def extend(name, *rows):
        write(name, read_parquet(src / f"{name}.parquet").to_pylist() + list(rows))

    def prefix(handle, bits, width):
        return field_row(time_ms=100, packet_id=10, channel_index=4, actor_net_guid=patch, object_net_guid=COMPONENT,
                         group_path="PatchVolume", handle=handle, bit_count=width, raw_bits=bits)

    def volume(status, keys):
        item = cells.item_bits({"bIsActive": False, "Status": status,
                                "ConvexHullPoints": [[x, y, 50.0] for x, y in HULL]})
        raw, width = cells.window([(6, item)], keys=keys)
        return dict(prefix(0xffffffff, raw, width), field_name=ground.UNRESOLVED_CNC)

    owner = ref("Owner", 80, actor_net_guid=item, group_path="Ability")
    damage = ref("Owner", patch, actor_net_guid=target, object_net_guid=202,
                 group_path=patches.DAMAGE_CNC, field_name=patches.DAMAGE,
                 handle=int(break_damage), compatible_checksum=2455349017)
    rows = [
        owner, ref("Instigator", 80, actor_net_guid=patch), ref("Owner", 0, actor_net_guid=patch),
        prefix(1, bytes([1]), 1), prefix(21, (1).to_bytes(4, "little"), 32),
        damage, volume(1, (1, 0)),
        dict(owner, value_i64=90 if break_owner else 80),
        dict(effects.native(effects.body(), 100), packet_id=10),
        ref("Owner", item, actor_net_guid=patch), volume(3, (2, 0 if break_key else 1)), damage,
    ]
    if short_window:  # the ground reader rejects this one; the join then refuses it too
        cut = volume(2, (3, 2))
        rows.append(dict(cut, bit_count=cut["bit_count"] - 8))
    src = effects.generate(root, rows)
    manifest = json.loads((src / "manifest.json").read_text(encoding="utf-8"))
    declarations = {**DECL, "Ability": DECL[CLASS], ground.CLASS_GROUP: cells.DECL,
                    ground.CNC_GROUP: {0: cells.CNC_IDENTITY}, patches.DAMAGE_CNC: {0: patches.DAMAGE_CALL},
                    patches.DAMAGE_ARGS: {5: patches.DAMAGE_PARAM}}
    for group, members in declarations.items():
        fields = [{"handle": h, "name": name, "compatible_checksum": ck}
                  for h, (name, ck) in members.items()]
        manifest["net_field_export_groups"].append({"path": group, "fields": fields})
    (src / "manifest.json").write_text(json.dumps(manifest), encoding="utf-8")
    extend("checkpoint_export_groups", dict(checkpoint_index=0, ordinal=3, path_name_index=12,
                                            group_path=ground.CNC_GROUP, declared_slots=2))
    extend("net_guids", dict(net_guid=COMPONENT, path="PatchVolume", outer_net_guid=patch),
           dict(net_guid=202, path="DamageHandlerComponent", outer_net_guid=target))
    actors = read_parquet(src / "actors.parquet").to_pylist()
    actors.extend([dict(event="open", actor_net_guid=patch, class_path=CLASS),
                   dict(event="open", actor_net_guid=item, class_path="Ability")])
    write("actors", [dict(r, time_ms=0) for r in actors])
    write("movement", [dict(character_net_guid=20, packet_id=10, time_ms=99,
                            pos_x=0.0, pos_y=0.0, pos_z=225.0)])
    return src


class ReportTests(TempDirTestCase):
    def test_references_share_the_ground_scan_and_keep_every_output_on_fallback(self):
        receipt, _ = self.assert_fields_passes_and_fallback(
            report.extract, synthetic_export(self.tmp()), (2, 2), (3, 2), limit="extract_patch_effects.PENDING_LIMIT")
        self.assertEqual(receipt["counts"]["effects"], 1)

    def test_movement_integers_require_exact_uint32(self):
        for change in ({"packet_id": 9.5}, {"packet_id": -1},
                       {"time_ms": 99.0}, {"character_net_guid": 20.0}):
            root = self.tmp()
            src = synthetic_export(root)
            rows = read_parquet(src / "movement.parquet").to_pylist()
            pq.write_table(pa.Table.from_pylist([{**row, **change} for row in rows]),
                           src / "movement.parquet")
            with self.subTest(change=change), self.assert_parquet_error(ValueError):
                report.extract(src, root / "report")

    def test_malformed_manifest_is_rejected(self):
        self.assert_rejects_bad_manifest(report.extract, synthetic_export(self.tmp()))

    def test_observed_references_survive_missing_geometry_and_do_not_use_later_owner(self):
        root = self.tmp()
        src = synthetic_export(root)
        out = root / "report"
        receipt = report.extract(src, out)
        for child in ("effects", "ground"):
            raw = (out / child / "receipt.json").read_bytes()
            self.assertEqual(receipt["artifacts_sha256"][f"{child}/receipt.json"],
                             hashlib.sha256(raw).hexdigest())
        self.assertEqual(receipt["counts"]["rejected"], 0)
        self.assertEqual(receipt["counts"]["inside_xy"], 2)
        self.assertEqual(receipt["counts"]["source_equals_instigator"], 1)
        self.assertEqual(receipt["counts"]["source_equals_associated_owner"], 1)
        self.assertEqual(receipt["counts"]["associated_equals_patch_owner"], 0)
        self.assertEqual(receipt["input_sha256_before"], receipt["input_sha256_after"])
        first, effect, last = effects.records(out, "observations")
        self.assertEqual([x["physical_row_ordinal"] for x in (first, effect, last)], [5, 8, 11])
        self.assertIsNone(first["covering_cells"])
        self.assertTrue(effect["component_active"]["value"])
        self.assertEqual(effect["active_cells"], 0)
        self.assertEqual(effect["observed_cells"], 1)
        self.assertEqual(effect["covering_cells"][0]["status"], 1)
        self.assertEqual(effect["patch_owner"]["value"], 0)
        self.assertEqual(effect["associated_owner"]["physical_row_ordinal"], 7)
        self.assertEqual(last["patch_owner"]["value"], 34000)
        self.assertEqual(last["covering_cells"][0]["status"], 3)
        self.assertEqual(last["causer_write"]["raw_bits_hex"], packed(300).hex())
        (p,) = effects.records(out, "patches")
        self.assertTrue(p["final_count_matches"])
        self.assertEqual((p["replacements"], p["effect_updates"], p["damage_references"]), (1, 1, 2))
        with self.assertRaisesRegex(ValueError, "already exists"):
            report.extract(src, out)
        with self.assertRaisesRegex(ValueError, "outside"):
            report.extract(src, src / "bad")

    def test_a_window_the_ground_reader_rejected_is_counted_once_and_named(self):
        root = self.tmp()
        src = synthetic_export(root, short_window=True)
        code, _, stderr = run_cli(report.main, "--export-dir", src, "--out-dir", root / "report", prog="patch-effects")
        receipt = json.loads((root / "report" / "receipt.json").read_text(encoding="utf-8"))
        self.assertEqual(code, 1)
        self.assertEqual(receipt["join_rejections"], {"patch_window": 1})
        self.assertEqual(sum(receipt["window_rejections"]["ground"].values()), 1)
        self.assertEqual(receipt["counts"]["rejected"], 1)
        self.assertIn(json.dumps(receipt["window_rejections"], sort_keys=True), stderr)

    def test_rejected_owner_and_history_clear_state_without_erasing_prior_evidence(self):
        root = self.tmp()
        src = synthetic_export(root, break_key=True, break_owner=True)
        out = root / "report"
        receipt = report.extract(src, out)
        self.assertEqual(receipt["join_rejections"], {"patch_history": 1, "reference_disagreement": 1})
        first, effect, last = effects.records(out, "observations")
        self.assertIsNone(effect["associated_owner"])
        self.assertEqual(effect["covering_cells"][0]["status"], 1)
        self.assertIsNone(last["observed_cells"])
        self.assertIsNone(last["covering_cells"])
        rejected = effects.records(out, "rejections")
        self.assertEqual(rejected[0]["write"]["raw_bits_hex"], packed(80).hex())
        self.assertEqual(len(effects.records(out / "ground", "windows")), 2)

    def test_stray_typed_values_clear_each_prior_join_and_keep_the_raw_rejections(self):
        root = self.tmp()
        src = synthetic_export(root)
        path = src / "fields.parquet"
        table = read_parquet(path)
        rows = table.to_pylist()
        rows[3]["value_bool"] = False
        rows[4]["value_i64"] = 2
        rows[5]["value_str"] = "300"
        rows[7]["value_f64"] = 80.
        rows[9]["value_bool"] = False
        pq.write_table(pa.Table.from_pylist(rows, schema=table.schema), path)
        out = root / "report"
        receipt = report.extract(src, out)
        self.assertEqual(receipt["counts"]["rejected"], 5)
        self.assertEqual(receipt["counts"]["damage_references"], 1)
        effect, last = effects.records(out, "observations")
        self.assertIsNone(effect["component_active"])
        self.assertIsNone(effect["final_count"])
        self.assertIsNone(effect["associated_owner"])
        self.assertIsNone(last["patch_owner"])
        errors = effects.records(out, "rejections")
        self.assertEqual([e["physical_row_ordinal"] for e in errors], [3, 4, 5, 7, 9])
        self.assertTrue(all(e["write"]["raw_bits_hex"] for e in errors))

    def test_wrong_damage_signature_leaves_the_raw_row_without_a_link(self):
        root = self.tmp()
        src = synthetic_export(root, break_damage=True)
        out = root / "report"
        receipt = report.extract(src, out)
        self.assertEqual(receipt["join_rejections"], {"damage_identity": 2})
        self.assertEqual(receipt["counts"]["damage_references"], 0)
        self.assertEqual(receipt["counts"]["effects"], 1)
        self.assertEqual([x["write"]["raw_bits_hex"] for x in effects.records(out, "rejections")],
                         [packed(300).hex()] * 2)


    def test_missing_component_declaration_never_falls_back_to_the_fragment_flag(self):
        root = self.tmp()
        src = synthetic_export(root)
        manifest = json.loads((src / "manifest.json").read_text(encoding="utf-8"))
        for group in manifest["net_field_export_groups"]:
            if group["path"] == ground.CLASS_GROUP:
                by_handle = {f["handle"]: f for f in group["fields"]}
                by_handle[1]["compatible_checksum"] = 518428974
                group["fields"].remove(by_handle[21])
        (src / "manifest.json").write_text(json.dumps(manifest), encoding="utf-8")
        out = root / "report"
        receipt = report.extract(src, out)
        self.assertEqual(receipt["join_rejections"], {"patch_prefix_declaration": 2})
        self.assertEqual(receipt["counts"]["final_counts"], 0)
        self.assertTrue(all(obs["component_active"] is None for obs in effects.records(out, "observations")))

    def test_actor_with_only_an_untyped_prefix_binds_its_component_without_implying_state(self):
        p = patches.Patch(PARENT, CLASS, 0, None)
        f = field_row(actor_net_guid=PARENT, object_net_guid=COMPONENT, handle=14, group_path="PatchVolume",
                      bit_count=1, raw_bits=bytes([1]), time_ms=2, channel_index=4, packet_id=10)
        links = report.Links({PARENT: p}, {ground.CLASS_GROUP: {14: ("bShouldBeAttached", 78135473)}},
                             {COMPONENT: ("PatchVolume", PARENT)})
        links.field(f, 5)
        self.assertEqual(p.component, COMPONENT)
        self.assertEqual(p.prefix, {})
        self.assertIsNone(p.summary()["final_count_matches"])
        with self.assertRaises(WireError):
            links.field(dict(f, object_net_guid=COMPONENT + 2), 6)
