"""Main-stream witnesses for round membership and sparse ability inventory."""
from __future__ import annotations

import struct
import unittest
from types import SimpleNamespace

import support  # noqa: F401  (puts tools/ on sys.path)
from ability_bindings import Loadout, Rounds
from movement_evidence import Actors
from wire_bits import WireError
from wire_fixtures import array, field_row, packed

PREFIX = "++Ares-Core+release-"
AGENT = "/Game/Characters/Guide/Guide_PC.Guide_PC_C"
INV = "/Script/ShooterGame.AresInventory"
SINGLE = "/Script/ShooterGame.ItemSlot"
MULTI = "/Script/ShooterGame.MultiItemSlot"
DECL = {INV: {5: ("ItemSlots", 2867073273), 6: ("ItemSlots", 926099520)},
        SINGLE: {0: ("Contents", 914122246)},
        MULTI: {1: ("MultiContents", 3216223256), 2: ("MultiContents", 31807053)}}
ROUND = "EReplayEventGroup::RoundStart"


def event(time=1000, number=0):
    name = ROUND.encode() + b"\0"
    stamp = time / 1000.
    data = struct.pack("<IIi", 2, number, len(name)) + name + struct.pack("<f", stamp)
    return dict(group="roundStarted", word0=number, word1=None, time1=time, payload_size=len(data),
                payload_name=ROUND, payload_tag=2, raw_payload=data, payload_seconds=stamp)


def opened():
    return dict(event="open", time_ms=1, packet_id=1, actor_net_guid=10, channel_index=3, class_path=AGENT)


def loadout(*, actors=None, build="13.05", declared=DECL, name="InventoryComponent", owner=10):
    return Loadout(SimpleNamespace(build=PREFIX + build, actors=Actors(actors or [opened()]),
                                   declared=declared, registry={14: (name, owner)}))


def row(group=INV, obj=14, h=5, value=16, t=10, p=2, changes=None):
    name, crc = DECL[group][h]
    if changes is not None:
        data, width = array([(i, [(2, len(packed(v)) * 8, packed(v))]) for i, v in changes])
        value = None
    else:
        data, width = packed(value), 8 * len(packed(value))
    return field_row(time_ms=t, packet_id=p, actor_net_guid=10, channel_index=3, object_net_guid=obj,
                     group_path=group, field_name=name, handle=h, compatible_checksum=crc,
                     bit_count=width, raw_bits=data, value_i64=value)


def single(v=26, obj=16):
    return row(SINGLE, obj, 0, v)


def many(changes):
    return row(MULTI, 16, 1, changes=changes)


def find(bindings, ordinal=40, who=10, item=26, t=100, packet=9):
    return bindings.find(who, item, {"time_ms": t, "packet_id": packet}, ordinal)


class StartTests(unittest.TestCase):
    def test_round_by_complete_payload_and_replay_time(self):
        r = Rounds([{"group": "other"}, event(), event(2000, 1)])
        self.assertIsNone(r.at(999))
        self.assertEqual(r.at(1001), {"round": 0, "event_row_ordinal": 1, "time_ms": 1000})
        self.assertEqual(r.at(1999)["round"], 0)
        self.assertEqual(r.at(2001), {"round": 1, "event_row_ordinal": 2, "time_ms": 2000})
        self.assertIsNone(r.at(2000))  # same timestamp, no cross-table ordering

    def test_a_round_tag_alone_still_identifies_a_damaged_event(self):
        broken = dict(event(2000, 1), group="other", payload_name=None)
        with self.assertRaisesRegex(WireError, "ability_round"):
            Rounds([event(), broken])
        for alias in (2.0, True, None):
            self.assertEqual(len(Rounds([event(), dict(broken, payload_tag=alias)]).starts), 1)

    def test_damaged_payloads_unordered_and_skipped_numbers(self):
        rows = [[], [event(), event(2000, 2)], [event(), event(1000, 1)], [event(), event(2000, 0)],
                [event(2000), event(1000, 1)], [event(1000, 1)]]
        bad = event()
        rows.append([bad, dict(event(2000, 1), group="wrong")])
        for field, value in (("payload_name", "Wrong"), ("payload_seconds", 2.), ("payload_tag", 9),
                             ("word0", 4), ("word1", 0), ("time1", 1100), ("group", "Other"),
                             ("raw_payload", bad["raw_payload"][:-1])):
            rows.append([dict(bad, **{field: value})])
        for i, batch in enumerate(rows):
            with self.subTest(i=i), self.assertRaises(WireError):
                Rounds(batch)


class LoadoutTests(unittest.TestCase):
    def test_binding_requires_both_preceding_rows(self):
        inv = loadout()
        inv.observe(7, row())
        inv.observe(12, single())
        result = find(inv)
        self.assertEqual(result, {"slot": 3, "item_index": 0, "slot_row_ordinal": 7, "slot_net_guid": 16,
                                  "contents_row_ordinal": 12, "contents_update_ordinal": 12,
                                  "inventory_net_guid": 14, "item_net_guid": 26})
        self.assertIsNone(find(inv, ordinal=12))
        self.assertIsNone(find(inv, t=9))
        self.assertIsNone(find(inv, packet=1))
        self.assertIsNone(find(inv, who=12))
        self.assertIsNone(find(inv, item=0))
        inv.observe(16, single(0))
        self.assertIsNone(find(inv))
        self.assertIsNone(find(inv, item=0))
        self.assertEqual(find(inv, ordinal=16), result)

    def test_same_item_in_multiple_slots_or_positions_is_ambiguous(self):
        inv = loadout()
        inv.observe(1, row())
        inv.observe(2, row(INV, 14, 6, 18))
        inv.observe(3, single(obj=18))
        inv.observe(4, many([(0, 26), (1, 54)]))
        self.assertIsNone(find(inv))
        inv.observe(5, single(28, obj=18))
        self.assertEqual(find(inv)["slot"], 3)
        inv.observe(6, many([(0, 26), (1, 26)]))
        self.assertIsNone(find(inv))

    def test_multi_item_append_retains_each_physical_origin(self):
        inv = loadout()
        inv.observe(1, row())
        inv.observe(2, many([(0, 26)]))
        inv.observe(3, many([(1, 28)]))
        inv.observe(4, many([(2, 30)]))
        inv.observe(5, many([(0, 34), (1, 36), (2, 30)]))
        self.assertEqual(find(inv, 5)["contents_row_ordinal"], 2)
        self.assertEqual(find(inv, 5)["contents_update_ordinal"], 4)
        self.assertEqual(find(inv, 5, item=28)["contents_row_ordinal"], 3)
        self.assertEqual(find(inv, 5, item=30)["item_index"], 2)
        self.assertIsNone(find(inv))
        self.assertEqual(find(inv, item=36)["contents_row_ordinal"], 5)
        self.assertIsNone(find(inv, 4, item=30))

    def test_a_transferred_slot_does_not_inherit_the_old_slot_object(self):
        inv = loadout()
        inv.observe(1, single())
        inv.observe(2, row())
        inv.observe(3, row(value=18))
        self.assertIsNone(find(inv, 2))
        self.assertEqual(find(inv, 3)["slot_net_guid"], 16)
        self.assertIsNone(find(inv))
        inv.observe(4, single(obj=18))
        self.assertEqual(find(inv)["slot_net_guid"], 18)

    def test_bad_handle_invalidates_current_loadout_without_destroying_earlier_history(self):
        for key, value in (("handle", None), ("handle", 5.), ("object_net_guid", 14.), ("channel_index", 3.)):
            inv = loadout()
            inv.observe(1, row())
            inv.observe(2, single())
            with self.subTest(key=key):
                self.assertNotEqual(inv.observe(3, dict(row(), **{key: value}))["status"], "decoded")
                self.assertIsNone(find(inv, item=26.))
                self.assertIsNone(find(inv))
                self.assertIsNotNone(find(inv, 3))

    def test_invalid_updates_invalidate_prior_binding(self):
        for patch in (dict(value_i64=3), dict(compatible_checksum=0), dict(raw_bits=b"\x01\0", bit_count=16),
                      dict(bit_count=7), dict(channel_index=4), dict(value_str="extra"), dict(value_bool=True)):
            for base in (row(), single()):
                inv = loadout()
                inv.observe(1, row())
                inv.observe(2, single())
                result = inv.observe(3, dict(base, **patch))
                self.assertNotEqual(result["status"], "decoded")
                self.assertIsNone(find(inv))
                self.assertIsNotNone(find(inv, 3))
        inv = loadout()
        inv.observe(1, row())
        inv.observe(2, many([(0, 26)]))
        inv.observe(3, dict(many([(0, 28)]), value_i64=28))
        self.assertNotEqual(inv.observe(4, many([(1, 26)]))["status"], "decoded")
        self.assertIsNone(find(inv))

    def test_component_registration_class_and_open_scope(self):
        for binding in (loadout(actors=[opened(), opened()]), loadout(actors=[dict(opened(), class_path="Item")]),
                        loadout(actors=[dict(opened(), time_ms=12)]), loadout(build="future"),
                        loadout(declared={}), loadout(name="Inventory"), loadout(owner=22)):
            self.assertNotEqual(binding.observe(7, row())["status"], "decoded")
        for field, value in (("object_net_guid", None), ("object_net_guid", 13), ("object_net_guid", 10),
                             ("actor_net_guid", 11), ("group_path", SINGLE), ("field_name", "Unknown")):
            self.assertNotEqual(loadout().observe(7, dict(row(), **{field: value}))["status"], "decoded")
        missing = loadout(declared={**DECL, MULTI: {1: DECL[MULTI][1]}})
        self.assertNotEqual(missing.observe(12, many([(0, 16)]))["status"], "decoded")

    def test_slot_object_must_be_a_separate_dynamic_reference(self):
        for obj in (None, 0, 10, 11):
            self.assertNotEqual(loadout().observe(7, single(obj=obj))["status"], "decoded")

    def test_closed_actor_and_static_items_cannot_supply_bindings(self):
        inv = loadout(actors=[opened(), dict(opened(), event="close", packet_id=8, time_ms=90)])
        inv.observe(1, row())
        inv.observe(2, single())
        self.assertIsNone(find(inv))
        self.assertEqual(find(inv, t=89, packet=7)["item_net_guid"], 26)
        inv.observe(3, single(27))
        self.assertIsNone(find(inv, t=89, packet=7, item=27))
