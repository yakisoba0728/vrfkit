"""Check membership, scope, simultaneous writes and incomplete evidence."""
from __future__ import annotations

from types import SimpleNamespace
import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
from ability_healing import Healing, HEALING
from health_calls import HEAL
from wire_bits import WireError

TABLE = "/Game/UI/InGame/CombatReport/AbilityEffects_Strings.AbilityEffects_Strings"


def healing(*, inventory=True, have_round=True):
    def lookup(who, item, row, i):
        if inventory and (who, item, i) == (20, 210, row["first_row_ordinal"]):
            return {"slot": 4, "item_net_guid": item, "slot_row_ordinal": 5}
        return None

    def at(ms):
        if have_round and 100 < ms < 1000:
            return {"round": 3, "event_row_ordinal": 9, "time_ms": 100}
        return None

    return Healing(SimpleNamespace(at=at), SimpleNamespace(find=lookup))


def heal(i=20, value=2., ms=200, packet=10, *, missing=None, **replace):
    cmd = dict(first_row_ordinal=i, last_row_ordinal=i+8, time_ms=ms, packet_id=packet, actor_net_guid=80,
               function=HEAL, status="decoded", parameters=dict(HealTaken=value, HealCauser=212,
                                                               EventInstigatorPawn=20, EventInstigator=150))
    proof = dict(first_row_ordinal=i, sender=dict(player_state_net_guid=30, character_net_guid=20),
                 controller=dict(controller_net_guid=150), origin=dict(character_net_guid=20, ability_net_guid=210),
                 recipient=dict(player_state_net_guid=90, character_net_guid=80))
    if missing:
        proof[missing] = None
    return cmd, {**proof, **replace}


def target(value=2., previous=None, i=90, **extra):
    return {**dict(value=value, previous_value=previous, player_state_net_guid=90,
                   value_row_ordinal=i, target_index=0, ambiguous=False), **extra}


def update(*values, **extra):
    data = dict(statistic=9, string_table=TABLE, localized_stat="HealingDone", cast_index=5, effect_index=0,
                time_ms=250, packet_id=15, first_seen_ms=220, slot=4, round=3, source_character_net_guid=20,
                source_player_state_net_guid=30, first_row_ordinal=85, parent_row_ordinal=99,
                targets=list(values or [target()]))
    return {**data, **extra}


def compare(h, record=None, **kw):
    item = record or update()
    h.compare(item, **kw)
    return item["targets"][0]["heal_prefix"]


class HealingTests(unittest.TestCase):
    def test_each_call_has_one_recipient_and_one_scope(self):
        table = healing()
        table.offer(*heal())
        table.offer(*heal(30, 3., 210))
        table.offer(*heal(42, 5., 220))
        self.assertEqual([v["basis"] for v in table.heals], ["bound"]*3)
        first = table.heals[0]
        self.assertEqual((first["first_row_ordinal"], first["target_player_state_net_guid"],
                          first["source_player_state_net_guid"], first["source_character_net_guid"],
                          first["recipient_net_guid"], first["round_event_ordinal"], first["round"]),
                         (20, 90, 30, 20, 80, 9, 3))
        self.assertEqual(first["inventory"]["slot_row_ordinal"], 5)
        proof = compare(table, update(target(5.)))
        self.assertEqual(("unique_sum", 2), (proof["result"], proof["calls"]))
        self.assertEqual(proof["first_minus_observation_ms"], -20)
        self.assertEqual([h["amount"] for h in table.heals], [2., 3., 5.])
        for call in table.heals[:2]:
            self.assertEqual(call["counter"], dict(cast_index=5, effect_index=0, target_index=0, value_row_ordinal=90))
        self.assertIsNone(table.heals[-1]["counter"])
        second = compare(table, update(target(5., i=94), cast_index=6))
        self.assertEqual((1, 42), (second["calls"], second["first_call_ordinal"]))
        self.assertEqual(table.heals[-1]["counter"]["cast_index"], 6)
        self.assertEqual([r["counter"]["value_row_ordinal"] for r in table.heals], [90, 90, 94])

    def test_source_slot_round_and_target_must_all_match(self):
        for bad in (dict(slot=5), dict(round=2), dict(source_player_state_net_guid=26),
                    dict(source_character_net_guid=18), dict(targets=[target(player_state_net_guid=54)])):
            table = healing()
            table.offer(*heal())
            self.assertEqual(compare(table, update(**bad))["result"], "no_preceding_call")
            self.assertIsNone(table.heals[0]["counter"])
            self.assertEqual(compare(table)["result"], "unique_sum")

    def test_no_source_no_slot_and_omitted_references(self):
        for missing in ("sender", "recipient", "controller", "origin", "inventory", "round"):
            table = healing(inventory=missing != "inventory", have_round=missing != "round")
            table.offer(*heal(missing=missing if missing not in ("inventory", "round") else None))
            self.assertEqual(table.heals[0]["basis"], "no_"+missing)
            self.assertEqual(compare(table)["result"], "no_preceding_call")
            self.assertIsNone(table.heals[0]["counter"])

    def test_ambiguous_or_bad_source_never_assigns(self):
        for field, value in (("source_character_net_guid", None), ("source_player_state_net_guid", None)):
            table = healing()
            table.offer(*heal())
            self.assertEqual(compare(table, update(**{field: value}))["result"], "no_caster")
        table = healing()
        table.offer(*heal())
        self.assertEqual(compare(table, update(target(ambiguous=True)))["result"], "ambiguous_target")
        self.assertIsNone(table.heals[0]["counter"])
        conflict = update(target(ambiguous=True, previous=2.))
        self.assertEqual(compare(healing(), conflict)["result"], "ambiguous_target")
        cmd, proof = heal()
        for key in ("controller", "sender", "recipient", "origin"):
            broken = {k: v+1 for k, v in proof[key].items()}
            with self.assertRaises(WireError):
                healing().offer(cmd, {**proof, key: broken})

    def test_stat_signature_unchanged_targets_and_bad_inputs(self):
        self.assertEqual(HEALING, (9, TABLE, "HealingDone"))
        table = healing()
        table.offer(*heal())
        for drift in (dict(statistic=8), dict(string_table="Unknown"), dict(localized_stat="DamageDealt")):
            item = update(**drift)
            table.compare(item)
            self.assertNotIn("heal_prefix", item["targets"][0])
        self.assertEqual(compare(table, update(target(previous=2.)))["result"], "unchanged")
        self.assertEqual(compare(table, valid=False)["result"], "rejected_input")
        self.assertIsNone(table.heals[0]["counter"])
        self.assertEqual(compare(table)["result"], "unique_sum")

    def test_a_value_carried_across_a_shift_is_not_a_new_wire_observation(self):
        for pos in (84, 99, 100):
            table = healing()
            table.offer(*heal())
            old = update(target(i=pos))
            self.assertEqual(compare(table, old)["result"], "inherited_value")
            self.assertEqual(compare(table)["result"], "prior_unresolved")
            self.assertIsNone(table.heals[0]["counter"])
        table = healing()
        table.offer(*heal())
        self.assertEqual(compare(table, update(target(i=85)))["result"], "unique_sum")

    def test_no_double_spend_bad_health_pair_or_late_call(self):
        for patch in (dict(status="bad"), dict(function="Other"), dict(first_row_ordinal=0)):
            cmd, proof = heal()
            with self.assertRaises(WireError):
                healing().offer({**cmd, **patch}, proof)
        table = healing()
        table.offer(*heal())
        self.assertEqual(compare(table)["result"], "unique_sum")
        self.assertEqual(compare(table, update(target(i=96), cast_index=6))["result"], "no_preceding_call")
        with self.assertRaises(WireError):
            table.offer(*heal(128, ms=340))
