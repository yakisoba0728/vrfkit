"""Exercise contested life and timing boundaries without inferring a winner."""
from collections import Counter
from types import SimpleNamespace
import unittest

from tests.support.evidence import actor, field
from vrfkit_tools.parquet import tactical_signals as signals
from vrfkit_tools.parquet.hold_interactions import ACTIVE
from vrfkit_tools.parquet.movement_evidence import Actors
from vrfkit_tools.parquet.tactical_rounds import pressure, trades
from vrfkit_tools.parquet.tactical_ultimates import Ultimates
from vrfkit_tools.wire import WireError


def hit(killer, victim, time):
    def side(player):
        return "Red" if player % 2 else "Blue"

    return dict(death_ms=time, round_number=0, killer=killer, victim=victim, enemy_kill=side(killer) != side(victim),
                victim_character=victim * 2, killer_character=killer * 2, killer_team=side(killer),
                victim_team=side(victim), damage_row_ordinal=time * 2)


class TacticalTests(unittest.TestCase):
    def test_end_round_banner_accepts_matching_or_absent_projection(self):
        game = signals.GAME[0]
        group = game + "_ClassNetCache"
        params, slots = signals.PARAMETERS[signals.END]
        roster = SimpleNamespace(build="++Ares-Core+release-13.11", actors=Actors([actor(2, game)]),
                                 declared={group: {14: (signals.END, 838897005)}, params: slots})
        common = dict(group=group, handle=14, object_net_guid=None)
        number = field("MulticastEndRound.NewRoundNumber", value=11, bits=((11).to_bytes(4, "little"), 32),
                       checksum=4009389030, **common)
        banner = field("MulticastEndRound.Type", bits=(b"\x00", 3), checksum=3239582843, **common)
        self.assertIsNone(signals.decode(roster, [(0, number)])["type_code"])

        def read(**values):
            return signals.decode(roster, [(0, number), (1, dict(banner, **values))])["type_code"]

        self.assertEqual(read(), 0)
        self.assertEqual(read(value_i64=0), 0)
        self.assertEqual(read(raw_bits=b"\x02", value_i64=2), 2)
        for invalid in [dict(value_i64=1), dict(value_bool=False), dict(raw_bits=b"\x08"), dict(bit_count=4)]:
            with self.assertRaises(WireError):
                read(**invalid)

    def test_trade_breaks_at_a_life_boundary_or_ambiguous_latest_point(self):
        first, second = hit(1, 2, 300), hit(4, 1, 5300)
        self.assertEqual(trades([first, second], [], Counter())[0]["delay_ms"], 5000)
        for rows, life, reason in [
            ([first, hit(1, 6, 300), second], [], "ambiguous_replies"),
            ([first, second], [dict(target={"player_state_net_guid": 2}, time_ms=5300)], "reply_life_break"),
            ([first, dict(second, victim_character=88)], [], "reply_life_break"),
            ([dict(first, enemy_kill=None), second], [], "reply_unknown_team"),
        ]:
            counts = Counter()
            self.assertFalse(trades(rows, life, counts))
            self.assertEqual(counts[reason], 1)

    def test_last_player_window_and_plant_on_death_clock(self):
        players = [dict(player_state_net_guid=actor, body=dict(character_net_guid=actor * 2),
                        team=dict(name="Red" if actor % 2 else "Blue")) for actor in (1, 2, 4)]
        game = dict(plant_ms=500, attacker_team="Red", buy_end_ms=100, post_round_ms=900, winning_team="Blue")
        item = pressure(game, players, [hit(1, 2, 500), hit(4, 1, 800)], [], None, Counter())
        self.assertEqual(item["plant_lineup_gap"], "simultaneous_life")
        self.assertEqual(item["last_player_windows"][0]["end_ms"], 800)
        game["plant_ms"] += 1
        item = pressure(game, players, [hit(1, 2, 500)], [], None, Counter())
        self.assertEqual(item["defenders_at_plant"], [4])
        self.assertEqual(item["attackers_at_plant"], [1])

    def test_flag_match_requires_bidirectional_uniqueness(self):
        state = dict(actor_net_guid=6, first_row_ordinal=1, packet_id=30, value=True, time_ms=400)
        use = dict(payload_index=0, event_row_ordinal=5, word0=200, time_ms=300)
        match = SimpleNamespace(rounds=[dict(buy_end_ms=200, post_round_ms=800, round_number=0)],
                                signals={ACTIVE: [state]}, ultimates=[use],
                                roster=SimpleNamespace(current_body=lambda *_: {"character_net_guid": 200}))

        def check():
            return Ultimates(match, lambda _: 0, Counter())

        self.assertEqual(check().events[0]["event_minus_write_ms"], -100)
        match.ultimates.append(dict(use, payload_index=1, event_row_ordinal=6))
        self.assertIsNone(check().events[0]["start_row_ordinal"])
        match.signals[ACTIVE].append(state)
        with self.assertRaisesRegex(WireError, "ultimate_order"):
            check()
