"""Independent damage, roster, combat report and KillData witnesses."""
from __future__ import annotations

import struct
import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
from test_combat_actors import BUILD, declarations, records, read, row
from test_combat_compare import report
from wire_bits import WireError
from wire_fixtures import BitWriter, array, field_row, packed
import combat_compare
import combat_kills as join

GROUP = "/Script/ShooterGame.PlayerMatchStatsComponent"
DECL = {
    2: ("KillData", 1493759848), 3: ("Victim", 3990035472), 4: ("KillingEquippableClass", 2071131011),
    5: ("WeaponTheme", 1839952321), 6: ("AssistingPlayers", 1689463717), 7: ("AssistingPlayers", 1417448159),
    9: ("DamageType", 2992423760), 10: ("DamageTaken", 2001471495), 11: ("DamageRegion", 3229265809),
    12: ("GameTimeElapsed", 3684431363), 13: ("RoundTimestamp", 2328473242),
    14: ("RoundNumber", 843024485), 15: ("bDidKillTriggerFinisher", 2795684046),
}
REGISTRY = {34: ("PlayerMatchStatsComponent", 30), 117: ("Gun_C", 119),
            115: ("TestDamage_C", 121), 119: ("/Game/Test/Gun", None), 121: ("/Game/Test/TestDamage", None)}


def killdata(players=(200, 202), *, name=0, tm=100, shift=0, partial=False, omit_clock=False):
    ids = dict(time_ms=tm, packet_id=16, actor_net_guid=30, object_net_guid=34, channel_index=4, group_path=GROUP)
    out, fields, base = [], [], f"KillData[{name}]."

    def add(h, raw, column=None, value=None, *, path=None):
        data, w = raw if isinstance(raw, tuple) else (raw, 8 * len(raw))
        member = path or base + DECL[h][0]
        out.append(field_row(ids, field_name=member, handle=h, raw_bits=data, bit_count=w,
                             **({column: value} if column else {})))
        if h != 7:
            fields.append((h, w, data))

    if not partial:
        add(3, packed(90), "value_i64", 90)
        add(4, packed(117), "value_i64", 117)
        add(5, BitWriter().write(1, 1).write(0, 32).to_bytes(), "value_str", "")
        if players:
            items = [(i + shift, [(7, 8 * len(packed(who)), packed(who))]) for i, who in enumerate(players)]
            add(6, array(items))
            for i, who in enumerate(players):
                add(7, packed(who), "value_i64", who, path=base + f"AssistingPlayers[{i + shift}].AssistingPlayers")
        add(9, packed(115), "value_i64", 115)
        add(10, struct.pack("<f", 14.), "value_f64", 14.)
        add(11, b"\1", "value_i64", 1)
        add(12, struct.pack("<f", 6.), "value_f64", 6.)
        if not omit_clock:
            add(13, struct.pack("<f", 3.), "value_f64", 3.)
        add(14, struct.pack("<i", 2), "value_i64", 2)
    add(15, (b"\0", 1), "value_bool", False)
    data, w = array([(name, fields)])
    out.append(field_row(ids, field_name="KillData", handle=2, compatible_checksum=DECL[2][1], raw_bits=data, bit_count=w))
    return out


def index(**options):
    src = records() + [row(30, "AggregateKills", 6, 100), row(90, "AggregateDeaths", 3, 100),
                       row(200, "AggregateAssists", 2, 100), row(202, "AggregateAssists", 3, 2100)]
    args = dict(declared=declarations() | {GROUP: DECL}, registry=REGISTRY | {
        32: ("BasicCombatStatsComponent", 30), 92: ("BasicCombatStatsComponent", 90),
        206: ("BasicCombatStatsComponent", 200), 208: ("BasicCombatStatsComponent", 202)})
    return read(src, **(args | options))[0]


def damage(i=60, *, killer=30, credit=30, target=90, tm=100, fatal=True, players=(200, 202), life=1):
    fields = dict(DamageTaken=14., DamageDealt=80., RegionalDamage=1, DamageType=115, EquippableUsed=60,
                  DamagerPlayerState=killer, bDamageKilledTarget=fatal, VictimRespawnNumber=life)
    if credit is not None:
        fields["KillCreditPlayerState"] = credit
    if players:
        fields["AssistsList"] = [dict(AssistType=1 if who == 200 else 14, Assister=who) for who in players]
    return dict(time_ms=tm, first_row_ordinal=i, last_row_ordinal=i + 32, actor_net_guid=80, parameters=fields,
                victim={"player_state_net_guid": target} if target else None)


def create(kills=None):
    idx = index()
    evidence = combat_compare.Reports()
    evidence.add(report(False, source=200, assist=1))
    evidence.add(report(False, source=202, assist=6))
    evidence.add(report(False, source=202, assist=14, time=2100, first=480))
    tracker = join.Links(idx, evidence)
    for n, group in enumerate([killdata()] if kills is None else kills):
        tracker.add(join.decode(list(enumerate(group, 200 + 20 * n)), idx))
    return tracker


class LinkTests(unittest.TestCase):
    def test_ordered_killdata_arrays_and_cross_checks(self):
        result = create().observe(damage())
        self.assertEqual(result["credit_player_state_net_guid"], 30)
        kill, = result["kill_data"]
        self.assertEqual(kill["parent_row_ordinal"], 213)
        self.assertEqual(kill["element_index"], 0)
        self.assertTrue(kill["after_call"])
        self.assertTrue(kill["amount_agrees"])
        self.assertTrue(kill["region_agrees"])
        self.assertTrue(kill["assister_order_agrees"])
        self.assertEqual(kill["assisters"], [200, 202])
        self.assertEqual(result["aggregate_kill_row_ordinals"], [11])
        self.assertEqual(result["aggregate_death_row_ordinals"], [12])
        a, b = result["assists"]
        self.assertEqual(a["aggregate_row_ordinals"], [13])
        self.assertEqual(b["aggregate_row_ordinals"], [])
        self.assertEqual(b["plus_2s_aggregate_row_ordinals"], [14])
        self.assertEqual([a["Assister"], b["Assister"]], [200, 202])
        self.assertTrue(a["report_type_agrees"])
        self.assertFalse(b["report_type_agrees"])
        self.assertEqual(b["reports"][0]["type"], 6)
        self.assertEqual(b["plus_2s_reports"][0]["parent_row_ordinal"], 480)

    def test_order_is_not_set_equality_and_mismatch_does_not_hide_a_kill(self):
        event = damage(i=400)
        event["parameters"].update(DamageTaken=45., RegionalDamage=2)
        result = create([killdata(players=(202, 200))]).observe(event)
        kill, = result["kill_data"]
        for key in ("after_call", "amount_agrees", "region_agrees", "assister_order_agrees"):
            self.assertFalse(kill[key])
        self.assertTrue(kill["assister_members_agree"])
        self.assertEqual(kill["assisters"], [202, 200])

    def test_assister_multiplicity_and_explicit_zero_credit_remain_visible(self):
        event = damage(players=(200, 200, 202))
        result = create([killdata(players=(202, 200, 202))]).observe(event)
        self.assertFalse(result["kill_data"][0]["assister_members_agree"])
        absent = create().observe(damage(credit=None))
        self.assertEqual(absent["credit_player_state_net_guid"], 30)
        self.assertIsNone(absent["credit_matches_damager"])
        zero = create().observe(damage(credit=0))
        self.assertEqual(zero["credit_player_state_net_guid"], 0)
        self.assertFalse(zero["credit_matches_damager"])

    def test_credit_scope_and_duplicate_or_partial_updates(self):
        t = create([killdata(), killdata(name=1), killdata(partial=True), killdata(tm=2100),
                    killdata(omit_clock=True)])
        result = t.observe(damage(killer=200))
        self.assertEqual([d["element_index"] for d in result["kill_data"]], [0, 1])
        self.assertEqual(len(result["plus_2s_kill_data"]), 1)
        for k in ({"credit": 0}, {"credit": 202}, {"target": 200}, {"target": None},
                  {"fatal": False}, {"tm": 101}):
            self.assertFalse(t.observe(damage(**k))["kill_data"])
        self.assertEqual(len(t.observe(damage(credit=None))["kill_data"]), 2)
        other = damage()
        other["parameters"]["DamageType"] += 2
        self.assertFalse(t.observe(other)["kill_data"])

    def test_prior_damage_matches_only_the_same_pawn_and_life(self):
        t = create([])
        for j, who, life in ((30, 200, 1), (31, 200, 2), (32, 200, 1), (33, 30, 1)):
            t.observe(damage(j, killer=who, life=life, tm=j, fatal=False, players=()))
        wrong_body = damage(34, killer=200, tm=34, fatal=False, players=())
        wrong_body["actor_net_guid"] = 82
        t.observe(wrong_body)
        a, b = t.observe(damage())["assists"]
        self.assertEqual(a["prior_damage_row_ordinals"], [30, 32])
        self.assertEqual(a["prior_damage_dealt"], 160.)
        self.assertEqual(a["prior_damage_taken"], 28.)
        self.assertIsNone(b["prior_damage_taken"])
        self.assertFalse(b["prior_damage_row_ordinals"])

    def test_unresolved_roles_and_omitted_lists(self):
        result = create([killdata(players=())]).observe(damage(players=()))
        self.assertIsNone(result["kill_data"][0]["assisters"])
        self.assertTrue(result["kill_data"][0]["assister_order_agrees"])
        self.assertFalse(result["assists"])
        self.assertIsNone(create([]).observe(damage(target=None))["assists"][0]["report_type_agrees"])

    def test_rejected_killdata_cannot_participate(self):
        def decode(src, **opts):
            return join.decode(list(enumerate(src)), index(**opts))
        for reg in ({}, {34: ("PlayerMatchStatsComponent", 90)}, {34: ("Other", 30)}):
            with self.assertRaises(WireError):
                decode(killdata(), registry=reg)
        with self.assertRaises(WireError):
            decode(killdata(), build=BUILD + "new")
        for h in DECL:
            with self.subTest(h=h), self.assertRaises(WireError):
                decode(killdata(), declared={GROUP: {k: v for k, v in DECL.items() if k != h}})
        for src in (killdata(shift=1), killdata()[:-1], killdata()[1:], killdata() + killdata()):
            with self.assertRaises(WireError):
                decode(src)
        for name, value in (("actor_net_guid", 90), ("group_path", "other"), ("channel_index", 5),
                            ("packet_id", 0), ("handle", 0), ("value_bool", False)):
            with self.assertRaises(WireError):
                decode([{**row, name: value} for row in killdata()])
        src = killdata()
        src[4].update(value_i64=202)
        with self.assertRaises(WireError):
            decode(src)
        src = killdata()
        buf = src[-1]["raw_bits"]
        src[-1].update(raw_bits=bytes([3, 0]) + buf[1:], bit_count=src[-1]["bit_count"] + 8)
        with self.assertRaises(WireError):
            decode(src)
