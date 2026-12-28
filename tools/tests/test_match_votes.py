"""Vote actors, option ownership and match timers on independent clocks."""
import struct
import unittest

import support  # noqa: F401
import match_votes as votes
import test_team_state as team
from movement_evidence import Actors
from wire_bits import WireError
from wire_fixtures import array, field_row

SURRENDER = "/Game/Voting/Surrender/SurrenderVote.SurrenderVote_C"
DRAW = "/Game/Voting/DrawVote/Vote_Draw_Round2.Vote_Draw_Round2_C"
TIMEOUT = "/Game/Voting/TimeoutVote.TimeoutVote_C"
YES = {SURRENDER: "/Game/Voting/Surrender/SurrenderYesOption.SurrenderYesOption_C",
       DRAW: "/Game/Voting/DrawVote/VoteOption_Draw_DrawMatch.VoteOption_Draw_DrawMatch_C",
       TIMEOUT: "/Game/Voting/TimeoutYesOption.TimeoutYesOption_C"}
CODES = {15: ("CurrentState", 299573704), 16: ("Participants", 274764589),
         17: ("Participants", 498731255), 23: ("Requester", 1282042504), 14: ("VotePeriodSeconds", 2354727697)}
COUNTS = {2: ("Votes", 3299783730), 3: ("VotesNeeded", 636732861)}
CLOCKS = {57: ("MatchTimeoutCallingPlayer", 333159265), 63: ("MatchTimeoutExpireTimeStamp", 4071635693),
          74: ("MatchTimeoutState", 1899373293), 70: ("bIsMatchTimerPaused", 3295680208)}
CACHE = team.BOMB + "_ClassNetCache"
ENDING = {8: ("MulticastTimeoutEnding", 943640310)}
NO = "/Game/Voting/Surrender/SurrenderNoOption.SurrenderNoOption_C"


def decoder(group, *, outer=60, build=team.NEW, second_vote=False):
    schema = {group: CODES, YES[group]: COUNTS, NO: COUNTS, team.BOMB: CLOCKS, CACHE: ENDING,
              team.TEAM: {2: ("241", 965928656)}}
    registry = {**team.REG, 62: (YES[group].split(".")[-1][:-2], outer), 64: ("SurrenderNoOption", outer)}
    actor = dict(event="open", class_path=group, actor_net_guid=60, channel_index=30, time_ms=20, packet_id=2)
    actors = [*team.actors(), actor]
    if second_vote:
        actors.append(dict(actor, actor_net_guid=70, channel_index=35))
        registry[72] = (YES[group].split(".")[-1][:-2], 70)
    return team.Decoder(build, schema, registry, Actors(actors))


def row(group, handle, cell, time_ms, *, packet=None):
    option = group == NO or group in YES.values()
    actor = 100 if group in (CACHE, team.BOMB) else 60
    mapping = ENDING if group == CACHE else CLOCKS if group == team.BOMB else COUNTS if option else CODES
    name, crc = mapping[handle]
    bits, payload = cell
    return field_row(group_path=group, handle=handle, actor_net_guid=actor, channel_index=actor // 2,
                     field_name=name, compatible_checksum=None if group == CACHE else crc,
                     object_net_guid=64 if group == NO else 62 if option else None, bit_count=bits, raw_bits=payload,
                     time_ms=time_ms, packet_id=time_ms if packet is None else packet)


def roster(players):
    raw, bits = array((index, [(17, *team.guid(player))]) for index, player in enumerate(players))
    return bits, raw


def ballot(group=SURRENDER, *, needed=2, yes=2, finish=False, requester=20, mixed=False, players=(20, 24)):
    rows = [team.code(0), team.code(int(mixed), actor=24), row(group, 16, roster(players), 60),
            row(group, 23, team.guid(requester), 60), row(group, 15, team.role(2), 80)]
    if needed is not None:
        rows.append(row(YES[group], 3, team.number(needed), 80))
    rows.append(row(group, 15, team.role(3), 100))
    if yes is not None:
        rows.append(row(YES[group], 2, team.number(yes), 100))
    if finish:
        rows.append(row(group, 15, team.role(4), 105))
    return rows


def timed(caller=20):
    return [row(team.BOMB, 57, team.guid(caller), 100),
            row(team.BOMB, 63, (32, struct.pack("<f", 504.)), 100),
            row(team.BOMB, 74, team.role(1), 100),
            row(team.BOMB, 63, (32, struct.pack("<f", 564.)), 105),
            row(team.BOMB, 74, team.role(2), 105),
            row(CACHE, 8, (0, None), 165),
            row(team.BOMB, 57, team.guid(0), 168),
            row(team.BOMB, 63, (32, struct.pack("<f", -1.)), 168),
            row(team.BOMB, 74, team.role(0), 168)]


def coordinate(time, ordinal):
    return dict(time_ms=time, packet_id=time, physical_row_ordinal=ordinal)


def summary(rows, group=SURRENDER, *, recipient="Blue", at=100, ordinal=12, outer=60, build=team.P+"13.05"):
    outcome = "tied_without_winner" if group == DRAW else "surrender_awards"
    results = [dict(coordinate(at, ordinal), score_award=True, winning_team=recipient)]
    if group == DRAW:
        results = [dict(coordinate(50, 0), score_award=False)]
    records = enumerate(sorted(rows, key=lambda r: r["time_ms"]))
    return votes.compare(decoder(group, outer=outer, build=build), records,
                         {"evidence": outcome, "state": coordinate(140, 50)}, results)


class MatchVoteTests(unittest.TestCase):
    def test_physical_order_is_checked_per_actor_before_tallying(self):
        start = row(TIMEOUT, 15, team.role(2), 80, packet=17)
        other = dict(start, actor_net_guid=70, channel_index=35, packet_id=12, time_ms=44)
        decision = row(TIMEOUT, 15, team.role(3), 80, packet=17)

        def compare(ordinal, **changes):
            records = [(21, start), (22, other), (ordinal, dict(decision, **changes))]
            return votes.compare(decoder(TIMEOUT, second_vote=True), records, None, [])["histories"]

        first, second = compare(23)
        self.assertEqual((first["actor_net_guid"], second["actor_net_guid"]), (60, 70))
        self.assertEqual([r["physical_row_ordinal"] for r in first["states"]], [21, 23])
        self.assertEqual([r["physical_row_ordinal"] for r in second["states"]], [22])
        for ordinal, changes in ((21, {}), (23, {"time_ms": 79}), (23, {"packet_id": 16})):
            with self.subTest(ordinal=ordinal, changes=changes), self.assertRaisesRegex(WireError, "vote_order"):
                compare(ordinal, **changes)

    def test_timeout_association_requires_one_eligible_decision_at_the_call_time(self):
        for decision, expected in ((100, None), (101, 60)):
            with self.subTest(decision=decision):
                rows = ballot(TIMEOUT, finish=True)
                for original in rows[2:]:
                    other = dict(original, actor_net_guid=70, channel_index=35)
                    if other["object_net_guid"] is not None:
                        other["object_net_guid"] = 72
                    if other["field_name"] == "CurrentState" and other["time_ms"] == 100:
                        other["time_ms"] = decision
                    rows.append(other)
                records = enumerate(sorted(rows + timed(), key=lambda r: r["time_ms"]))
                reader = decoder(TIMEOUT, build=team.P+"13.05", second_vote=True)
                result = votes.compare(reader, records, None, [])
                self.assertEqual([(v["actor_net_guid"], v["decision"]["time_ms"]) for v in result["histories"]],
                                 [(60, 100), (70, decision)])
                for vote in result["histories"]:
                    self.assertEqual(vote["requester"], 20)
                    for key in ("threshold_met", "valid_roster", "tallies_within_roster"):
                        self.assertIs(vote[key], True)
                window, = result["timeouts"]
                self.assertTrue(window["complete"])
                self.assertTrue(window["measured_build"])
                self.assertEqual(window["vote_actor_net_guid"], expected)

    def test_repeated_timeout_keys_never_recover_uniqueness_on_a_third_claim(self):
        result = summary(ballot(TIMEOUT, finish=True) + timed(), TIMEOUT)
        vote, = result["histories"]
        first = result["timeouts"][0]["events"]
        second = [dict(row, time_ms=row["time_ms"] + 100) for row in first]
        rows = first + second + first[:2]
        options = [vote, dict(vote, actor_net_guid=70), dict(vote, actor_net_guid=80),
                   dict(vote, decision=dict(vote["decision"], time_ms=200)),
                   dict(vote, requester=24, actor_net_guid=90, decision=dict(vote["decision"], time_ms=200))]
        windows = list(votes._timeouts(rows, options, team.P + "13.05"))
        self.assertEqual([r["events"] for r in windows], [first, second, first[:2]])
        self.assertEqual([r["complete"] for r in windows], [True, True, False])
        self.assertEqual([r["vote_actor_net_guid"] for r in windows], [None, 60, None])

    def test_counts_following_the_decision_are_labeled_and_later_ticks_cannot_confirm_it(self):
        rows = ballot(needed=None)
        rows.append(row(YES[SURRENDER], 3, team.number(2), 100))
        rows.append(row(NO, 2, team.number(1), 101))
        first = summary(rows)
        [vote] = first["histories"]
        self.assertTrue(vote["tallies_within_roster"])
        self.assertEqual((vote["requester_row_ordinal"], vote["roster_row_ordinal"]), (3, 2))
        self.assertEqual(vote["tally_rows"], {
            "affirmative": {"physical_row_ordinal": 6, "after_state": True},
            "votes_needed": {"physical_row_ordinal": 7, "after_state": True},
            "negative": None})
        self.assertEqual(first["completion_vote"]["kind"], "surrender")
        later = ballot(yes=None) + [row(YES[SURRENDER], 2, team.number(2), 101)]
        self.assertIsNone(summary(later)["completion_vote"])

    def test_oversubscribed_votes_cannot_confirm_an_award_draw_or_timeout(self):
        cases = [(SURRENDER, ballot() + [row(NO, 2, team.number(1), 100)]),
                 (DRAW, ballot(DRAW, mixed=True, yes=3)),
                 (TIMEOUT, ballot(TIMEOUT, finish=True, yes=3) + timed())]
        for group, rows in cases:
            with self.subTest(group=group):
                result = summary(rows, group)
                [vote] = result["histories"]
                self.assertTrue(vote["valid_roster"])
                self.assertTrue(vote["threshold_met"])
                self.assertFalse(vote["tallies_within_roster"])
                self.assertIsNone(result["completion_vote"])
                if group == TIMEOUT:
                    self.assertIsNone(result["timeouts"][0]["vote_actor_net_guid"])
                if group == SURRENDER:
                    self.assertEqual(vote["negative"], 1)

    def test_requester_and_roster_must_precede_the_decision_even_on_its_tick(self):
        for index in (2, 3):
            rows = ballot()
            rows.append(dict(rows.pop(index), packet_id=100, time_ms=100))
            result = summary(rows)
            self.assertFalse(result["histories"][0]["valid_roster"])
            self.assertIsNone(result["completion_vote"])

    def test_draw_decision_must_fall_strictly_between_the_last_result_and_completion(self):
        rows = ballot(DRAW, mixed=True)
        for last, state, linked in ((coordinate(99, 5), coordinate(101, 8), True),
                                    (coordinate(100, 5), coordinate(100, 7), True),
                                    (coordinate(100, 7), coordinate(100, 9), False),
                                    (coordinate(90, 1), coordinate(100, 5), False),
                                    (coordinate(90, 1), coordinate(99, 8), False),
                                    (dict(coordinate(99, 5), packet_id=101), coordinate(110, 8), False),
                                    (coordinate(95, 4), dict(coordinate(100, 8), packet_id=99), False)):
            outcome = {"evidence": "tied_without_winner", "state": state}
            observed = votes.compare(decoder(DRAW), enumerate(rows), outcome, [dict(last, score_award=False)])
            with self.subTest(last=last, state=state):
                self.assertEqual(bool(observed["completion_vote"]), linked)
        results = [dict(coordinate(ms, i), winning_team=t, score_award=False)
                   for ms, i, t in ((101, 9, "Red"), (110, 10, "Blue"))]
        for rounds in (results, []):
            outcome = {"evidence": "tied_without_winner", "state": coordinate(120, 12)}
            result = votes.compare(decoder(DRAW), enumerate(rows), outcome, rounds)
            self.assertIsNone(result["completion_vote"])
            self.assertEqual(len(result["histories"]), 1)

    def test_interleaved_draws_use_the_deciding_write_and_require_a_unique_success(self):
        [passed] = summary(ballot(DRAW, mixed=True), DRAW)["histories"]
        outcome = {"evidence": "tied_without_winner", "state": coordinate(130, 40)}
        results = [dict(coordinate(50, 0), score_award=False)]
        failed = dict(passed, actor_net_guid=120, terminal_state=4, decision=None, states=[coordinate(98, 5)])
        for ballots in ([failed, passed], [passed, failed]):
            self.assertEqual(votes._corroboration(ballots, outcome, results)["actor_net_guid"], 60)
            failed["states"] = [coordinate(105, 10)]
            self.assertIsNone(votes._corroboration(ballots, outcome, results))
            failed["states"] = [coordinate(98, 5)]
        second = dict(passed, actor_net_guid=120, decision=coordinate(104, 10))
        self.assertIsNone(votes._corroboration([passed, second], outcome, results))

    def test_only_a_terminal_surrender_can_corroborate_a_same_tick_opposing_award(self):
        for ordinal, before in ((2, False), (12, True)):
            answer = summary(ballot(), ordinal=ordinal)["completion_vote"]
            self.assertEqual(answer["kind"], "surrender")
            self.assertIs(answer["decision_before_awards"], before)
        for rows in (ballot(finish=True), ballot(mixed=True), ballot(requester=44), ballot(yes=1), ballot(yes=None)):
            self.assertIsNone(summary(rows)["completion_vote"])
        late = ballot()
        late.append(dict(late.pop(0), time_ms=100, packet_id=100))
        self.assertIsNone(summary(late)["completion_vote"])
        self.assertIsNone(summary(ballot(), at=101)["completion_vote"])
        self.assertIsNone(summary(ballot(), recipient="Red")["completion_vote"])

    def test_a_zero_or_missing_threshold_never_becomes_an_observed_hit(self):
        for needed, yes in ((0, 1), (None, 1), (None, 5), (2, None)):
            result = summary(ballot(needed=needed, yes=yes))
            [v] = result["histories"]
            self.assertEqual(v["votes_needed"], needed)
            self.assertEqual(v["affirmative"], yes)
            self.assertIsNone(v["threshold_met"])
            self.assertIsNone(result["completion_vote"])
            self.assertEqual(bool(result["surrender_award_vote"]), yes == 1)
        for threshold, matched in ((2, True), (3, False)):
            result = summary(ballot(needed=threshold))
            self.assertEqual(bool(result["completion_vote"]), matched)
            self.assertEqual(bool(result["surrender_award_vote"]), matched)
        self.assertEqual(summary(ballot()[:4])["without_state"], 1)
        incomplete = summary(ballot()[:5])
        self.assertIsNone(incomplete["completion_vote"])
        self.assertIsNone(incomplete["histories"][0]["decision"])

    def test_draw_requires_an_explicit_positive_threshold_both_teams_and_the_final_state(self):
        result = summary(ballot(DRAW, mixed=True), DRAW)
        self.assertEqual(result["completion_vote"]["kind"], "draw")
        self.assertEqual(result["histories"][0]["stage"], 2)
        for extra in (dict(needed=0), dict(yes=None), dict(needed=None), dict(yes=1),
                      dict(finish=True), dict(mixed=False)):
            rows = ballot(DRAW, **{"mixed": True, **extra})
            self.assertIsNone(summary(rows, DRAW)["completion_vote"])
        late = ballot(DRAW, mixed=True)
        late[-1]["time_ms"] += 1
        self.assertIsNone(summary(late, DRAW)["completion_vote"])

    def test_votes_and_roster_must_resolve_on_the_same_actor(self):
        with self.assertRaisesRegex(WireError, "vote_option"):
            summary(ballot(), outer=64)
        with self.assertRaisesRegex(WireError, "vote_participants"):
            summary(ballot(players=(20, 20)))
        for pos, key, value in ((-1, "value_i64", 9), (-1, "compatible_checksum", 4),
                                (2, "actor_net_guid", 58), (3, "object_net_guid", 66),
                                (-2, "bit_count", 4), (-2, "value_bool", True)):
            rows = ballot()
            rows[pos][key] = value
            with self.subTest(pos=pos, key=key), self.assertRaises(WireError):
                summary(rows)
        with self.assertRaisesRegex(WireError, "vote_state"):
            summary([*ballot(), row(SURRENDER, 15, team.role(2), 110)])

    def test_sparse_shrinks_preserve_the_prior_roster_only_on_the_measured_route(self):
        first = [20, 24, 28, 32, 36]
        field = row(SURRENDER, 16, (24, bytes((8, 0, 0))), 90)
        self.assertEqual(votes._participants(decoder(SURRENDER), field, first, "surrender"), first[:4])
        for kind, previous in (("timeout", first), ("surrender", first[:4])):
            with self.assertRaisesRegex(WireError, "vote_participant_trailer"):
                votes._participants(decoder(SURRENDER), field, previous, kind)

    def test_end_state_four_is_independent_of_timeout_success_and_pause(self):
        clock = timed()
        period = row(TIMEOUT, 14, (32, struct.pack("<f", 25.)), 80)
        paused = row(team.BOMB, 70, (1, b"\x01"), 120)
        rows = ballot(TIMEOUT, finish=True) + [period, paused]
        result = summary(rows + clock, TIMEOUT)
        [link] = result["timeouts"]
        self.assertEqual(link["vote_actor_net_guid"], 60)
        self.assertTrue(link["measured_build"])
        [unmeasured] = summary(rows + clock, TIMEOUT, build=team.NEW)["timeouts"]
        self.assertTrue(unmeasured["complete"])
        self.assertFalse(unmeasured["measured_build"])
        self.assertIsNone(unmeasured["vote_actor_net_guid"])
        self.assertTrue(link["complete"])
        self.assertTrue(result["timer_pauses"][0]["value"])
        self.assertEqual(result["histories"][0]["periods"][0]["seconds"], 25.)
        self.assertEqual(summary(ballot(TIMEOUT, yes=2, needed=3, finish=True), TIMEOUT)["timeouts"], [])
        for incomplete in (clock[:-1], clock[:5] + clock[6:], timed(24)):
            [link] = summary(rows + incomplete, TIMEOUT)["timeouts"]
            self.assertIsNone(link["vote_actor_net_guid"])
        clock[5]["raw_bits"] = b""
        with self.assertRaisesRegex(WireError, "timeout_call"):
            summary(rows + clock, TIMEOUT)
