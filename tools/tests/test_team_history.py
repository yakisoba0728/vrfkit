"""A player's team is distinct from its role and the result's TeamNumber."""
from __future__ import annotations

import unittest

import test_team_state as f
from team_history import History


def put(ledger, i, group, h, actor, value, **changes):
    build = ledger.decoder.build
    return ledger.observe(i, f.cell(group, h, actor, value, build=build, time=i) | changes)


def clock(i):
    return {"time_ms": i, "packet_id": i}


def change(h, values):
    # A sparse write to the first of two entries still declares both.
    row = f.blob(h, [(0, values)])
    return row | {"raw_bits": f.packed(2) + row["raw_bits"][1:]}


def modern(roster=None):
    ledger = History(f.reader(roster=roster))
    ledger.observe(12, f.code(0) | clock(12))
    ledger.observe(13, f.code(1, actor=24) | clock(13))
    put(ledger, 14, f.STATE, 26, 20, f.guid(120))
    put(ledger, 15, f.STATE, 26, 24, f.guid(124))
    for start, actor, who, component, role in ((16, 120, 20, 300, 1), (20, 124, 24, 302, 2)):
        put(ledger, start, f.BASE, 14, actor, f.refs(15, [who, 0]))
        put(ledger, start + 1, f.BASE, 17, actor, f.guid(component))
        put(ledger, start + 2, f.BASE, 18, actor, f.role(role))
        put(ledger, start + 3, f.BASE, 19, actor, f.role(role))
    put(ledger, 24, f.BOMB, 53, 100, f.refs(54, [120, 124]))
    return ledger


def earlier():
    ledger = History(f.reader(f.OLD))
    ledger.observe(12, f.code(0, build=f.OLD) | clock(12))
    base = [(i, [(1, f.guid(300 + i * 2)), (2, f.role(1 + i)), (3, f.role(1 + i)),
                 (4, f.number(0)), (5, f.number(0))]) for i in range(2)]
    ledger.observe(20, f.blob(60, base) | clock(20))
    ledger.observe(21, f.blob(55, [(i, [(1, f.guid(300 + i * 2)), (2, f.number(0)),
                                        (3, f.number(0))]) for i in range(2)]) | clock(21))
    return ledger


class HistoryTests(unittest.TestCase):
    def test_score_code_needs_an_earlier_consistent_team_on_both_clocks(self):
        history = modern()
        hit = {**clock(13), "first_row_ordinal": 13}
        self.assertEqual(history.player_code(20, hit), {"code": 0, "row_ordinal": 12})
        self.assertIsNone(history.player_code(24, hit))
        for key, value in (("first_row_ordinal", 12), ("time_ms", 11), ("packet_id", 11)):
            self.assertIsNone(history.player_code(20, hit | {key: value}))
        history.observe(30, f.code(0) | clock(30) | {"object_net_guid": 38})
        later = {**clock(32), "first_row_ordinal": 32}
        self.assertIsNone(history.player_code(20, later))
        history.observe(31, f.code(1) | clock(31))
        self.assertIsNone(history.player_code(20, later))
        self.assertIsNone(history.player_code(20, hit))

    def test_null_growth_preserves_prior_membership_but_cannot_fill_a_hole(self):
        ledger = History(f.reader(f.TRANSITION))
        ledger.observe(12, f.code(0, build=f.TRANSITION) | clock(12))
        put(ledger, 13, f.STATE, 26, 20, f.guid(120))
        put(ledger, 14, f.BASE, 14, 120, f.refs(15, [20] + [0] * 9))
        put(ledger, 15, f.BASE, 14, 124, f.refs(15, [24] + [0] * 9))
        put(ledger, 16, f.BASE, 17, 120, f.guid(300))
        put(ledger, 17, f.BOMB, 52, 100, f.refs(53, [120, 124]))
        for i in (18, 19):
            row = put(ledger, i, f.BASE, 14, 120, f.refs(15, [0], start=10))
            self.assertEqual(row["status"], "decoded")
            player = ledger.player(20, clock(20), 20)
            self.assertEqual(player["basis"], "roster")
            self.assertEqual(player["membership_row_ordinal"], 14)
        put(ledger, 21, f.BASE, 14, 120, f.refs(15, [0], start=12))
        self.assertEqual(ledger.player(20, clock(22), 22)["basis"], "unresolved")

    def test_reciprocal_evidence_and_roles_across_a_switch(self):
        h = modern()
        put(h, 30, f.BASE, 20, 120, f.number(1))
        put(h, 31, f.BASE, 21, 120, f.number(1))
        put(h, 32, f.BASE, 19, 120, f.role(2))
        put(h, 33, f.BASE, 19, 124, f.role(1))
        red = h.player(20, clock(31), 31)
        self.assertEqual(red["basis"], "roster")
        self.assertEqual(red["code"], 0)
        self.assertEqual(red["code_row_ordinal"], 12)
        self.assertEqual(red["assignment_row_ordinal"], 14)
        self.assertEqual(red["membership_row_ordinal"], 16)
        self.assertEqual(red["team"]["name"], "Red")
        self.assertEqual(red["team"]["team_component_net_guid"], 300)
        self.assertEqual(red["team"]["team_state_net_guid"], 120)
        self.assertEqual(red["team"]["role"], "attacker")
        self.assertEqual(red["team"]["Wins"], 1)
        self.assertIsNone(red["team"]["Points"])
        self.assertEqual(red["team"]["rows"]["Wins"], 30)
        self.assertEqual(red["team"]["rows"]["TeamComponent"], 17)
        self.assertEqual(red["team"]["rows"]["TeamStates"], 24)
        after = h.player(20, clock(34), 34)
        self.assertEqual((after["team"]["name"], after["team"]["role"]), ("Red", "defender"))
        self.assertEqual(after["team"]["InitialRole"], 1)
        self.assertEqual(after["team"]["Points"], 1)
        self.assertEqual(h.player(24, clock(34), 34)["team"]["role"], "attacker")

    def test_conflicting_and_incomplete_rosters_do_not_supply_a_team(self):
        h = modern()
        self.assertIsNone(h.player(40, clock(55), 55))
        self.assertIsNone(h.player(20, clock(12), 12))
        self.assertIsNone(h.player(20, clock(13) | {"packet_id": 10}, 35))
        self.assertIsNone(h.player(20, clock(11), 35))
        self.assertIsNone(h.player(20, clock(23), 23)["team"])
        put(h, 35, f.BASE, 14, 120, f.refs(15, [0], start=1))
        self.assertEqual(h.player(20, clock(36), 36)["membership_row_ordinal"], 16)
        put(h, 37, f.BASE, 14, 124, f.refs(15, [20], start=1))
        self.assertIsNone(h.player(20, clock(38), 38)["team"])
        put(h, 39, f.BASE, 14, 124, f.refs(15, [24]))
        self.assertEqual(h.player(20, clock(40), 40)["basis"], "roster")
        put(h, 41, f.BASE, 14, 120, f.refs(15, [20], start=1))
        self.assertIsNone(h.player(20, clock(42), 42)["team"])
        put(h, 43, f.BASE, 14, 120, f.refs(15, [20]))
        put(h, 44, f.STATE, 26, 20, f.guid(124))
        self.assertIsNone(h.player(20, clock(45), 45)["team"])

    def test_rejected_writes_break_previous_links(self):
        for group, slot, actor, value in ((f.STATE, 26, 20, f.guid(120)), (f.BASE, 17, 120, f.guid(300)),
                                           (f.BASE, 14, 120, f.refs(15, [20])),
                                           (f.BOMB, 53, 100, f.refs(54, [120, 124]))):
            h = modern()
            rejected = put(h, 50, group, slot, actor, value, compatible_checksum=42)
            self.assertIsNone(rejected["value"])
            self.assertNotEqual(rejected["status"], "decoded")
            self.assertTrue(rejected["raw_bits_hex"])
            self.assertIsNone(h.player(20, clock(55), 55)["team"])
        h = modern()
        h.observe(45, f.code(0) | {"compatible_checksum": 0})
        self.assertIsNone(h.player(20, clock(55), 55))

    def test_legacy_score_update_preserves_points_and_changing_loadout(self):
        h = earlier()
        h.observe(30, f.blob(60, [(0, [(4, f.number(1)), (5, f.number(1))]),
                                  (1, [(3, f.role(1))])]) | clock(30))
        h.observe(32, change(55, [(2, f.number(90)), (3, f.number(18))]) | clock(32))
        h.observe(34, change(60, [(4, f.number(5))]) | clock(34))
        player = h.player(20, clock(40), 40)
        self.assertEqual(player["basis"], "component")
        self.assertEqual(player["team"]["Wins"], 5)
        self.assertEqual(player["team"]["Points"], 1)
        self.assertEqual(player["team"]["rows"]["Wins"], 34)
        self.assertEqual(player["team"]["rows"]["Points"], 30)
        self.assertEqual(player["team"]["LoadoutValue"], 90)
        self.assertEqual(player["team"]["AverageLoadoutValue"], 18)
        self.assertEqual(player["team"]["TeamRole"], 1)
        self.assertIsNone(player["team"]["team_state_net_guid"])
        self.assertIsNone(player["membership_row_ordinal"])
        self.assertIsNone(h.player(20, clock(20), 20)["team"])
        self.assertIsNone(h.player(24, clock(40), 40))
        self.assertEqual(h.team(1, clock(40), 40)["Wins"], 0)
        self.assertEqual(h.team(1, clock(40), 40)["role"], "attacker")
        h.observe(42, f.blob(60, [(1, [(4, f.number(6))])]) | clock(42) | {"bit_count": 1})
        self.assertIsNone(h.player(20, clock(45), 45)["team"])

    def test_partial_recovery_needs_new_evidence_at_each_position(self):
        h = modern()
        put(h, 30, f.BASE, 14, 120, f.refs(15, [20]), compatible_checksum=0)
        n, raw = f.refs(15, [20])
        put(h, 31, f.BASE, 14, 120, (n, f.packed(2) + raw[1:]))
        self.assertIsNone(h.player(20, clock(32), 32)["team"])
        put(h, 33, f.BASE, 14, 120, f.refs(15, [20, 0]))
        self.assertEqual(h.player(20, clock(34), 34)["membership_row_ordinal"], 33)
        put(h, 35, f.BASE, 19, 120, f.role(2), compatible_checksum=1)
        self.assertIsNone(h.player(20, clock(36), 36)["team"]["role"])

    def test_game_and_roster_ambiguities(self):
        two = f.actors() + [f.actors()[2] | {"actor_net_guid": 104}]
        self.assertIsNone(modern(two).team(0, clock(44), 44))
        h = modern()
        put(h, 41, f.BASE, 17, 120, f.guid(302))
        self.assertIsNone(h.team(0, clock(44), 44))
        h = modern()
        put(h, 41, f.BASE, 14, 120, f.refs(15, [24]))
        put(h, 42, f.BASE, 14, 124, f.refs(15, [20]))
        self.assertIsNone(h.player(20, clock(44), 44)["team"])

    def test_a_closed_player_or_team_state_cannot_supply_an_earlier_write(self):
        def close(actor):
            return dict(actor_net_guid=actor, event="close", class_path=None, channel_index=actor // 2, **clock(40))

        self.assertIsNone(modern(f.actors() + [close(120)]).team(0, clock(44), 44))
        self.assertIsNone(modern(f.actors() + [close(20)]).player(20, clock(44), 44))
