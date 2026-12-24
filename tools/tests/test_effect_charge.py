"""A timed percentage series needs separate evidence of a release."""
from __future__ import annotations

import struct
import unittest

import test_charge_fields as f
import test_effect_timeline as line
from effect_charge import Charges
from reload_evidence import Equipment
from wire_fixtures import packed

PLAY = "FXC_Breach_E_Equipped_C"


def prepare(*, percent=.500000001, omit=False, change=None, skip=(), duplicate=(), reorder=None, decoder=None):
    decoder = decoder or f.reader()
    gear = Equipment(decoder)
    result = Charges(decoder, gear)
    supplied = f.row(f.CNC, 1, b"\0\0", bits=9, packet=51) if omit else f.row(
        f.CNC, 1, struct.pack("<d", percent), packet=51)
    writes = {
        10: f.row(f.ITEM, 11, packed(20), time=10, packet=5),
        11: f.row(f.INV, 21, packed(40), time=15, packet=6),
        15: f.row(f.MACHINE, 2, packed(48), time=20, packet=10),
        30: f.row(f.ZONE, 11, packed(40), packet=50),
        31: f.row(f.ZONE, 13, packed(20), packet=50),
        32: f.row(f.ZONE, 16, struct.pack("<ddd", *f.POS), packet=50),
        36: supplied,
        40: f.row(f.STATS, 4, b"\5"),
        42: f.row(f.STATS, 8, struct.pack("<ddd", *f.POS)),
        44: f.row(f.MACHINE, 2, packed(50)),
        45: f.row(f.MACHINE, 4, struct.pack("<f", 70.)),
        46: f.row(f.COOL, 3, struct.pack("<d", 70.000001)),
        47: f.row(f.COOL, 4, b"\1", bits=1),
        48: f.row(f.CHARGE, 2, struct.pack("<i", 0)),
        49: f.row(f.PC, 26, struct.pack("<f", 70.)),
        60: f.row(f.CNC, 0, None, bits=0, time=1201, packet=80),
    }
    for i, entry in sorted(writes.items(), key=lambda pair: (reorder or {}).get(pair[0], pair[0])):
        if i in skip:
            continue
        row = entry | (change or {}).get(i, {})
        i = (reorder or {}).get(i, i)
        if decoder.relevant(row):
            result.observe(i, row)
            if i in duplicate:
                result.observe(i + 1, row)
        else:
            gear.observe(i, row)
    return result


def add(evidence, samples=((19, 22, 0.), (23, 100, .5)), *, path=PLAY, context=40, actor=20, ident=8):
    sequence = line.Timeline()
    line.observe(sequence, line.PLAY, 12, time=18, packet=8, container_path=path, context_net_guid=context,
                 effect_id=ident, target_class=f.PC, target_net_guid=actor)
    for index, time, _ in samples:
        line.observe(sequence, line.UPDATE, index, time=time, packet=min(index, 48), effect_id=ident,
                     target_net_guid=actor, target_class=f.PC)
    for link, (_, _, v) in zip(sequence.links(), samples, strict=True):
        evidence.update(link, {"floats": {"FXC.Percentage": v}})


def release(*, samples=None, **changes):
    h = prepare(**changes)
    add(h, samples) if samples is not None else add(h)
    item, = h.releases()
    return item


class ChargeTests(unittest.TestCase):
    def test_exact_f32_rounding_same_tick_and_independent_observations(self):
        r = release()
        self.assertEqual(r["source_row_ordinal"], 36)
        self.assertEqual(r["charge_percent"], .500000001)
        self.assertEqual(r["actor_net_guid"], 60)
        self.assertEqual(r["detonate_row_ordinal"], 60)
        self.assertEqual(r["detonate_delay_ms"], 1101)
        m = r["evidence"]
        self.assertEqual(m["effect_id"], 8)
        self.assertEqual(m["update_row_ordinal"], 23)
        self.assertEqual(m["update_percent"], .5)
        self.assertTrue(m["percentage_agrees"])
        self.assertEqual(m["item_net_guid"], 40)
        self.assertEqual(m["character_net_guid"], 20)
        self.assertEqual(m["equipped_row_ordinal"], 11)
        self.assertEqual(m["owner_row_ordinal"], 30)
        self.assertEqual(m["instigator_row_ordinal"], 31)
        self.assertEqual(m["charge_row_ordinal"], 15)
        self.assertEqual(m["unequip_row_ordinal"], 44)
        self.assertEqual(m["slot_row_ordinal"], 40)
        self.assertEqual(m["cast_location_row_ordinal"], 42)
        self.assertEqual(m["position_row_ordinal"], 32)
        self.assertTrue(m["location_agrees"])
        self.assertEqual(m["charge_remaining"], 0)
        self.assertTrue(m["cooldown_active"])
        self.assertTrue(m["world_time_agrees"])
        self.assertEqual(m["cooldown_start"], 70.000001)

    def test_no_matching_release_means_no_derived_cast(self):
        h = prepare(skip=(36,))
        add(h, ((19, 22, 0.), (23, 100, 1.)))
        self.assertEqual(list(h.releases()), [])
        s, = h.series()
        self.assertEqual(s["update_rows"], [19, 23])
        self.assertEqual(s["last_percentage"], 1.)
        self.assertEqual(s["play_row_ordinal"], 12)
        self.assertEqual(s["release_rows"], [])

    def test_same_tick_repeat_preserved_omitted_and_disagreement_are_distinct(self):
        h = prepare(omit=True)
        add(h, ((18, 22, 0.), (23, 100, 0.), (28, 100, 0.)))
        r, = h.releases()
        self.assertIsNone(r["charge_percent"])
        self.assertIsNone(r["evidence"]["percentage_agrees"])
        self.assertEqual(r["evidence"]["update_row_ordinal"], 28)
        self.assertEqual(r["evidence"]["update_percent"], 0.)
        series, = h.series()
        self.assertEqual(series["release_rows"], [36])
        self.assertEqual(series["update_rows"], [18, 23, 28])
        self.assertEqual(list(h.releases()), [r])
        self.assertEqual(next(h.series())["release_rows"], [36])
        self.assertFalse(release(percent=.50001)["evidence"]["percentage_agrees"])

    def test_no_missing_or_wrong_origin_resolution_and_no_prior_release(self):
        for key in (30, 31):
            self.assertIsNone(release(skip=(key,))["evidence"])
            self.assertIsNone(release(duplicate=(key,))["evidence"])
        for i, mutation in ((30, {"time_ms": 101}), (31, {"packet_id": 51}), (30, {"raw_bits": packed(20)}),
                            (31, {"compatible_checksum": 1}), (36, {"packet_id": 52})):
            with self.subTest(source=i):
                self.assertIsNone(release(change={i: mutation})["evidence"])
        for sample in ((), ((27, 99, .5),), ((38, 100, .5),)):
            self.assertIsNone(release(samples=sample)["evidence"])
        for changes in (dict(path="FXC_Wrong_C"), dict(context=30), dict(actor=24)):
            h = prepare()
            add(h, **changes)
            self.assertIsNone(next(h.releases())["evidence"])
        h = prepare()
        add(h)
        add(h, ident=9)
        self.assertIsNone(next(h.releases())["evidence"])

    def test_supporting_evidence_is_never_filled_by_a_nearby_write(self):
        missing = release(skip=(11, 15, 40, 44, 45, 48, 60))
        self.assertIsNone(missing["detonate_row_ordinal"])
        self.assertIsNone(missing["detonate_delay_ms"])
        m = missing["evidence"]
        for key in ("equipped_row_ordinal", "charge_row_ordinal", "unequip_row_ordinal", "slot_row_ordinal",
                    "location_agrees", "world_time_agrees", "charge_remaining"):
            self.assertIsNone(m[key])
        self.assertIsNone(release(duplicate=(47,))["evidence"]["cooldown_active"])
        for key, changes in (("location_agrees", {42: {"raw_bits": struct.pack("<ddd", 0, 0, 0)}}),
                             ("world_time_agrees", {46: {"raw_bits": struct.pack("<d", 70.001)}})):
            self.assertFalse(release(change=changes)["evidence"][key])
        for i, change, key in ((44, dict(time_ms=101), "unequip_row_ordinal"),
                               (40, dict(raw_bits=b"\4"), "slot_row_ordinal"),
                               (42, dict(packet_id=60), "cast_location_row_ordinal"),
                               (42, dict(field_name=f.ROOT_ARRAY + "[1]." + f.POINT), "cast_location_row_ordinal"),
                               (48, dict(compatible_checksum=1), "charge_remaining")):
            self.assertIsNone(release(change={i: change})["evidence"][key])

    def test_state_order_object_identity_and_unsolicited_evidence(self):
        for i, change, key in ((11, dict(raw_bits=packed(60)), "equipped_row_ordinal"),
                               (15, dict(raw_bits=packed(50)), "charge_row_ordinal"),
                               (44, dict(raw_bits=packed(48)), "unequip_row_ordinal"),
                               (44, dict(packet_id=50), "unequip_row_ordinal"),
                               (32, dict(compatible_checksum=0), "position_row_ordinal"),
                               (32, dict(time_ms=101), "position_row_ordinal"),
                               (32, dict(packet_id=51), "position_row_ordinal")):
            with self.subTest(source=i, change=change):
                self.assertIsNone(release(change={i: change})["evidence"][key])
        decoder = f.reader(reg=f.REG | {28: ("Comp_AbilityStatisticsReplicator", 20)})
        r = release(change={42: {"object_net_guid": 28}}, decoder=decoder)
        self.assertIsNone(r["evidence"]["cast_location_row_ordinal"])
        self.assertIsNone(release(reorder={42: 39})["evidence"]["cast_location_row_ordinal"])
        self.assertIsNone(release(reorder={32: 38})["evidence"]["position_row_ordinal"])
        self.assertIsNone(release(reorder={31: 29})["evidence"])
        self.assertIsNone(release(reorder={60: 35})["detonate_row_ordinal"])
        for delta in ({"time_ms": 99}, {"packet_id": 50}, {"compatible_checksum": 2}):
            self.assertIsNone(release(change={60: delta})["detonate_row_ordinal"])
        self.assertIsNone(release(change={36: {"time_ms": 1202}})["detonate_row_ordinal"])
        self.assertEqual(list(prepare(change={36: {"handle": 2}}).releases()), [])

    def test_both_participants_must_still_be_live_at_the_rpc(self):
        for actor in (20, 40):
            end = dict(actor_net_guid=actor, class_path=None, event="close", channel_index=actor // 2,
                       packet_id=50, time_ms=100)
            decoder = f.reader(actors=f.roster() + [end])
            self.assertIsNone(release(decoder=decoder)["evidence"])

    def test_unrelated_starts_managers_tags_and_later_packets(self):
        for delta in (dict(context_net_guid=90), dict(target_class="Other"), dict(function=line.CLIENT),
                      dict(basis="different_manager"), dict(floats={})):
            h = prepare()
            timeline = line.Timeline()
            line.observe(timeline, line.PLAY, 12, time=18, container_path=PLAY,
                         context_net_guid=40, target_class=f.PC)
            line.observe(timeline, line.UPDATE, 20, time=100, target_class=f.PC)
            link, = timeline.links()
            event = {"floats": delta.get("floats", {"FXC.Percentage": .5})}
            link["basis"] = delta.get("basis", link["basis"])
            link["anchor"].update(delta)
            h.update(link, event)
            self.assertEqual(list(h.series()), [])
        h = prepare()
        timeline = line.Timeline()
        line.observe(timeline, line.PLAY, 12, time=18, container_path=PLAY,
                     context_net_guid=40, target_class=f.PC)
        line.observe(timeline, line.UPDATE, 20, time=100, packet=52, target_class=f.PC)
        h.update(next(timeline.links()), {"floats": {"FXC.Percentage": .5}})
        self.assertIsNone(next(h.releases())["evidence"])

    def test_machine_conflict_ambiguity_follows_later_history(self):
        reg = f.REG | {56: ("EquippableStateMachine", 40)}
        h = prepare(decoder=f.reader(reg=reg))
        add(h)
        first = next(h.releases())["evidence"]
        self.assertEqual((first["charge_row_ordinal"], first["unequip_row_ordinal"]), (15, 44))
        h.gear.observe(70, f.row(f.MACHINE, 2, packed(50), time=100, packet=55) | {"object_net_guid": 56})
        conflict = next(h.releases())["evidence"]
        self.assertIsNotNone(conflict)
        self.assertIsNone(conflict["charge_row_ordinal"])
        self.assertIsNone(conflict["unequip_row_ordinal"])
        del h.gear.states[40, 56]
        restored = next(h.releases())["evidence"]
        self.assertEqual((restored["charge_row_ordinal"], restored["unequip_row_ordinal"]), (15, 44))

    def test_state_bisect_ties_and_rejected_predecessor_are_preserved(self):
        h = prepare()
        add(h)
        h.gear.states[40, 46][-1]["physical_row_ordinal"] = 36
        tied = next(h.releases())["evidence"]
        self.assertEqual((tied["charge_row_ordinal"], tied["unequip_row_ordinal"]), (15, 36))

        h = prepare()
        add(h)
        seq = h.gear.states[40, 46]
        seq.insert(1, dict(seq[1], state_path="StateComponent_Charge"))
        first_tie = next(h.releases())["evidence"]
        self.assertEqual((first_tie["charge_row_ordinal"], first_tie["unequip_row_ordinal"]), (15, None))

        h = prepare(skip=(44,))
        h.gear.observe(20, f.row(f.MACHINE, 2, packed(99), time=20, packet=11))
        add(h)
        rejected = next(h.releases())["evidence"]
        self.assertIsNone(rejected["charge_row_ordinal"])
        self.assertEqual(h.gear.states[40, 46][-1]["status"], "equipment_state")

    def test_repeated_updates_and_series_accepts_precomputed_releases(self):
        h = prepare()
        add(h, ((18, 22, 0.), (20, 22, .1), (23, 100, .2), (28, 100, .3)))
        releases = list(h.releases())
        series, = h.series()
        self.assertEqual(series["update_rows"], [18, 20, 23, 28])
        self.assertEqual((series["first_percentage"], series["last_percentage"]), (0., .3))
        self.assertEqual(series["release_rows"], [36])
        self.assertEqual(list(h.series(releases)), [series])
        self.assertEqual(list(h.series(iter(releases))), [series])
        self.assertEqual(releases, list(h.releases()))
        self.assertEqual(next(h.series([dict(releases[0], source_row_ordinal=99)]))["release_rows"], [99])
