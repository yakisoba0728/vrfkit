"""Synthetic inventory layouts with independently generated nested declarations."""
import csv
import json
from pathlib import Path

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase, run_cli
from check_checksum_types import chain_checksum, compatible_checksum
import extract_slot_modifiers as tool
import inventory_slots as slots
from wire_bits import WireError
from wire_fixtures import CHECKPOINT_FIELD_SCHEMA, FIELD_SCHEMA, field_row, packed

PREFIX = "++Ares-Core+release-"
OLD, INLINE, NEW = (PREFIX + build for build in ("11.06", "12.04", "13.11"))
COMPONENT = {2: ("TargetSlot", 1595458491), 3: ("AddedCompatibility", 916064802),
             4: ("Inventory", 1959830)}


def layout(build):
    h = 26 if build == NEW else 25
    declared = {i + 2: ("ItemSlots", compatible_checksum("ItemSlots", "UItemSlot*", i))
                for i in range(17 if build == NEW else 16)}
    declared[h] = ("SlotModifiers", compatible_checksum("SlotModifiers", "TArray"))
    if build == OLD:
        checksum = chain_checksum([("SlotModifiers", "TArray"), ("SlotModifiers", "USlotModifierComponent*")])
        declared[h + 1] = ("SlotModifiers", checksum)
    else:
        declared[h + 1] = ("TargetSlot", 117149320)
        declared[h + 2] = ("AddedCompatibility", 615017706)
    return h, declared


def fixture(build):
    h, declared = layout(build)

    def row(handle, obj, data, component=False):
        name, checksum = (COMPONENT if component else declared)[handle]
        return field_row(time_ms=80, packet_id=5, actor_net_guid=62, object_net_guid=obj,
                         channel_index=8, group_path=slots.MODIFIER if component else slots.INVENTORY,
                         field_name=name, handle=handle, compatible_checksum=checksum,
                         raw_bits=data, bit_count=len(data) * 8)

    rows = [row(i + 2, 940, packed(600 + i * 2)) for i in range(17 if build == NEW else 16)]
    if build == OLD:
        raw = packed(2, 1, 27, 16, 702, 0, 2, 27, 16, 704, 0, 0)
        rows.append(row(h, 940, raw))
        for i, obj in enumerate((702, 704)):
            rows.append(row(2, obj, bytes([14 + i]), True))
            if i:
                rows.append(row(3, obj, bytes([1]), True))
            rows.append(row(4, obj, packed(940), True))
    else:
        first = 15 if build == NEW else 14
        raw = packed(2)
        for i in range(2):
            raw += packed(i + 1, h + 2, 8) + bytes([first + i]) + packed(h + 3, 8) + bytes([i]) + packed(0)
        rows.append(row(h, 940, raw + packed(0)))
    return rows


def source(root, build, rows=None, *, corrupt_index=False):
    export = root / "export"
    export.mkdir()
    _, inventory = layout(build)
    declarations = [(slots.INVENTORY, inventory)]
    if build == OLD:
        declarations.append((slots.MODIFIER, COMPONENT))
    groups = [{"path": path, "fields": [{"handle": h, "name": n, "compatible_checksum": ch}
                                        for h, (n, ch) in fields.items()]} for path, fields in declarations]
    manifest = {"replay_build": build, "net_field_export_groups": groups}
    (export / "manifest.json").write_text(json.dumps(manifest), encoding="utf-8")

    def write(name, data, schema=None):
        pq.write_table(pa.Table.from_pylist(data, schema=schema), export / f"{name}.parquet")

    write("fields", fixture(build) if rows is None else rows, FIELD_SCHEMA)
    snapshots, group_rows, field_rows = [], [], []
    for i in (0, 1):
        snapshots.extend(dict(r, checkpoint_index=i, checkpoint_id="repeat") for r in fixture(build))
        for o, group in enumerate(groups):
            group_rows.append(dict(checkpoint_index=i, ordinal=o, group_path=group["path"],
                                   path_name_index=o + 10, declared_slots=34 if o == 0 else 6))
            for f in group["fields"]:
                skew = int(corrupt_index and not i and f["name"] == "SlotModifiers")
                field_rows.append(dict(checkpoint_index=i, group_ordinal=o, handle=f["handle"],
                                       path_name_index=o + 10 + skew, rendered_name=f["name"],
                                       compatible_checksum=f["compatible_checksum"]))
    write("checkpoint_fields", snapshots, CHECKPOINT_FIELD_SCHEMA)
    write("checkpoint_export_groups", group_rows)
    write("checkpoint_export_fields", field_rows)
    return export


def result(directory):
    return [json.loads(line) for line in (directory / "modifiers.ndjson").read_text(encoding="utf-8").splitlines()]


class SlotTests(TempDirTestCase):
    def test_selected_window_requires_binary_data(self):
        rows = fixture(NEW)
        rows.append(dict(rows[-1], packet_id=6))
        self.assert_rejects_nonbinary_window(tool.extract, source(self.tmp(), NEW, rows))

    def test_malformed_manifest_is_rejected(self):
        self.assert_rejects_bad_manifest(tool.extract, source(self.tmp(), NEW))

    def test_competing_projections_never_authorize_a_modifier_or_binding(self):
        for index, column, value in ((16, "value_i64", 2), (16, "value_str", ""),
                                     (17, "value_i64", 14), (18, "value_bool", False),
                                     (20, "value_i64", 0), (1, "value_f64", 602.0)):
            with self.subTest(row=index, column=column):
                root = self.tmp()
                rows = fixture(OLD)
                rows[index][column] = value
                receipt = tool.extract(source(root, OLD, rows), root / "out")
                main, first, second = result(root / "out")
                self.assertEqual(receipt["populations"]["fields"]["rejected"], 1)
                self.assertIsNone(main["elements"])
                self.assertNotIn("other_typed", main["identity"])
                self.assertEqual([r["status"] for r in (first, second)], ["decoded"] * 2)

    def test_snapshot_cannot_borrow_main_declarations_and_keys_must_be_integral(self):
        for key in ("checkpoint_index", "time_ms", "packet_id", "channel_index", "actor_net_guid",
                    "object_net_guid", "handle", "compatible_checksum"):
            for bad in (None, 1.0):
                with self.subTest(key=key, value=bad):
                    rows = [dict(row, checkpoint_index=0, checkpoint_id="test") for row in fixture(OLD)]
                    for row in rows:
                        row[key] = float(row[key]) if bad else None
                    with self.assertRaisesRegex(ValueError, key):
                        list(tool._packet(enumerate(rows), "checkpoint_fields", OLD, {}))

    def test_inventory_decoders_accept_the_same_projections_before_and_after_masking(self):
        slot, modifier = fixture(OLD)[0], fixture(OLD)[16]
        for change in (dict(value_bool=False), dict(value_f64=0.), dict(value_str=""),
                       dict(other_typed=True), dict(other_typed=1), dict(other_typed=0)):
            for decode, source in ((slots.slot_value, slot), (slots.slot_modifiers, modifier)):
                with self.subTest(decode=decode, change=change), self.assertRaises(WireError):
                    decode(source | change, OLD)
            parts = list(enumerate(fixture(OLD)[17:19]))
            with self.subTest(component=change), self.assertRaises(WireError):
                tool._component([(0, parts[0][1] | change), parts[1]], 940, 0)
        history = slots.InventoryState()
        history.observe(1, slot, OLD)
        with self.assertRaises(WireError):
            history.observe(2, slot | {"object_net_guid": 62}, OLD)
        self.assertEqual(history.lookup(62, 0, 0)["status"], "unknown_slot")

    def test_negative_and_numeric_aliases_do_not_select_items(self):
        state = slots.InventoryState()
        state.observe(5, fixture(OLD)[0], OLD)
        contents = field_row(time_ms=80, packet_id=5, actor_net_guid=62, object_net_guid=600, group_path=slots.SINGLE,
                             field_name="Contents", handle=0, compatible_checksum=914122246,
                             bit_count=16, raw_bits=packed(800))
        state.observe(6, contents, OLD)
        self.assertEqual(state.lookup(62, 0, 0)["item_net_guid"], 800)
        for actor, index, item in ((62., 0, 0), (62, False, 0), (62, 0, -1),
                                   (62, 0, False), (62, 0, 0.)):
            with self.subTest(key=(actor, index, item)):
                self.assertNotIn("item_net_guid", state.lookup(actor, index, item))
        for key, value in (("compatible_checksum", 914122246.), ("handle", False),
                           ("actor_net_guid", 62.), ("object_net_guid", 600.)):
            state.observe(6, contents, OLD)
            with self.subTest(key=key), self.assertRaises(WireError):
                state.observe(7, dict(contents, **{key: value}), OLD)
            self.assertEqual(state.lookup(62, 0, 0)["status"], "unknown_contents")
        for handle in (None, 2.0):
            state.observe(8, fixture(OLD)[0], OLD)
            with self.subTest(handle=handle), self.assertRaises(WireError):
                state.observe(9, dict(fixture(OLD)[0], handle=handle), OLD)
            self.assertEqual(state.lookup(62, 0, 0)["status"], "unknown_slot")

    def test_shared_inventory_slot_cases(self):
        path = Path(__file__).resolve().parents[1] / "fixtures" / "inventory_slots.csv"
        with path.open(encoding="ascii", newline="") as source:
            cases = list(csv.DictReader(source))
        self.assertEqual(len(cases), 10)
        for case in cases:
            build, expected = PREFIX + case["build"], case["slot"]
            row = dict(fixture(OLD)[0], handle=int(case["handle"]),
                       compatible_checksum=int(case["checksum"]))
            state = slots.InventoryState()
            with self.subTest(**case):
                if expected == "reject":
                    with self.assertRaisesRegex(WireError, "slot_identity"):
                        state.observe(0, row, build)
                    self.assertEqual(state.slots, {})
                else:
                    state.observe(0, row, build)
                    self.assertEqual(list(state.slots), [(62, int(expected))])
                    self.assertEqual(state.lookup(62, int(expected), 0)["slot_net_guid"], 600)

    def test_component_and_item_declarations_reproduce(self):
        self.assertEqual(layout(OLD)[1][26], ("SlotModifiers", 92768346))
        self.assertEqual(tuple(layout(NEW)[1][i + 2][1] for i in range(17)), slots.SLOT_CHECKSUMS)
        self.assertEqual(compatible_checksum("Inventory", "UAresInventory*"), COMPONENT[4][1])
        self.assertEqual(compatible_checksum("Contents", "AAresItem*"), 914122246)
        self.assertEqual(compatible_checksum("MultiContents", "TArray"), 3216223256)
        self.assertEqual(chain_checksum([("MultiContents", "TArray"), ("MultiContents", "AAresItem*")]),
                         31807053)
        self.assertEqual(compatible_checksum("SlotModifiers", "TArray"), 94312920)

    def test_all_layouts_with_two_snapshots_and_missing_legacy_member(self):
        for build in (OLD, INLINE, NEW):
            root = self.tmp()
            out = root / "results"
            receipt = tool.extract(source(root, build), out)
            self.assertEqual(receipt["input_sha256_before"], receipt["input_sha256_after"])
            self.assertFalse(receipt["rejection_reasons"])
            self.assertEqual(receipt["populations"]["checkpoint_fields"]["bound_targets"], 4)
            main, first, second = result(out)
            self.assertEqual(first["identity"]["checkpoint_index"], 0)
            self.assertEqual(second["identity"]["checkpoint_index"], 1)
            target = 15 if build == NEW else 14
            for r in (main, first, second):
                a, b = r["elements"]
                self.assertEqual((a["target_slot"], b["target_slot"]), (target, target + 1))
                self.assertEqual(a["target_binding"]["slot_net_guid"], 600 + target * 2)
                self.assertEqual(b["compatibility_binding"]["slot_net_guid"], 602)
                self.assertEqual(b["added_compatibility"], 1)
                if build == OLD:
                    self.assertIsNone(a["added_compatibility"])
                    self.assertIsNone(a["compatibility_binding"])
                    self.assertEqual(b["component_net_guid"], 704)
                    self.assertIn("Inventory", b["component_row_ordinals"])
                else:
                    self.assertEqual(a["added_compatibility"], 0)
                    self.assertNotIn("component_net_guid", b)

    def test_legacy_inventory_cannot_borrow_a_component_across_owners_or_packets(self):
        for change in ({"raw_bits": packed(944)}, {"actor_net_guid": 64}, {"channel_index": 10},
                       {"packet_id": 6}, {"object_net_guid": 712}, {"compatible_checksum": 0}):
            root = self.tmp()
            rows = fixture(OLD)
            rows[-1].update(change)
            receipt = tool.extract(source(root, OLD, rows), root / "out")
            self.assertEqual(receipt["populations"]["fields"]["rejected"], 1)
            main, first, second = result(root / "out")
            self.assertIsNone(main["elements"])
            self.assertEqual(bytes.fromhex(main["raw_bits_hex"]), rows[16]["raw_bits"])
            self.assertEqual((first["status"], second["status"]), ("decoded", "decoded"))

    def test_changed_declaration_invalidates_only_its_snapshot(self):
        root = self.tmp()
        src = source(root, NEW, corrupt_index=True)
        out = root / "out"
        code, stdout, _ = run_cli(tool.main, "--export-dir", src, "--out-dir", out, prog="slots")
        self.assertEqual(code, 1)
        self.assertEqual(json.loads(stdout.splitlines()[0])["checkpoint_fields"]["rejected"], 1)
        self.assertEqual([r["status"] for r in result(out)],
                         ["decoded", "missing_or_conflicting_schema", "decoded"])

    def test_malformed_counts_indices_members_references_and_lengths_fail_closed(self):
        row = fixture(NEW)[-1]
        raw = row["raw_bits"]
        for i in (0, 1, 2, 3, 4, 5, 7, 8, 9, len(raw) - 1):
            bad = bytearray(raw)
            bad[i] ^= 1
            with self.assertRaises(WireError):
                slots.slot_modifiers(dict(row, raw_bits=bytes(bad)), NEW)
        for data in (raw[:-1], raw + packed(0), b"\x05\0" + raw[1:]):
            with self.assertRaises(WireError):
                slots.slot_modifiers(dict(row, raw_bits=data, bit_count=8 * len(data)), NEW)
        for build in (OLD, INLINE, PREFIX + "99.99"):
            with self.assertRaises(WireError):
                slots.slot_modifiers(row, build)
        for raw in (packed(2, 1, 3, 16, 400, 0, 0), packed(1, 1, 2, 16, 400, 0, 0),
                    packed(1, 1, 3, 16, 8, 0, 0, 0), packed(1, 0), b"\x01\0\0"):
            with self.assertRaises(WireError):
                slots.multi_contents(raw, len(raw) * 8)
        self.assertEqual(slots.multi_contents(packed(0, 0), 16), (0, []))
