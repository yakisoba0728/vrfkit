"""Clock boundaries, tie groups, interrupted lives and terminal round states."""
from __future__ import annotations

from collections import Counter
from types import SimpleNamespace
import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
from extract_engagements import Match, _clutch, _objective, _openings
from wire_bits import WireError
import tactical_rounds as rounds

RESET = "MulticastResetForRespawn"
RAISE = "MulticastReceivePlayerResurrectEvent"
TEMP = "MulticastReceivePlayerTemporaryDeathEvent_Point"
ITEM = {"round_number": 0, "buy_end_ms": 1000, "post_round_ms": 11000, "winning_team": "Blue"}


def kill(i, time, who, victim, *, enemy=True):
    return {"round_number": 0, "damage_row_ordinal": i, "time_ms": time + 5, "death_ms": time,
            "killer": who, "damager": who, "victim": victim, "killer_character": who * 10, "victim_character": victim * 10,
            "killer_team": "Red" if who < 4 else "Blue", "victim_team": "Red" if victim < 4 else "Blue",
            "enemy_kill": enemy, "live_damage": True, "damage_taken": 20., "enemy_damage": enemy}


def call(kind, state, time=2500, packet=15):
    return {"function": kind, "time_ms": time, "packet_id": packet,
            "first_row_ordinal": 10 * packet, "last_row_ordinal": 10 * packet + 1,
            "target": {"player_state_net_guid": state, "character_net_guid": state * 10}}


def revived(state, time=2500):
    return [call(RESET, state, time), call(RAISE, state, time, packet=16)]


def lineup():
    return [{"player_state_net_guid": i, "team": {"name": "Red" if i < 4 else "Blue"},
             "body": {"character_net_guid": i * 10}} for i in range(1, 7)]


class OpeningTests(unittest.TestCase):
    def test_a_later_round_cannot_open_before_the_previous_live_window_closes(self):
        first = dict(ITEM, reset_ms=0, start_ms=20, plant_ms=None, defuse_ms=None, explode_ms=None)
        second = dict(first, round_number=1, reset_ms=11001, start_ms=12000, buy_end_ms=13000, post_round_ms=15000)
        match = SimpleNamespace(rounds=[first, second], counts=Counter(),
                                starts=[{"round": 0, "time_ms": 20}, {"round": 1, "time_ms": 12000}])
        Match._check_events(match, [])
        for reset in (0, 10500, 11000):
            second["reset_ms"] = reset
            with self.subTest(reset=reset), self.assertRaisesRegex(WireError, "round_phase_order"):
                Match._check_events(match, [])

    def test_both_clocks_and_explicit_end_are_required(self):
        self.assertEqual([rounds.live(ITEM, t) for t in (999, 1000, 11000, 11001)], [False, True, True, False])
        for key in ("post_round_ms", "buy_end_ms"):
            self.assertFalse(rounds.live(dict(ITEM, **{key: None}), 2000))

    def test_multiple_enemy_hits_share_first_contact_but_unique_event_can_open(self):
        a, b = kill(9, 2000, 4, 1), kill(5, 2001, 1, 4)
        b["time_ms"] = a["time_ms"]
        counts = Counter()
        result = _openings(ITEM, [b, a], [b, a], counts, False)
        self.assertEqual(result["first_enemy_damage_rows"], [5, 9])
        self.assertEqual(result["opening_enemy_kill_rows"], [9])
        self.assertEqual((result["opening_killer"], result["opening_team_won"]), (4, True))
        self.assertEqual((counts["tied_first_contacts"], counts["opening_team_wins"]), (1, 1))

    def test_first_pair_identity_uses_credit_and_two_independent_clocks(self):
        first = kill(3, 2000, 4, 1)
        for killer, victim, pair, damager in ((4, 1, True, True), (1, 4, True, False), (5, 1, False, None)):
            end = kill(4, 2400, killer, victim)
            counts = Counter()
            result = _openings(ITEM, [first, end], [end], counts, False)
            self.assertEqual((result["first_contact_ms"], result["opening_death_ms"]), (2005, 2400))
            self.assertEqual((result["first_contact_damager"], result["first_contact_victim"]), (4, 1))
            self.assertIs(result["first_contact_pair_opened"], pair)
            self.assertIs(result["first_contact_damager_opened"], damager)
            self.assertEqual((counts["comparable_openings"], counts["first_pair_openings"],
                              counts["first_damager_openings"]), (1, int(pair), int(damager is True)))

    def test_opening_reply_is_bound_to_the_death_row_even_in_a_chain(self):
        hits = [kill(1, 2000, 1, 4), kill(2, 2500, 5, 1), kill(3, 3100, 2, 5)]
        trades = rounds.trades(hits, [], Counter())
        counts = Counter()
        result = _openings(ITEM, hits, hits, counts, False, trades[::-1])
        self.assertEqual((result["opening_trade_player"], result["opening_trade_delay_ms"]), (5, 500))
        self.assertEqual(counts["opening_trades"], 1)
        hits[1]["death_ms"] = 2000
        result = _openings(ITEM, hits, hits, counts, False, trades)
        for key in ("opening_death_ms", "first_contact_pair_opened", "first_contact_damager_opened",
                    "opening_trade_player", "opening_trade_delay_ms"):
            self.assertIsNone(result[key], key)
        self.assertEqual(counts["opening_trades"], 1)

    def test_same_event_time_does_not_acquire_an_order_from_field_rows(self):
        hits = [kill(3, 2000, 1, 4), kill(4, 2000, 5, 2)]
        result = _openings(ITEM, hits, hits, Counter(), False)
        self.assertEqual(result["opening_enemy_kill_rows"], [3, 4])
        self.assertIsNone(result["opening_killer"])
        self.assertIsNone(result["opening_team_won"])

    def test_unlinked_or_unresolved_earlier_hit_cannot_award_opening_credit(self):
        for unknown in (True, False):
            a = kill(1, 1900, 1, 4, enemy=None if unknown else False)
            b = kill(2, 2000, 4, 1)
            result = _openings(ITEM, [a, b], [a, b], Counter(), not unknown)
            self.assertIsNone(result["opening_team"])

    def test_earlier_unknown_team_preserves_candidates_but_cannot_award_first_contact(self):
        unknown = kill(1, 1900, 1, 4, enemy=None)
        known = kill(2, 2000, 4, 1)
        counts = Counter()
        result = _openings(ITEM, [unknown, known], [], counts, False)
        self.assertEqual(result["first_enemy_damage_rows"], [2])
        self.assertIsNone(result["first_contact_damager"])
        self.assertEqual((counts["first_contacts"], counts["unresolved_first_contacts"]), (0, 1))
        unknown["time_ms"] = 2006
        result = _openings(ITEM, [unknown, dict(known, damager=4)], [], Counter(), False)
        self.assertEqual(result["first_contact_damager"], 4)

    def test_defender_win_alone_cannot_establish_a_defuse(self):
        counts = Counter()
        item = dict(plant_ms=2000, defuse_ms=None, winning_role="defender")
        self.assertEqual(_objective(item, counts), "defender_win")
        self.assertEqual(_objective(dict(item, defuse_ms=2001), counts), "defender_defuse")
        self.assertEqual(_objective(dict(item, defuse_ms=2000), counts), "defender_win")
        self.assertIsNone(_objective(dict(item, winning_role=None), counts))
        self.assertIsNone(_objective(dict(item, plant_ms=None), counts))
        self.assertEqual((counts["observed_retakes"], counts["plants_without_known_winner"]), (1, 1))

    def test_clutch_choice_can_precede_writes_on_another_channel_in_its_tick(self):
        choice = dict(first_row_ordinal=50, value=14, time_ms=4000)
        flag = dict(time_ms=4000, packet_id=8, actor_net_guid=14, value=True, first_row_ordinal=52)
        player = dict(flag, value=30, first_row_ordinal=53)

        def get(players, flags=(flag,)):
            return _clutch({"ClutchPlayer": players, "bShouldDisplayCeremony": flags}, choice)

        self.assertEqual(get([player])["player_state_net_guid"], 30)
        self.assertIsNone(get([player], [dict(flag, value=False)]))
        self.assertIsNone(get([player, player]))
        for bad in ({"value": 0}, {"packet_id": 9}, {"actor_net_guid": 12}, {"time_ms": 3999}):
            self.assertIsNone(get([dict(player, **bad)]))


class TradeTests(unittest.TestCase):
    def test_only_a_positive_delay_through_five_seconds_is_eligible(self):
        for delta in (0, 1, 4999, 5000, 5001):
            counts = Counter()
            trades = rounds.trades([kill(9, 2000 + delta, 5, 1), kill(3, 2000, 1, 4)], [], counts)
            with self.subTest(delta=delta):
                self.assertEqual(len(trades), int(1 <= delta <= 5000))
                if trades:
                    self.assertEqual(trades[0], {"round_number": 0, "delay_ms": delta,
                                                 "first_damage_row_ordinal": 3, "reply_damage_row_ordinal": 9,
                                                 "lost_player": 4, "traded_player": 1, "reply_player": 5})

    def test_multiple_previous_victims_credit_only_the_latest_and_a_tie_credits_none(self):
        first, second, reply = kill(3, 2000, 1, 4), kill(5, 2400, 1, 5), kill(9, 3000, 6, 1)
        trade, = rounds.trades([first, second, reply], [], Counter())
        self.assertEqual(trade["lost_player"], 5)
        counts = Counter()
        self.assertEqual(rounds.trades([first, dict(second, death_ms=2000), reply], [], counts), [])
        self.assertEqual(counts["ambiguous_replies"], 1)

    def test_no_reply_after_death_reset_resurrection_temporary_loss_or_changed_body(self):
        first, end = kill(3, 2000, 1, 4), kill(9, 4000, 5, 1)
        for state in (1, 4, 5):
            for kind in (RESET, RAISE, TEMP):
                for time in (2000, 2500, 4000):
                    with self.subTest(state=state, kind=kind, time=time):
                        counts = Counter()
                        self.assertEqual(rounds.trades([first, end], [call(kind, state, time)], counts), [])
                        self.assertEqual(counts["reply_life_break"], 1)
        self.assertEqual(rounds.trades([first, dict(end, victim_character=20)], [], Counter()), [])
        self.assertEqual(rounds.trades([first, kill(4, 2500, 1, 1, enemy=False), end], [], Counter()), [])

    def test_a_sender_who_dies_on_the_same_tick_leaves_no_pending_trade(self):
        same = [kill(3, 2000, 1, 4), kill(4, 2000, 5, 1)]
        for batch in (same, same[::-1]):
            counts = Counter()
            self.assertEqual(rounds.trades([*batch, kill(7, 2400, 6, 1)], [], counts), [])
            self.assertEqual(counts["same_tick_replies"], 1)

    def test_newer_unknown_team_cannot_be_ignored_to_credit_an_older_enemy_death(self):
        first, reply = kill(3, 2000, 1, 4), kill(9, 3500, 6, 1)
        for time in (2000, 2500):
            counts = Counter()
            other = dict(kill(5, time, 1, 5, enemy=None), victim_team=None)
            with self.subTest(time=time):
                self.assertEqual(rounds.trades([first, other, reply], [], counts), [])
                self.assertEqual(counts["reply_unknown_team" if time > 2000 else "ambiguous_replies"], 1)
        known = kill(5, 2500, 1, 2, enemy=False)
        trade, = rounds.trades([first, known, reply], [], Counter())
        self.assertEqual(trade["lost_player"], 4)

    def test_return_kill_requires_a_different_teammate_and_two_enemy_credits(self):
        a, b = kill(1, 2000, 1, 4), kill(2, 3000, 5, 1)
        for edit in ({"killer": 4}, {"killer_team": "Red"}, {"victim_team": "Blue"}, {"enemy_kill": False}):
            with self.subTest(edit=edit):
                self.assertEqual(rounds.trades([a, dict(b, **edit)], [], Counter()), [])
        self.assertFalse(rounds.trades([dict(a, enemy_kill=None), b], [], Counter()))

    def test_a_return_kill_can_be_traded_by_another_player_on_the_first_team(self):
        hits = [kill(2, 2000, 1, 4), kill(6, 2500, 5, 1), kill(8, 3000, 2, 5)]
        trades = rounds.trades(hits, [], Counter())
        self.assertEqual([(e["lost_player"], e["reply_player"]) for e in trades], [(4, 5), (1, 2)])


def last_players(item, players, kills, life):
    data = rounds.pressure(dict(item, plant_ms=None), players, kills, life, None, Counter())
    return data["last_player_windows"], data["last_player_gap"]


class PressureTests(unittest.TestCase):
    def test_plant_lineup_applies_ordered_revivals_and_preserves_empty_sides(self):
        deaths = [kill(1, 1500, 4, 1), kill(2, 1700, 5, 2), kill(3, 2000, 5, 3)]
        item = dict(ITEM, attacker_team="Red", plant_ms=2300)
        counts = Counter()

        def at(plant):
            return rounds.pressure(dict(item, plant_ms=plant), lineup(), deaths, revived(1), None, counts)
        data = at(2001)
        self.assertEqual((data["attackers_at_plant"], data["defenders_at_plant"], data["plant_lineup_gap"]),
                         ([], [4, 5, 6], None))
        self.assertEqual(at(2501)["attackers_at_plant"], [1])
        self.assertEqual(at(1999)["attackers_at_plant"], [3])
        self.assertEqual(counts["known_plant_lineups"], 3)
        for time in (2000, 2500):
            result = at(time)
            self.assertEqual(result["plant_lineup_gap"], "simultaneous_life")
            self.assertIsNone(result["attackers_at_plant"])
        self.assertEqual(at(999)["plant_lineup_gap"], "outside_live")
        self.assertIsNone(at(None)["plant_lineup_gap"])
        self.assertEqual(counts["unknown_plant_lineups"], 3)

    def test_plant_lineup_requires_consistent_evidence_for_both_roles_and_lives(self):
        item = dict(ITEM, attacker_team="Blue", plant_ms=2800)
        players = lineup()
        counts = Counter()

        def at(team, gap=None):
            return rounds.pressure(dict(item, attacker_team=team), players, [], [], gap, counts)
        self.assertEqual(at("Blue")["attackers_at_plant"], [4, 5, 6])
        self.assertEqual(at(None)["plant_lineup_gap"], "unknown_role")
        self.assertEqual(at("Blue", "temporary_death")["plant_lineup_gap"], "temporary_death")
        players[1]["team"]["role"] = "attacker"
        self.assertEqual(at("Blue")["plant_lineup_gap"], "role_conflict")
        self.assertEqual(at("Red")["defenders_at_plant"], [4, 5, 6])
        self.assertEqual((counts["known_plant_lineups"], counts["unknown_plant_lineups"]), (2, 3))

    def test_a_last_player_on_the_terminal_tick_has_no_interval(self):
        deaths = [kill(1, 2000, 4, 1), kill(2, 11000, 4, 2)]
        self.assertEqual(last_players(ITEM, lineup(), deaths, []), ([], None))

    def test_tied_loss_and_revival_do_not_create_an_instantaneous_second_life(self):
        deaths = [kill(1, 2000, 4, 1), kill(2, 2500, 4, 1)]
        self.assertEqual(last_players(ITEM, lineup(), deaths, revived(1)), (None, "simultaneous_life"))

    def test_simultaneous_deaths_open_a_single_window_per_team(self):
        deaths = [kill(1, 2000, 4, 1), kill(2, 2000, 4, 2),
                  kill(3, 2000, 3, 4), kill(4, 2000, 3, 5), kill(5, 2500, 6, 3)]
        result, gap = last_players(ITEM, lineup(), deaths, [])
        self.assertIsNone(gap)
        self.assertEqual([(r["player_state_net_guid"], r["opponents_at_start"], r["end_ms"], r["team_won"])
                          for r in result], [(3, [6], 2500, False), (6, [3], 2500, True)])

    def test_reset_and_resurrect_pair_can_end_a_window_and_a_later_death_reopen_it(self):
        deaths = [kill(1, 2000, 4, 1), kill(2, 2200, 4, 2), kill(3, 3000, 5, 2)]
        result, gap = last_players(ITEM, lineup(), deaths, revived(2))
        self.assertIsNone(gap)
        self.assertEqual([(e["start_ms"], e["end_ms"]) for e in result], [(2200, 2500), (3000, 11000)])

    def test_unpaired_or_out_of_order_reset_and_raise_cannot_reopen_a_life(self):
        reset, raised = revived(2)
        for calls in ([reset], [raised], [raised, reset], [reset, dict(raised, packet_id=15)],
                      [reset, dict(raised, time_ms=2501)],
                      [reset, dict(raised, target=dict(raised["target"], character_net_guid=99))]):
            with self.subTest(calls=calls):
                windows, gap = last_players(ITEM, lineup(), [kill(1, 2000, 4, 2)], calls)
                self.assertIsNone(windows)
                self.assertTrue(gap)

    def test_an_unknown_loss_invalidates_the_entire_round(self):
        deaths = [kill(1, 2000, 4, 1), kill(2, 2200, 4, 2)]
        for more, calls in (([kill(3, 3000, 4, 2)], []), ([kill(3, 3000, 4, 9)], []),
                            ([], [call(TEMP, 3)]), ([], revived(3))):
            with self.subTest(more=more, calls=calls):
                windows, gap = last_players(ITEM, lineup(), deaths + more, calls)
                self.assertIsNone(windows)
                self.assertTrue(gap)

    def test_a_different_body_or_team_cannot_be_removed_from_a_buy_end_lineup(self):
        hit = kill(1, 2000, 4, 1)
        for change, gap in (({"victim_character": 50}, "body_change"), ({"victim_team": "Blue"}, "team_change"),
                            ({"killer_team": "Red"}, "team_change")):
            with self.subTest(change=change):
                self.assertEqual(last_players(ITEM, lineup(), [dict(hit, **change)], []), (None, gap))
        calls = revived(1)
        for entry in calls:
            entry["target"]["character_net_guid"] = 50
        self.assertEqual(last_players(ITEM, lineup(), [hit], calls), (None, "body_change"))

    def test_a_mid_round_change_of_team_code_invalidates_the_lineup(self):
        roster = SimpleNamespace(history={}, actors=SimpleNamespace(closes={}))
        change = {"time_ms": 11000, "value": 1}
        match = SimpleNamespace(roster=roster, teams=SimpleNamespace(fields={(1, "241"): [change]}))
        self.assertEqual(rounds.life_gaps(match, ITEM, lineup()), "team_change")
        change["time_ms"] += 1
        self.assertIsNone(rounds.life_gaps(match, ITEM, lineup()))

    def test_a_roster_or_assignment_change_cannot_hide_behind_an_unchanged_team_byte(self):
        players = lineup()
        for row in players:
            row["team"]["team_state_net_guid"] = 120 if row["team"]["name"] == "Red" else 124
        roster = SimpleNamespace(history={}, actors=SimpleNamespace(closes={}))
        changes = []
        assignments = []
        teams = SimpleNamespace(fields={(1, "AssignedTeamState"): assignments}, members={120: changes})
        match = SimpleNamespace(roster=roster, teams=teams)
        assignments.append({"time_ms": 2100, "value": 120})
        members = {0: (3, 1), 1: (2, 2), 2: (1, 3), 3: (0, 4)}
        changes.append({"time_ms": 2400, "length": 4, "value": members})
        self.assertIsNone(rounds.life_gaps(match, ITEM, players))
        for new_team in (0, 124):
            assignments[0]["value"] = new_team
            with self.subTest(assignment=new_team):
                self.assertEqual(rounds.life_gaps(match, ITEM, players), "team_change")
        assignments.clear()
        for replacement in (0, 2, 4, 8):
            members[2] = (replacement, 5)
            with self.subTest(member=replacement):
                self.assertEqual(rounds.life_gaps(match, ITEM, players), "team_change")
        del members[2]
        self.assertEqual(rounds.life_gaps(match, ITEM, players), "team_change")
        changes[0]["time_ms"] = 11001
        self.assertIsNone(rounds.life_gaps(match, ITEM, players))

    def test_lineup_with_an_unknown_team_label_cannot_establish_a_side(self):
        players = lineup()
        players[0]["team"]["name"] = "Unknown"
        match = SimpleNamespace(roster=SimpleNamespace(), teams=SimpleNamespace(fields={}))
        self.assertEqual(rounds.life_gaps(match, ITEM, players), "lineup")

    def test_lineup_requires_two_teams_and_stable_reciprocal_bodies(self):
        roster = SimpleNamespace(history={}, actors=SimpleNamespace(closes={}))
        match = SimpleNamespace(roster=roster, teams=SimpleNamespace(fields={}))
        players = lineup()
        self.assertIsNone(rounds.life_gaps(match, ITEM, players))
        self.assertEqual(rounds.life_gaps(match, ITEM, players[:3]), "lineup")
        self.assertEqual(rounds.life_gaps(match, dict(ITEM, post_round_ms=None), players), "unbounded")
        roster.history[1, "SpawnedCharacter"] = [(42, 1500, 8, 0)]
        self.assertEqual(rounds.life_gaps(match, ITEM, players), "body_change")
        roster.history.clear()
        roster.actors.closes[10] = {"time_ms": 1800}
        self.assertEqual(rounds.life_gaps(match, ITEM, players), "body_change")


if __name__ == "__main__":
    unittest.main()
