"""Test physical order, alternative signs and repeated section sets."""
from __future__ import annotations

import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
import health_history as history

HEAL, DECAY = "MulticastNotifyHeal", "MulticastNotifyOverhealDecay"
CHANGE = "MulticastSectionLifeChange"
DAMAGE = "MulticastNotifyDamage_Point"
REG = {84: ("HealthDamageSection", 80), 86: ("ShieldDamageSection", 80), 88: ("AttachedDamageSection", 90)}


def call(index, function, sections, *, actor=80, handler=82, time=500, packet=None, channel=3,
         respawn=7, number=None, status="decoded"):
    values = [dict(ChangedComponent=ref, LifeResult=life, DeltaLife=delta, bAliveAfterChange=True)
              for ref, life, delta in sections]
    if function in (HEAL, DECAY):
        params = {"LifeChangeBySection": values}
    else:
        params = {"LifeChangeEvents": values, "LifeChangeEventIndex": number if number is not None else index,
                  ("RespawnNumber" if function == CHANGE else "VictimRespawnNumber"): respawn}
    return dict(first_row_ordinal=index * 30, last_row_ordinal=index * 30 + 12,
                time_ms=time, packet_id=index if packet is None else packet, channel_index=channel,
                actor_net_guid=actor, object_net_guid=handler, function=function,
                parameters=params if status == "decoded" else None, status=status)


class TestBalances(unittest.TestCase):
    def test_compare_both_signs_and_keep_serialized_delta(self):
        reader = history.Sections(REG)
        first, = reader.observe(call(1, DAMAGE, [(84, 67., -33.)]))
        self.assertEqual((first["section_path"], first["section_outer_net_guid"]), ("HealthDamageSection", 80))
        self.assertEqual(first["event_index"], 1)
        self.assertEqual(first["respawn_number"], 7)
        self.assertIsNone(first["previous"])
        self.assertIsNone(first["residual"])
        self.assertIsNone(first["prior_to_previous_residual"])
        for i, (fn, result, raw, signed, opposite, residual2) in enumerate((
            (HEAL, 73., 6., 6., -12., None),
            (DECAY, 71., 2., -2., 4., -6.),
            (DAMAGE, 51., -20., -20., 40., 2.),
            (CHANGE, 100., -49., 49., -98., 20.),
        ), 2):
            row, = reader.observe(call(i, fn, [(84, result, raw)]))
            self.assertEqual(row["previous"]["first_row_ordinal"], (i - 1) * 30)
            self.assertEqual(row["previous"]["element_index"], 0)
            self.assertEqual(row["delta_life"], raw)
            self.assertEqual(row["change_for_comparison"], signed)
            self.assertEqual(row["residual"], 0.)
            self.assertEqual(row["opposite_residual"], opposite)
            self.assertEqual(row["prior_to_previous_residual"], residual2)
            if fn in (HEAL, DECAY):
                self.assertIsNone(row["respawn_number"])
                self.assertIsNone(row["event_index"])

    def test_missing_identity_and_rejection_cut(self):
        reader = history.Sections(REG)
        for i in (1, 2):
            a, b, c, d = reader.observe(call(i, DAMAGE, [(0, 0., -10.), (88, 8., -2.), (94, 5., -3.), (84, 5., 4.)]))
            self.assertIsNone(a["previous"])
            self.assertIsNone(a["section_path"])
            self.assertEqual(b["section_outer_net_guid"], 90)
            self.assertIsNone(c["section_path"])
        self.assertEqual(b["residual"], -2.)
        self.assertEqual(c["residual"], -3.)
        self.assertEqual(d["residual"], 4.)
        rejected = call(3, HEAL, [], status="health_missing")
        self.assertEqual(reader.observe(rejected), [])
        item, = reader.observe(call(4, HEAL, [(84, 6., 1.)]))
        self.assertIsNone(item["previous"])
        self.assertIsNone(item["prior_to_previous_residual"])

    def test_scope_and_order(self):
        for field, value in (("actor", 90), ("handler", 92), ("time", 499), ("packet", 0),
                             ("channel", 2), ("index", 1)):
            reader = history.Sections(REG)
            reader.observe(call(1, DAMAGE, [(84, 7., 2.)]))
            other, = reader.observe(call(function=HEAL, sections=[(84, 11., 4.)], **{"index": 2, field: value}))
            self.assertIsNone(other["previous"], field)
        read = history.Sections(REG)
        read.observe(call(1, DAMAGE, [(84, 7., -2.)]))
        read.observe(call(2, HEAL, [], actor=18, status="health_actor"))
        hit = call(3, DAMAGE, [])
        del hit["parameters"]["LifeChangeEvents"]
        self.assertEqual(read.observe(hit), [])
        row, = read.observe(call(4, HEAL, [(84, 10., 3.)]))
        self.assertEqual(row["previous"]["first_row_ordinal"], 30)

    def test_duplicate_reference_within_one_array(self):
        read = history.Sections(REG)
        read.observe(call(1, DAMAGE, [(84, 20., -10.)]))
        rows = read.observe(call(2, CHANGE, [(84, 100., -80.), (84, 30., -10.)]))
        for row in rows:
            self.assertTrue(row["repeated_reference"])
            self.assertIsNone(row["previous"])
        item, = read.observe(call(3, DAMAGE, [(84, 10., -5.)]))
        self.assertIsNone(item["previous"])

    def test_record_order_and_previous_snapshots(self):
        reader = history.Sections(REG)
        first, = reader.observe(call(1, HEAL, [(84, 7., 2.)]))
        second, = reader.observe(call(2, HEAL, [(84, 11., 4.)]))
        third, = reader.observe(call(3, HEAL, [(84, 18., 7.)]))
        self.assertEqual(list(first), [
            "first_row_ordinal", "last_row_ordinal", "time_ms", "packet_id", "channel_index",
            "actor_net_guid", "object_net_guid", "function", "element_index", "section_net_guid",
            "section_path", "section_outer_net_guid", "repeated_reference", "event_index",
            "respawn_number", "life_result", "delta_life", "alive_after_change",
            "change_for_comparison", "previous", "residual", "opposite_residual",
            "prior_to_previous", "prior_to_previous_residual"])
        self.assertEqual(list(second["previous"]), [
            "first_row_ordinal", "last_row_ordinal", "time_ms", "packet_id", "channel_index",
            "actor_net_guid", "object_net_guid", "function", "element_index", "life_result",
            "event_index", "respawn_number"])
        self.assertEqual((second["previous"]["life_result"], third["previous"]["life_result"],
                          third["prior_to_previous"]["life_result"]), (7., 11., 7.))


class TestSweeps(unittest.TestCase):
    first = [(84, 100., -13.), (86, 0., 0.), (96, 18., 0.)]
    second = [(86, 0., 0.), (96, 18., 0.), (84, 100., 0.)]
    third = [(96, 0., 18.), (86, 0., 0.), (84, 100., 0.)]

    def test_full_with_new_balance_and_nonadjacent_packets(self):
        read = history.Sections(REG)
        read.observe(call(11, CHANGE, self.first))
        read.observe(call(12, DAMAGE, [(810, 10., -2.)], actor=18))
        read.observe(call(13, CHANGE, self.second, number=12))
        read.observe(call(14, CHANGE, self.third, number=13))
        group, = read.sweeps()
        self.assertEqual(group["first_row_ordinals"], [330, 390, 420])
        self.assertEqual(group["event_indices"], [11, 12, 13])
        self.assertEqual(group["leading_sections"], [84, 86, 96])
        self.assertTrue(group["complete"])
        self.assertFalse(group["same_balances"])
        self.assertEqual(group["changed_sections"], [96])
        self.assertEqual(group["respawn_number"], 7)

    def test_equal_sets_ignore_permutation_and_delta_order(self):
        reader = history.Sections(REG)
        reader.observe(call(1, CHANGE, self.first))
        reader.observe(call(2, CHANGE, self.second))
        row, = reader.sweeps()
        self.assertTrue(row["same_balances"])
        self.assertFalse(row["complete"])
        self.assertEqual(row["changed_sections"], [])

    def test_split_at_discontinuity_or_repeated_leader(self):
        for other in (
            call(2, CHANGE, self.first), call(2, CHANGE, self.second, respawn=8),
            call(2, CHANGE, self.second, actor=90), call(2, CHANGE, self.second, handler=20),
            call(2, CHANGE, self.second, time=502), call(2, CHANGE, self.second, packet=0),
            call(2, CHANGE, self.second, number=3), call(2, CHANGE, self.second[:-1]),
            call(2, CHANGE, self.second, channel=4), call(1, CHANGE, self.second, number=2),
        ):
            reader = history.Sections(REG)
            reader.observe(call(1, CHANGE, self.first))
            reader.observe(other)
            self.assertEqual(list(reader.sweeps()), [], other)

    def test_intervening_damage_or_rejected_call_is_a_barrier(self):
        for cause in (call(2, DAMAGE, [(84, 20., -9.)]), call(2, HEAL, [], status="missing")):
            reader = history.Sections(REG)
            reader.observe(call(1, CHANGE, self.first))
            reader.observe(cause)
            reader.observe(call(3, CHANGE, self.second, number=2))
            self.assertEqual(list(reader.sweeps()), [])
