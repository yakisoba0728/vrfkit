"""Synthetic checks for the strict NewCurrentEquippable write lookup."""
from __future__ import annotations

import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
from input_equipment import Equipment
from inventory_slots import INVENTORY, SHIFTED
from movement_evidence import Actors
from wire_bits import WireError
from wire_fixtures import field_row, packed

PREFIX = "++Ares-Core+release-"
AGENT = "/Game/Characters/Guide/Guide_PC.Guide_PC_C"
EQUIP = "NewCurrentEquippable"
CRC = 3387035138
ACTOR = 10
OTHER = 14
OBJECT = 20
OTHER_OBJECT = 24
ITEM = 128
ITEM24 = 16384
_AUTO = object()
KEYS = {"physical_row_ordinal", "time_ms", "packet_id", "actor_net_guid",
        "object_net_guid", "item_net_guid", "raw_bits_hex", "bit_count"}


def build(version="13.05"):
    return PREFIX + version


def declarations(version="13.05", value=_AUTO):
    handle = 22 if build(version) in SHIFTED else 21
    if value is _AUTO:
        value = (EQUIP, CRC)
    return {INVENTORY: {handle: value}}


def open_row(actor=ACTOR, channel=3, time=1, packet=1, cls=AGENT):
    return dict(event="open", actor_net_guid=actor, class_path=cls,
                time_ms=time, packet_id=packet, channel_index=channel)


def roster(*rows):
    return Actors(list(rows) if rows else [open_row()])


def registry(actor=ACTOR, obj=OBJECT, path="InventoryComponent"):
    return {obj: (path, actor)}


def make_row(item=ITEM, *, actor=ACTOR, obj=OBJECT, version="13.05", time=10, packet=2,
             channel=3, handle=_AUTO, group=INVENTORY, name=EQUIP, crc=CRC,
             raw=_AUTO, width=_AUTO, value_i64=_AUTO, **overrides):
    if handle is _AUTO:
        handle = 22 if build(version) in SHIFTED else 21
    if raw is _AUTO:
        raw = packed(item)
    if width is _AUTO:
        width = 8 * len(raw)
    if value_i64 is _AUTO:
        value_i64 = item if raw == packed(item) else None
    row = field_row(
        time_ms=time, packet_id=packet, channel_index=channel,
        actor_net_guid=actor, object_net_guid=obj, group_path=group,
        field_name=name, handle=handle, compatible_checksum=crc,
        bit_count=width, raw_bits=raw, value_i64=value_i64)
    row.update(overrides)
    return row


def make_equipment(rows, *, version="13.05", declared=_AUTO, actors=_AUTO, reg=_AUTO):
    if declared is _AUTO:
        declared = declarations(version)
    if actors is _AUTO:
        actors = roster()
    if reg is _AUTO:
        reg = registry()
    return Equipment(build(version), declared, actors, reg, rows)


def write(ordinal, item=ITEM, *, actor=ACTOR, obj=OBJECT, time=10, packet=2,
          raw=None, width=None):
    if raw is None:
        raw = packed(item)
    if width is None:
        width = 8 * len(raw)
    return {"physical_row_ordinal": ordinal, "time_ms": time, "packet_id": packet,
            "actor_net_guid": actor, "object_net_guid": obj,
            "item_net_guid": item, "raw_bits_hex": raw.hex(), "bit_count": width}


class EquipmentTests(unittest.TestCase):
    def test_equal_time_writes_exact_ordinal_and_clear(self):
        rows = [(10, make_row(ITEM, time=100, packet=5)),
                (11, make_row(0, time=100, packet=5)),
                (12, make_row(ITEM24, time=100, packet=5))]
        gear = make_equipment(rows)
        self.assertEqual(gear.count, 3)
        self.assertEqual(gear.clears, 1)
        before, after = gear.bracket(ACTOR, 11)
        self.assertEqual(before, write(10, ITEM, time=100, packet=5))
        self.assertEqual(after, write(12, ITEM24, time=100, packet=5))
        self.assertEqual(set(before), KEYS)
        self.assertEqual(gear.bracket(ACTOR, 10), (None, write(11, 0, time=100, packet=5)))
        self.assertEqual(gear.bracket(ACTOR, 12), (write(11, 0, time=100, packet=5), None))
        self.assertEqual(gear.bracket(ACTOR, 9), (None, write(10, ITEM, time=100, packet=5)))
        self.assertEqual(gear.bracket(ACTOR, 13), (write(12, ITEM24, time=100, packet=5), None))
        self.assertEqual(gear.bracket(OTHER, 11), (None, None))

    def test_clears_are_writes_and_missing_sides_are_none(self):
        empty = make_equipment([])
        self.assertEqual((empty.count, empty.clears), (0, 0))
        self.assertEqual(empty.bracket(ACTOR, 1), (None, None))

        clear = make_row(0, value_i64=None)
        gear = make_equipment([(5, clear)])
        self.assertEqual((gear.count, gear.clears), (1, 1))
        before, after = gear.bracket(ACTOR, 6)
        self.assertEqual(before, write(5, 0))
        self.assertIsNone(after)
        self.assertEqual(before["raw_bits_hex"], "00")
        self.assertEqual(before["bit_count"], 8)
        self.assertEqual(gear.bracket(ACTOR, 5), (None, None))
        self.assertEqual(gear.bracket(ACTOR, 4), (None, write(5, 0)))

    def test_equal_references_are_not_combined(self):
        rows = [(10, make_row(ITEM, time=100, packet=5)),
                (11, make_row(ITEM, time=100, packet=5))]
        gear = make_equipment(rows)
        self.assertEqual((gear.count, gear.clears), (2, 0))
        before, after = gear.bracket(ACTOR, 11)
        self.assertEqual(before, write(10, ITEM, time=100, packet=5))
        self.assertIsNone(after)
        self.assertEqual(gear.bracket(ACTOR, 10), (None, write(11, ITEM, time=100, packet=5)))

    def test_cross_body_brackets_and_independent_clocks(self):
        actors = roster(open_row(ACTOR, channel=3), open_row(OTHER, channel=4))
        reg = {OBJECT: ("InventoryComponent", ACTOR), OTHER_OBJECT: ("InventoryComponent", OTHER)}
        rows = [(1, make_row(ITEM, actor=ACTOR, obj=OBJECT, time=100, packet=5, channel=3)),
                (2, make_row(ITEM24, actor=OTHER, obj=OTHER_OBJECT, time=50, packet=1, channel=4)),
                (3, make_row(0, actor=ACTOR, obj=OBJECT, time=100, packet=5, channel=3)),
                (4, make_row(ITEM, actor=OTHER, obj=OTHER_OBJECT, time=50, packet=1, channel=4))]
        gear = make_equipment(rows, actors=actors, reg=reg)
        self.assertEqual((gear.count, gear.clears), (4, 1))
        self.assertEqual(gear.bracket(ACTOR, 2), (
            write(1, ITEM, time=100, packet=5),
            write(3, 0, time=100, packet=5)))
        self.assertEqual(gear.bracket(OTHER, 3), (
            write(2, ITEM24, actor=OTHER, obj=OTHER_OBJECT, time=50, packet=1),
            write(4, ITEM, actor=OTHER, obj=OTHER_OBJECT, time=50, packet=1)))
        self.assertEqual(gear.bracket(ACTOR, 4), (write(3, 0, time=100, packet=5), None))

    def test_routes_builds_and_declarations(self):
        for version in ("11.06", "13.05", "13.09", "china-13.11"):
            with self.subTest(version=version):
                gear = make_equipment([(1, make_row(version=version))], version=version)
                self.assertEqual(gear.count, 1)

        with self.subTest("inline_wrong_handle"), self.assertRaises(WireError):
            make_equipment([(1, make_row(handle=22))])
        with self.subTest("shifted_wrong_handle"), self.assertRaises(WireError):
            make_equipment([(1, make_row(version="13.09", handle=21))], version="13.09")

        for name, override in (("group", {"group_path": "/Script/Other"}),
                               ("name", {"field_name": "CurrentEquippable"}),
                               ("checksum", {"compatible_checksum": CRC + 1})):
            with self.subTest(row=name), self.assertRaises(WireError):
                make_equipment([(1, make_row(**override))])

        with self.subTest("unknown_build"), self.assertRaises(WireError):
            make_equipment([(1, make_row(version="99.99"))], version="99.99")
        with self.subTest("build_type"), self.assertRaises(WireError):
            Equipment(None, declarations(), roster(), registry(), [])
        for label, declared in (
                ("missing", {}),
                ("missing_group", {"/Script/Other": {21: (EQUIP, CRC)}}),
                ("wrong_name", declarations(value=("Other", CRC))),
                ("wrong_crc", declarations(value=(EQUIP, CRC + 1))),
                ("wrong_handle", declarations(value=(EQUIP, CRC)))):
            if label == "wrong_handle":
                declared = {INVENTORY: {22: (EQUIP, CRC)}}
            with self.subTest(declared=label), self.assertRaises(WireError):
                make_equipment([(1, make_row())], declared=declared)

    def test_actor_and_component_checks(self):
        # Floats compare equal to integer keys in both lookups.
        for bad in (dict(actor=float(ACTOR)), dict(obj=float(OBJECT))):
            with self.subTest(bad=bad), self.assertRaises(WireError):
                make_equipment([(1, make_row(**bad))])
        for bad in (0, 21):
            with self.subTest(object=bad), self.assertRaises(WireError):
                make_equipment([(1, make_row(obj=bad))], reg=registry(obj=bad))
        for actor in (0, 11, None, True):
            with self.subTest(actor=actor), self.assertRaisesRegex(WireError, "input_equipment_actor"):
                make_equipment([(1, make_row(actor=actor))])
        for obj in (0, 21, None, True):
            with self.subTest(obj=obj), self.assertRaises(WireError):
                make_equipment([(1, make_row(obj=obj))])

        with self.subTest("missing_open"), self.assertRaises(WireError):
            make_equipment([(1, make_row())], actors=Actors([]))
        with self.subTest("wrong_channel"), self.assertRaises(WireError):
            make_equipment([(1, make_row(channel=4))])
        with self.subTest("before_open"), self.assertRaises(WireError):
            make_equipment([(1, make_row(time=0))], actors=roster(open_row(time=5)))
        with self.subTest("packet_before_open"), self.assertRaises(WireError):
            make_equipment([(1, make_row(packet=0))], actors=roster(open_row(packet=5)))

        for label, reg in (
                ("missing", {}),
                ("wrong_path", registry(path="Other")),
                ("wrong_outer", registry(actor=OTHER)),
                ("non_tuple", {OBJECT: ["InventoryComponent", ACTOR]})):
            with self.subTest(registry=label), self.assertRaises(WireError):
                make_equipment([(1, make_row())], reg=reg)

    def test_component_must_be_a_separate_dynamic_guid_even_with_a_matching_outer(self):
        for obj in (ACTOR, 1 << 32):
            with self.subTest(obj=obj), self.assertRaisesRegex(WireError, "input_equipment_component"):
                make_equipment([(1, make_row(obj=obj))], reg=registry(obj=obj))

    def test_malformed_packed_data(self):
        cases = (
            ("nonminimal_zero", {"item": 0, "raw": b"\x01\x00", "width": 16}),
            ("nonminimal_item", {"item": ITEM, "raw": b"\x01\x03\x00", "width": 24}),
            ("truncated", {"raw": b"\x01", "width": 8}),
            ("residual", {"item": 0, "raw": b"\x00\x00", "width": 16}),
            ("eight_bit_nonzero", {"item": 2}),
            ("odd_item", {"item": 129}),
            ("wide_item", {"item": 1 << 21}),
            ("zero_wide", {"item": 0, "width": 16}),
            ("raw_none", {"raw": None, "width": 8}),
            ("raw_text", {"raw": "00", "width": 8}),
            ("zero_width", {"raw": b"", "width": 0}),
            ("width_mismatch", {"raw": packed(ITEM), "width": 8}),
            ("typed_disagreement", {"item": ITEM, "value_i64": ITEM + 2}),
        )
        for label, spec in cases:
            with self.subTest(case=label), self.assertRaises(WireError):
                item = spec.pop("item", ITEM)
                make_equipment([(1, make_row(item, **spec))])

    def test_typed_overlays(self):
        for value in (ITEM, None):
            with self.subTest(value=value):
                gear = make_equipment([(1, make_row(ITEM, value_i64=value))])
                self.assertEqual(gear.count, 1)
        for value in (True, False, float(ITEM), str(ITEM), ITEM + 2, 0):
            with self.subTest(value_i64=value), self.assertRaises(WireError):
                make_equipment([(1, make_row(ITEM, value_i64=value))])
        for column, value in (("value_f64", float(ITEM)), ("value_f64", 0.0),
                              ("value_bool", True), ("value_bool", False),
                              ("value_str", "x"), ("value_str", "")):
            row = make_row()
            row[column] = value
            with self.subTest(column=column, value=value), self.assertRaises(WireError):
                make_equipment([(1, row)])

    def test_nonmonotonic_and_ordinals(self):
        valid = [(1, make_row(time=10, packet=2)), (2, make_row(time=10, packet=2))]
        self.assertEqual(make_equipment(valid).count, 2)
        cases = (
            ("duplicate_ordinal", [(1, make_row()), (1, make_row())]),
            ("decreasing_ordinal", [(2, make_row()), (1, make_row())]),
            ("float_ordinal", [(1.0, make_row())]),
            ("bool_ordinal", [(True, make_row())]),
            ("negative_ordinal", [(-1, make_row())]),
            ("time_decrease", [(1, make_row(time=10, packet=2)), (2, make_row(time=9, packet=2))]),
            ("packet_decrease", [(1, make_row(time=10, packet=2)), (2, make_row(time=10, packet=1))]),
            ("time_down_packet_up", [(1, make_row(time=10, packet=2)), (2, make_row(time=9, packet=3))]),
        )
        for label, rows in cases:
            with self.subTest(case=label), self.assertRaises(WireError):
                make_equipment(rows)

        actors = roster(open_row(ACTOR, channel=3), open_row(OTHER, channel=4))
        reg = {OBJECT: ("InventoryComponent", ACTOR), OTHER_OBJECT: ("InventoryComponent", OTHER)}
        rows = [(1, make_row(time=100, packet=5)),
                (2, make_row(ITEM24, actor=OTHER, obj=OTHER_OBJECT, time=1, packet=1, channel=4)),
                (3, make_row(time=99, packet=6))]
        with self.subTest("interleaved_decrease"), self.assertRaises(WireError):
            make_equipment(rows, actors=actors, reg=reg)

        with self.subTest("later_invalid"), self.assertRaises(WireError):
            make_equipment([(1, make_row()), (2, make_row(handle=22))])

    def test_raw_export_preserved(self):
        raw = packed(ITEM24)
        gear = make_equipment([(7, make_row(ITEM24, raw=raw, width=24))])
        before, after = gear.bracket(ACTOR, 8)
        self.assertIsNone(after)
        self.assertEqual(before["raw_bits_hex"], raw.hex())
        self.assertEqual(before["bit_count"], 24)
        self.assertEqual(before["item_net_guid"], ITEM24)


if __name__ == "__main__":
    unittest.main()
