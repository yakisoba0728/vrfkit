"""Different managers sharing an instigator, owner or projectile chain."""
from __future__ import annotations

import unittest

import test_continuous_effects as fx
import test_effect_custody as evidence
import test_effect_timeline as timeline
from effect_custody import Custody
from effect_projectiles import Projectiles
from movement_evidence import Actors
from wire_fixtures import field_row, packed

GUIDE = "/Game/Characters/Guide/S0/Ability_E/"
SCREEN = "/Game/Characters/Pandemic/S0/Ability_E/"
GRENADE = "/Game/Characters/Pandemic/S0/Ability_4/"
PROFILES = (
    (GUIDE, "Guide", "Projectile_Guide_E_HawkFlash", "Ability_Guide_E_HawkFlash",
     "FXC_Guide_ProjectileLoop_InstigatorOnly"),
    (SCREEN, "Pandemic", "GameObject_Pandemic_E_SmokeScreenManager", "Ability_Pandemic_E_SmokeScreen",
     "FXC_Pandemic_E_SmokeScreen_CooldownParticles"),
    (GRENADE, "Pandemic", "Projectile_Pandemic_4_SmokeGrenade", "Ability_Pandemic_4_SmokeGrenade",
     "FXC_Pandemic_4_Smoke_CooldownParticles"),
)


def call(profile=0, *, change=None, fields=None, remove=(), extra=(), classes=None,
         start=None, stop=None, close=None, opened=None, build=fx.BUILD, collide=False):
    root, character, effect, ability, container = PROFILES[profile]
    player = f"/Game/Characters/{character}/{character}_PC.{character}_PC_C"
    target = root + effect + "." + effect + "_C"
    item = root + ability + "." + ability + "_C"
    roles = {20: player, 60: item, 70: target, 80: target} | (classes or {})
    actors = [dict(actor_net_guid=a, channel_index=a // 10, time_ms=1 if a != 80 else 60,
                   packet_id=1 if a != 80 else 60, class_path=g, event="open") for a, g in roles.items()]
    actors[3].update(opened or {})
    if close is not False:
        actors.append(dict(actor_net_guid=70, channel_index=7, event="close", class_path=None,
                           time_ms=90 if profile == 0 else 50, packet_id=91 if profile == 0 else 50) | (close or {}))
    actors.extend(extra)
    dec = {g: {11: ("Owner", 1022089157), 13: ("Instigator", 220456479)} for g in (target, item)}
    dec[evidence.INVENTORY] = {21: ("NewCurrentEquippable", 3387035138)}
    decoder = fx.wire.Decoder(build, dec, evidence.REG, Actors(actors))
    gear = Custody(decoder).gear
    tracker = Projectiles(gear)
    writes = {}
    for i, a, owner, instigator in ((10, 60, 20, 20), (30, 70, 60, 20), (70, 80, 60, 20)):
        for j, value in enumerate((owner, instigator)):
            name, crc = dec[roles[a]][11 + 2 * j] if roles[a] in dec else ("Unknown", 0)
            writes[i + j] = field_row(actor_net_guid=a, channel_index=a // 10, time_ms=i, packet_id=i,
                                      group_path=roles[a], field_name=name, handle=11 + 2 * j,
                                      compatible_checksum=crc, raw_bits=packed(value), bit_count=8)
    writes[21] = evidence.equip(20, 21) | {"channel_index": 2}
    for i, row in (fields or {}).items():
        writes[i] = dict(writes[row[0]]) | row[1]
    records = {}
    for i, row in sorted(writes.items()):
        if i in remove:
            continue
        row.update((change or {}).get(i, {}))
        if tracker.origins.relevant(row):
            records[i] = tracker.origins.observe(i, row)
        else:
            records[i] = gear.observe(i, row)
    commands = timeline.Timeline()
    params = dict(target_net_guid=70, target_class=target, manager_net_guid=72,
                  target_open_ordinal=2, container_path=container + "_C", container_package=root + container,
                  context_net_guid=20 if profile == 0 else None)
    timeline.observe(commands, timeline.PLAY, 40, **(params | (start or {})))
    if collide:
        timeline.observe(commands, timeline.PLAY, 42, **params)
    params = dict(target_net_guid=20 if profile == 0 else 80, target_class=player if profile == 0 else target,
                  manager_net_guid=22 if profile == 0 else 82, target_open_ordinal=0 if profile == 0 else 3)
    timeline.observe(commands, timeline.STOP, 90, **(params | (stop or {})))
    link, = commands.links()
    return tracker.match(link, commands), link, records


class ProjectileTests(unittest.TestCase):
    def test_instigator_stop_retains_original_target_and_close_packet(self):
        r, link, evidence_rows = call()
        self.assertEqual(r["kind"], "instigator_stop")
        self.assertEqual(r["play_row_ordinal"], 40)
        self.assertEqual(r["play_actor_net_guid"], 70)
        self.assertEqual(r["play_close_actor_ordinal"], 4)
        self.assertEqual(r["character_net_guid"], 20)
        self.assertEqual(r["ability_net_guid"], 60)
        self.assertEqual(r["play_equipment_row_ordinal"], 21)
        self.assertEqual(r["ability_at_play"], [10, 11])
        self.assertEqual(r["ability_at_stop"], [10, 11])
        self.assertEqual(r["source_at_play"], [30, 31])
        self.assertIsNone(r["source_at_stop"])
        self.assertEqual(link["basis"], "different_manager")
        self.assertIsNone(link["anchor"])
        self.assertEqual(evidence_rows[31]["raw_bits_hex"], packed(20).hex())
        self.assertEqual(evidence_rows[31]["value"], 20)
        self.assertEqual(evidence_rows[31]["status"], "decoded")

    def test_smoke_requires_a_distinct_actor_after_the_first_closes(self):
        for profile in (1, 2):
            r, link, _ = call(profile, remove=[21])
            self.assertEqual(r["kind"], "successive_sources")
            self.assertEqual(r["source_at_stop"], [70, 71])
            self.assertEqual(r["source_at_play"], [30, 31])
            self.assertIsNone(r["play_equipment_row_ordinal"])
            self.assertEqual(link["basis"], "different_manager")
            for kwargs in (dict(opened={"time_ms": 50}), dict(opened={"packet_id": 50}),
                           dict(close=False), dict(start={"context_net_guid": 20}),
                           dict(change={70: {"raw_bits": packed(20)}}), dict(change={71: {"raw_bits": packed(60)}}),
                           dict(stop={"target_net_guid": 20}), dict(stop={"target_net_guid": 70}),
                           dict(remove=[70]), dict(remove=[71]), dict(classes={80: fx.PC})):
                with self.subTest(profile=profile, kwargs=kwargs):
                    self.assertIsNone(call(profile, **kwargs)[0])

    def test_context_chronology_class_and_held_item_are_independent(self):
        for kwargs in (dict(close=False), dict(close={"time_ms": 91}), dict(close={"packet_id": 90}),
                       dict(close={"channel_index": 0}), dict(stop={"target_net_guid": 80}),
                       dict(start={"context_net_guid": 60}), dict(start={"context_net_guid": None}),
                       dict(start={"container_package": "/Game/Other"}), dict(start={"container_path": "Test_C"}),
                       dict(start={"target_net_guid": 80}), dict(stop={"local": True}), dict(collide=True),
                       dict(remove=[21]), dict(change={21: {"raw_bits": packed(70)}}),
                       dict(change={21: {"packet_id": 42}}), dict(classes={20: fx.PC}),
                       dict(classes={70: fx.PC}), dict(classes={60: fx.GUN}), dict(build="new"),
                       dict(extra=[dict(event="close", actor_net_guid=60, channel_index=6,
                                        packet_id=80, time_ms=80, class_path=None)])):
            with self.subTest(kwargs=kwargs):
                self.assertIsNone(call(**kwargs)[0])

    def test_every_origin_needs_two_references_at_both_ends(self):
        for index in (10, 11, 30, 31):
            for kwargs in (dict(remove=[index]), dict(change={index: {"time_ms": 41}}),
                           dict(change={index: {"raw_bits": packed(0)}}),
                           dict(change={index: {"raw_bits": packed(80)}})):
                with self.subTest(kwargs=kwargs):
                    self.assertIsNone(call(**kwargs)[0])
        for index in (10, 11):
            self.assertIsNone(call(fields={55: (index, {"raw_bits": packed(80)})})[0])
            self.assertIsNone(call(change={index: {"raw_bits": packed(80)}}, fields={55: (index, {})})[0])
            self.assertEqual(call(fields={55: (index, {})})[0]["ability_at_stop"][index - 10], 55)

    def test_conflicting_instigator_projections_invalidate_the_latest_witness(self):
        for change in ({"value_bool": False}, {"value_str": ""}, {"value_f64": 20.}, {"channel_index": 7.}):
            with self.subTest(change=change):
                result, _, records = call(fields={35: (31, change)})
                self.assertIsNone(result)
                self.assertIsNone(records[35]["value"])
                self.assertNotEqual(records[35]["status"], "decoded")

    def test_bad_instigator_breaks_the_series_and_keeps_the_window(self):
        self.assertEqual(call(build="later")[2][31]["status"], "source_actor")
        path = GUIDE + "Ability_Guide_E_HawkFlash.Ability_Guide_E_HawkFlash_C"
        for edit in ({"channel_index": 9}, {"group_path": path}, {"compatible_checksum": 7},
                     {"handle": 11}, {"object_net_guid": 0}, {"bit_count": 7}, {"raw_bits": b"\x01"},
                     {"value_i64": 9}):
            with self.subTest(edit=edit):
                r, _, records = call(fields={35: (31, edit)})
                self.assertIsNone(r)
                self.assertNotEqual(records[35]["status"], "decoded")
                self.assertIsNone(records[35]["value"])
                self.assertEqual(records[35]["raw_bits_hex"], edit.get("raw_bits", packed(20)).hex())
