"""Owner changes, halo writes and stopped inspection commands on another pawn."""
from __future__ import annotations

import unittest

import test_continuous_effects as fx
import test_effect_timeline as timeline
from movement_evidence import Actors
from wire_fixtures import field_row, packed
from continuous_effects import Decoder
from effect_custody import Custody

BOMB = "/Game/Equippables/Bomb/BombEquippable.BombEquippable_C"
INVENTORY = "/Script/ShooterGame.AresInventory"
REG = fx.REG | {
    28: ("InventoryComponent", 20), 38: ("InventoryComponent", 24),
    66: ("IdleState", 60), 68: ("EquippableStateMachine", 60),
}
OWNER = {11: ("Owner", 1022089157)}
INSPECT = "FXC_Test_Inspect_C"


def history(*, registry=REG, build=fx.BUILD, more=(), weapon=fx.GUN):
    initial = fx.actors()
    initial[-1]["class_path"] = weapon
    actors = [*initial, dict(actor_net_guid=90, class_path=BOMB, time_ms=10, packet_id=1,
                               event="open", channel_index=12), *more]
    declared = {weapon: OWNER, BOMB: OWNER, INVENTORY: {21: ("NewCurrentEquippable", 3387035138)}}
    return Custody(Decoder(build, declared, registry, Actors(actors)))


def owner(pawn, time, item=60):
    data = packed(pawn)
    return field_row(actor_net_guid=item, channel_index=4 if item == 60 else 12, time_ms=time,
                     packet_id=time, group_path=fx.GUN if item == 60 else BOMB, field_name="Owner",
                     handle=11, compatible_checksum=1022089157, raw_bits=data, bit_count=len(data) * 8)


def equip(pawn, time, item=60):
    data = packed(item)
    return field_row(actor_net_guid=pawn, object_net_guid=28 if pawn == 20 else 38,
                     channel_index=3 if pawn == 20 else 5, time_ms=time, packet_id=time,
                     group_path=INVENTORY, field_name="NewCurrentEquippable", handle=21,
                     compatible_checksum=3387035138, raw_bits=data, bit_count=len(data) * 8)


def link(h, *, context=66, path=INSPECT, ident=87, stop=24, broken=False, hold=True,
         end=timeline.STOP, at=60, holder=24, weapon=fx.GUN):
    h.observe(20, owner(20, 20) | {"group_path": weapon})
    h.observe(21, equip(20, 21))
    h.observe(at, owner(holder, 60) | {"group_path": weapon})
    if broken:
        h.observe(65, owner(24, 65) | {"compatible_checksum": 0})
    if hold:
        h.observe(70, equip(24, 70))
    commands = timeline.Timeline()
    timeline.observe(commands, timeline.PLAY, 50, context_net_guid=context, container_path=path)
    timeline.observe(commands, end, 80, effect_id=ident, target_net_guid=stop, manager_net_guid=26,
                     target_open_ordinal=1)
    rec, = commands.links()
    return h.transfer(rec, commands)


class InspectionTests(unittest.TestCase):
    def test_melee_has_its_own_idle_state_and_two_explicit_owner_writes(self):
        item = "/Game/Equippables/Melee/Test/Test.Test_C"
        path = "FXC_Melee_Test_InspectState_C"
        reg = {k: v for k, v in REG.items() if k != 68} | {66: ("FirstAttackIdle", 60)}
        h = history(weapon=item, registry=reg)
        record = link(h, weapon=item, path=path)
        self.assertEqual(record["item_class"], item)
        self.assertEqual(record["stop_owner_row_ordinal"], 60)
        self.assertEqual(record["play_equipment_row_ordinal"], 21)
        self.assertEqual(record["stop_equipment_row_ordinal"], 70)
        self.assertIsNone(link(history(weapon=item, registry=reg), weapon=item, path=path, holder=0))
        self.assertIsNone(link(history(weapon=item), weapon=item, path=path))
        self.assertIsNone(link(history(registry=reg), path=path))
        self.assertIsNone(link(history(weapon=item, registry=reg), weapon=item))
        self.assertIsNone(link(history(weapon=item, registry=reg), weapon=item, path=path, context=64))

    def test_one_item_two_owners_no_inferred_lifetime(self):
        item = link(history())
        self.assertEqual(item["item_net_guid"], 60)
        self.assertEqual(item["item_class"], fx.GUN)
        self.assertEqual(item["play_row_ordinal"], 50)
        self.assertEqual(item["context_net_guid"], 66)
        self.assertEqual(item["play_character_net_guid"], 20)
        self.assertEqual(item["play_container"], INSPECT)
        self.assertEqual(item["play_owner_row_ordinal"], 20)
        self.assertEqual(item["stop_owner_row_ordinal"], 60)
        self.assertEqual(item["play_equipment_row_ordinal"], 21)
        self.assertEqual(item["stop_equipment_row_ordinal"], 70)
        self.assertIsNone(link(history(), hold=False)["stop_equipment_row_ordinal"])

    def test_no_later_write_stale_owner_wrong_state_or_gun_can_supply_an_endpoint(self):
        for kw in (dict(broken=True), dict(context=64), dict(context=None), dict(stop=20), dict(ident=5),
                   dict(path="FXC_Test_Reload_C"), dict(end=timeline.UPDATE), dict(at=51), dict(holder=0),
                   dict(stop=20, holder=20)):
            with self.subTest(kw=kw):
                self.assertIsNone(link(history(), **kw))
        self.assertIsNone(link(history(registry=REG | {66: ("IdleState", 20)})))
        self.assertIsNone(link(history(registry=REG | {67: ("IdleState", 60)}), context=67))
        self.assertIsNone(link(history(weapon=BOMB), weapon=BOMB))
        close = dict(event="close", actor_net_guid=60, channel_index=4, packet_id=79, time_ms=79, class_path=None)
        self.assertIsNone(link(history(more=[close])))
        self.assertIsNone(link(history(more=[fx.actors()[-1]])))

    def test_ambiguous_or_wrong_identity_no_transfer(self):
        h = history()
        h.observe(20, owner(20, 20))
        h.observe(60, owner(24, 60))
        for identity in (dict(local=True), dict(transient=True), dict(source_id="0")):
            commands = timeline.Timeline()
            timeline.observe(commands, timeline.PLAY, 50, context_net_guid=66, container_path=INSPECT)
            timeline.observe(commands, timeline.STOP, 80, target_net_guid=24, manager_net_guid=26, **identity)
            self.assertIsNone(h.transfer(next(commands.links()), commands))
        commands = timeline.Timeline()
        for i in (50, 55):
            timeline.observe(commands, timeline.PLAY, i, context_net_guid=66, container_path=INSPECT)
        timeline.observe(commands, timeline.STOP, 80, target_net_guid=24, manager_net_guid=26)
        self.assertIsNone(h.transfer(next(commands.links()), commands))


def mark(h, i, a, t, value):
    h.halo(i, t, {"target_net_guid": a, "floats": {"Gameplay.HasBomb": value, "Gameplay.NonVerbalComm": 1.}})


class HaloTests(unittest.TestCase):
    def test_owner_can_follow_effect_on_same_tick_and_bomb_close_keeps_its_actor_ordinal(self):
        close = dict(event="close", actor_net_guid=90, channel_index=12, packet_id=100, time_ms=100, class_path=None)
        h = history(more=[close])
        mark(h, 10, 20, 40, 2.)
        self.assertEqual(h.observe(12, owner(20, 40, 90))["status"], "decoded")
        h.observe(22, owner(24, 70, 90))
        mark(h, 23, 20, 70, 1.)
        mark(h, 25, 24, 70, 2.)
        mark(h, 30, 24, 100, 1.)
        vals = list(h.changes())
        self.assertEqual([r["kind"] for r in vals], ["acquired", "released", "acquired", "closed"])
        self.assertEqual([r["character_net_guid"] for r in vals], [20, 20, 24, 24])
        self.assertEqual([r["time_ms"] for r in vals], [40, 70, 70, 100])
        self.assertEqual([r["halo_rows"] for r in vals], [[10], [23], [25], [30]])
        self.assertEqual([r["owner_row_ordinal"] for r in vals], [12, 22, 22, 22])
        self.assertEqual([r["prior_owner_row_ordinal"] for r in vals], [None, 12, 12, None])
        self.assertEqual(vals[-1]["close_actor_row_ordinal"], 4)
        self.assertEqual(list(h.unmatched()), [])

    def test_repeated_haloes_wrong_direction_actor_or_time_and_no_marker(self):
        h = history()
        for i in (10, 11):
            mark(h, i, 20, 100, 2.)
        mark(h, 12, 24, 100, 2.)
        mark(h, 13, 20, 100, 1.)
        mark(h, 14, 20, 101, 2.)
        h.observe(15, owner(20, 100, 90))
        h.observe(22, owner(0, 140, 90))
        a, b = h.changes()
        self.assertEqual(a["halo_rows"], [10, 11])
        self.assertEqual(b["halo_rows"], [])
        self.assertEqual(list(h.unmatched(set(a["halo_rows"]))), list(h.unmatched()))
        self.assertEqual(len(list(h.unmatched(set()))), 4)
        self.assertEqual(sorted(i for r in h.unmatched() for i in r["halo_rows"]), [12, 13, 14])
        self.assertEqual([r["halo_value"] for r in h.unmatched()], [2., 1., 2.])

    def test_time_packet_and_repeated_owner_controls(self):
        for clock in ("time_ms", "packet_id"):
            h = history()
            h.observe(10, owner(20, 50, 90))
            h.observe(11, owner(20, 60, 90))
            h.observe(12, owner(24, 70, 90) | {clock: 59})
            vals = list(h.changes())
            self.assertEqual([r["kind"] for r in vals], ["acquired", "acquired"])
            self.assertIsNone(vals[1]["prior_owner_row_ordinal"])

    def test_closed_item_carried_by_non_character_has_no_player_marker(self):
        close = dict(event="close", actor_net_guid=90, channel_index=12, packet_id=100, time_ms=100, class_path=None)
        h = history(more=[close])
        h.observe(10, owner(60, 50, 90))
        self.assertEqual(list(h.changes()), [])

    def test_rejected_owner_breaks_prior_evidence_and_not_every_owner_is_a_player(self):
        h = history()
        h.observe(20, owner(20, 20, 90))
        bad = h.observe(21, owner(24, 40, 90) | {"value_i64": 20})
        self.assertNotEqual(bad["status"], "decoded")
        self.assertIsNone(bad["value"])
        h.observe(22, owner(60, 60, 90))
        h.observe(23, owner(24, 70, 90))
        mark(h, 24, 20, 60, 1.)
        self.assertEqual([(r["kind"], r["character_net_guid"]) for r in h.changes()],
                         [("acquired", 20), ("acquired", 24)])
        self.assertEqual(list(h.unmatched())[0]["halo_rows"], [24])
