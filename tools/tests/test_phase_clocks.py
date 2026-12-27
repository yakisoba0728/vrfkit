"""Phase changes require the old controller, game and new controller rows."""
from __future__ import annotations

import unittest
from types import SimpleNamespace

import support  # noqa: F401  (puts tools/ on sys.path)
from movement_evidence import Actors
from phase_clocks import Decoder, Timeline
from wire_fixtures import field_row
from wire_bits import WireError


JANUS = "/Game/Characters/_Core/BaseJanusController.BaseJanusController_C"
REPLAY = "/Game/Characters/_Core/BaseReplayController.BaseReplayController_C"
GAME = "/Game/GameModes/Bomb/BombGameState.BombGameState_C"
SWIFT = ("/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/"
         "Swiftplay_EoRCredits_GameState.Swiftplay_EoRCredits_GameState_C")
END = "ClientGamePhaseEnded.OldPhase"
SET = "MulticastSetPhase.NewPhase"
START = "ClientGamePhaseBegin.NewPhase"
CNC = "_ClassNetCache"
CTRL = "/Script/ShooterGame.AresPlayerController:"
BASE = "/Script/ShooterGame.ShooterGameState:"


def phase_fixture(version="13.05", controller=REPLAY, game=GAME, *, h=20, state=25, phase=115):
    def actor(a, ch, path):
        return dict(actor_net_guid=a, class_path=path, channel_index=ch, event="open", time_ms=1, packet_id=1)

    declared = {game: {phase: ("Phase", 959494593)}, game+CNC: {state: ("MulticastSetPhase", 1520891497)},
                controller+CNC: {h: ("ClientGamePhaseBegin", 2539044092), h+1: ("ClientGamePhaseEnded", 506138309)},
                CTRL+"ClientGamePhaseBegin": {0: ("NewPhase", 3954716686)},
                CTRL+"ClientGamePhaseEnded": {0: ("OldPhase", 3848100358)},
                BASE+"MulticastSetPhase": {0: ("NewPhase", 3954716686)}}
    actors = [actor(10, 1, controller), actor(12, 2, game)]
    roster = SimpleNamespace(build="++Ares-Core+release-"+version, actors=Actors(actors), declared=declared)

    def row(name, value, time, packet):
        before, middle, after = name == END, name == SET, name == START
        path = (game if middle else controller) + CNC if before or middle or after else game
        slot = {END: h+1, SET: state, START: h, "Phase": phase}[name]
        owner = actors[0 if before or after else 1]
        checksum = 3848100358 if before else 959494593 if name == "Phase" else 3954716686
        return field_row(time_ms=time, packet_id=packet, actor_net_guid=owner["actor_net_guid"],
                         channel_index=owner["channel_index"], object_net_guid=None,
                         group_path=path, handle=slot, field_name=name, compatible_checksum=checksum,
                         value_i64=value, raw_bits=bytes([value]), bit_count=8)

    return roster, row, actors


def transition(row, old, new, ms, p):
    return [row(END, old, ms, p), row(SET, new, ms, p+1), row(START, new, ms, p+2)]


def sequence(row):
    return [row("Phase", 1, 2, 2), *transition(row, 1, 2, 10, 3), *transition(row, 2, 3, 100, 6),
            row(SET, 3, 120, 9), *transition(row, 3, 4, 200, 10), *transition(row, 4, 5, 320, 13),
            *transition(row, 5, 6, 340, 16), *transition(row, 6, 2, 380, 19), *transition(row, 2, 3, 430, 22)]


def starts(*ms):
    return [dict(time_ms=t, round=j, event_row_ordinal=j*4+3) for j, t in enumerate(ms or (99, 430))]


def timeline(rows=None, events=None):
    roster, factory, _ = phase_fixture()
    reader = Decoder(roster)
    samples = [reader.read(i, q) for i, q in enumerate(sequence(factory) if rows is None else rows)]
    return Timeline(samples, starts() if events is None else events)


class PhaseWireTests(unittest.TestCase):
    def test_exact_three_layout_shifts_and_renamed_controller(self):
        for v, controller, game, h, state, phase in (
                ("11.06", JANUS, SWIFT, 19, 23, 118), ("11.09", JANUS, GAME, 19, 23, 119),
                ("11.10", JANUS, GAME, 19, 25, 119), ("11.11", JANUS, GAME, 20, 25, 119),
                ("12.06", JANUS, GAME, 20, 25, 122), ("12.07", REPLAY, GAME, 20, 25, 125),
                ("13.10", REPLAY, GAME, 20, 25, 110), ("13.11", REPLAY, GAME, 21, 25, 103),
                ("china-13.11", REPLAY, GAME, 21, 25, 103)):
            reader, row, _ = phase_fixture(v, controller, game, h=h, state=state, phase=phase)
            decoder = Decoder(reader)
            for i, q in enumerate(sequence(row)):
                self.assertTrue(decoder.relevant(q))
                wire = decoder.read(i, q)
                self.assertEqual((wire["status"], wire["value"], wire["raw_bits_hex"],
                                  wire["physical_row_ordinal"]), ("decoded", q["value_i64"], q["raw_bits"].hex(), i))
            self.assertFalse(decoder.relevant(dict(q, handle=50, field_name="Other")))

    def test_version_name_route_and_class_must_all_agree(self):
        for opts, slot in ((dict(version="13.12"), 0), (dict(controller=JANUS), 1),
                           (dict(version="12.06"), 3), (dict(h=21), 1), (dict(state=23), 2),
                           (dict(version="13.11"), 3), (dict(controller=JANUS, version="11.09", state=23), 1),
                           (dict(game="Test"), 0), (dict(version="11.09", controller=JANUS, h=19), 2)):
            roster, row, _ = phase_fixture(**opts)
            self.assertNotEqual(Decoder(roster).read(0, sequence(row)[slot])["status"], "decoded")

    def test_marker_requires_integer_bit_count(self):
        roster, make, _ = phase_fixture()
        decoder = Decoder(roster)
        row = sequence(make)[0]
        self.assertEqual(decoder._read(row), 1)
        with self.assertRaisesRegex(WireError, "phase_value"):
            decoder._read({**row, "bit_count": 8.0})

    def test_phase_proof_needs_exact_coordinates_and_one_wire_byte(self):
        roster, make, _ = phase_fixture()
        decoder = Decoder(roster)
        for i, row in enumerate(sequence(make)[:4]):
            for key in ("handle", "compatible_checksum", "channel_index", "actor_net_guid", "time_ms", "packet_id"):
                with self.subTest(key=key, index=i):
                    self.assertIsNone(decoder.read(i, dict(row, **{key: float(row[key])}))["value"])
            with self.subTest(index=i):
                self.assertIsNone(decoder.read(i, dict(row, raw_bits=bytearray(row["raw_bits"])))["value"])
        self.assertIsNone(decoder.read(0, dict(sequence(make)[1], channel_index=True))["value"])

    def test_lifecycle_columns_checksum_payload_and_name_or_slot_selection(self):
        for i in range(4):
            roster, row, _ = phase_fixture()
            d = Decoder(roster)
            q = sequence(row)[i]
            for bad in (dict(handle=98), dict(field_name="Other"), dict(group_path="None"), dict(actor_net_guid=8),
                        dict(channel_index=42), dict(object_net_guid=8), dict(value_bool=False), dict(value_i64=None),
                        dict(compatible_checksum=91), dict(value_i64=7), dict(bit_count=7),
                        dict(raw_bits=bytes([6])), dict(raw_bits=bytes([7]), value_i64=7)):
                altered = {**q, **bad}
                self.assertTrue(d.relevant(altered))
                got = d.read(i, altered)
                self.assertNotEqual(got["status"], "decoded")
                self.assertIsNone(got["value"])
                self.assertEqual(got["raw_bits_hex"], altered["raw_bits"].hex())
        roster, row, events = phase_fixture()
        roster.actors = Actors([*events, dict(events[0], actor_net_guid=3), dict(events[1], time_ms=3),
                                dict(events[0], actor_net_guid=16, class_path=GAME)], include_static=True)
        d = Decoder(roster)
        self.assertNotEqual(d.read(3, dict(sequence(row)[3], actor_net_guid=3))["status"], "decoded")
        self.assertNotEqual(d.read(3, dict(sequence(row)[3], actor_net_guid=16))["status"], "decoded")
        self.assertNotEqual(d.read(2, sequence(row)[2])["status"], "decoded")

    def test_crc_of_each_route_and_each_inner_declaration(self):
        for path, handle, pos in ((GAME, 115, 0), (GAME+CNC, 25, 2), (REPLAY+CNC, 20, 3), (REPLAY+CNC, 21, 1),
                                  (CTRL+"ClientGamePhaseEnded", 0, 1), (CTRL+"ClientGamePhaseBegin", 0, 3),
                                  (BASE+"MulticastSetPhase", 0, 2)):
            roster, row, _ = phase_fixture()
            table = roster.declared[path]
            table[handle] = table[handle][0], table[handle][1]+1
            d = Decoder(roster)
            self.assertNotEqual(d.read(pos, sequence(row)[pos])["status"], "decoded")


class TimelineTests(unittest.TestCase):
    def test_cast_before_same_millisecond_transition_keeps_both_phase_views(self):
        q = timeline()
        prior = q.observation(8, 200, 10, 0, 3)
        self.assertEqual((prior["prior_phase"], prior["through_ms_phase"]), (3, 4))
        self.assertEqual((prior["prior_state_row_ordinal"], prior["through_ms_state_row_ordinal"]), (5, 9))
        self.assertTrue(prior["in_reported_interval"])
        self.assertTrue(prior["round_event_agrees"])
        self.assertFalse(q.observation(10, 200, 11, 0, 4)["in_reported_interval"])
        held = q.observation(11, 300, 12, 0, 3)
        self.assertEqual((held["prior_phase"], held["through_ms_phase"]), (4, 4))
        self.assertFalse(held["in_reported_interval"])

    def test_reset_does_not_advance_the_event_index_before_its_round_starts(self):
        q = timeline()
        between = q.observation(20, 400, 21, 0, 5)
        self.assertEqual((between["round_event_index"], between["round_event_ordinal"]), (0, 3))
        self.assertEqual(between["through_ms_phase"], 2)
        self.assertTrue(between["round_event_agrees"])
        self.assertFalse(q.observation(20, 430, 22, 0, 5)["round_event_agrees"])
        early = q.observation(1, 1, 1, 0, 7)
        self.assertEqual(early, {
            "prior_phase": None, "prior_state_row_ordinal": None,
            "through_ms_phase": None, "through_ms_state_row_ordinal": None,
            "round_event_index": None, "round_event_ordinal": None,
            "round_event_agrees": None, "in_reported_interval": None,
        })

    def test_only_complete_transitions_reset_the_clock(self):
        q = timeline()
        self.assertEqual(q.initial, 0)
        self.assertEqual(len(q.transitions), 7)
        self.assertEqual(q.repeats, [dict(phase=3, time_ms=120, row_ordinal=7, transition_row_ordinal=5)])
        self.assertEqual([r["round"] for r in q.transitions], [0]*5 + [1, 1])
        item = q.phase(0, 3)
        self.assertEqual(item, dict(round=0, phase=3, old_phase=2, time_ms=100, packet_id=7,
                                    ended_row_ordinal=4, state_row_ordinal=5, began_row_ordinal=6,
                                    round_event_ordinal=3, event_time_ms=99))
        self.assertIsNone(q.phase(2, 3))
        self.assertEqual(q.phase(1, 3)["round_event_ordinal"], 7)
        self.assertIsNone(q.at(1, 99, 20))
        self.assertEqual(q.at(5, 100, 7)["phase"], 2)
        self.assertEqual(q.at(6, 100, 7), item)
        self.assertEqual(q.at(9, 200, 10), item)
        self.assertEqual(q.at(10, 200, 11)["phase"], 4)
        self.assertIsNone(q.at(10, 199, 11))
        self.assertIsNone(q.at(10, 200, 10))
        self.assertIsNone(q.at(11, 250, 9))

    def test_reporting_phase_and_buy_end_are_distinct_projections(self):
        q = timeline()
        actual = q.project(0, 5, .125, 340)
        self.assertEqual(actual["reported_phase"], dict(state_row_ordinal=12, time_ms=320,
                                                        projected_ms=445., observation_minus_projection_ms=-105.))
        self.assertEqual(actual["buy_end"], dict(state_row_ordinal=9, time_ms=200,
                                                projected_ms=325., observation_minus_projection_ms=15.))
        self.assertIsNone(q.project(1, 4, .125, 550)["buy_end"])
        self.assertIsNone(q.project(2, 3, .125, 550)["reported_phase"])

    def test_no_fabricated_round_after_unstarted_reset(self):
        _, make, _ = phase_fixture()
        rows = sequence(make)
        record = timeline(rows[:-3], starts(100))
        self.assertEqual(record.transitions[-1]["phase"], 2)
        self.assertIsNone(record.transitions[-1]["round"])
        self.assertIsNone(record.transitions[-1]["round_event_ordinal"])
        self.assertIsNone(record.phase(1, 2))
        # The side switch is not required.
        no_switch = rows[:14] + [*transition(make, 5, 2, 390, 19), *rows[20:]]
        self.assertEqual(timeline(no_switch).phase(1, 2)["time_ms"], 390)

    def test_failure_to_pair_every_round_event_and_every_member(self):
        _, make, _ = phase_fixture()
        rows = sequence(make)
        for events in (starts(98, 430), starts(101, 430), starts(99), starts(99, 430, 800),
                       [dict(starts()[0], round=2), starts()[1]]):
            with self.assertRaises(WireError):
                timeline(rows, events)
        for i in range(len(rows)):
            if i == 7:
                continue
            with self.subTest(i=i), self.assertRaises(WireError):
                timeline(rows[:i] + rows[i+1:])
        for i, changes in ((0, dict(value_i64=3, raw_bits=bytes([3]))),
                           (1, dict(value_i64=2, raw_bits=bytes([2]))),
                           (1, dict(time_ms=9)), (2, dict(time_ms=9)), (3, dict(time_ms=11)),
                           (2, dict(packet_id=3)), (3, dict(packet_id=4)), (7, dict(time_ms=100)),
                           (7, dict(time_ms=99)), (7, dict(packet_id=8)),
                           (7, dict(value_i64=4, raw_bits=bytes([4]))),
                           (10, dict(value_i64=5, raw_bits=bytes([5]))),
                           (13, dict(value_i64=4, raw_bits=bytes([4]))),
                           (22, dict(raw_bits=bytes([5])))):
            with self.subTest(i=i, keys=list(changes)), self.assertRaises(WireError):
                timeline(rows[:i]+[dict(rows[i], **changes)]+rows[i+1:])
        with self.assertRaises(WireError):
            timeline([])
        with self.assertRaises(WireError):
            timeline(rows[:4]+[make(SET, 2, 60, 6)]+rows[4:])
        with self.assertRaises(WireError):
            timeline(rows[:4]+transition(make, 2, 4, 60, 6), starts(100))

    def test_syntactically_clean_but_impossible_steps(self):
        _, make, _ = phase_fixture()
        src = sequence(make)
        gap = transition(make, 2, 3, 100, 8)
        for rows in (
            [make(SET, 1, 2, 2), *src[1:7]],
            [*src[:4], make(SET, 2, 65, 6), *gap],
            [*src[:8], *transition(make, 3, 5, 285, 10)],
            [*src[:8], *transition(make, 3, 4, 110, 10)],
        ):
            with self.assertRaises(WireError):
                timeline(rows, starts(100))

    def test_a_later_begin_may_be_separated_but_old_and_state_are_adjacent(self):
        roster, make, _ = phase_fixture()
        reader = Decoder(roster)
        src = [reader.read(i, q) for i, q in enumerate(sequence(make))]

        def try_edit(index, **changes):
            return Timeline(src[:index]+[{**src[index], **changes}]+src[index+1:], starts())

        spread = [{**r, "physical_row_ordinal": n*3 if n < 2 else n*3-2} for n, r in enumerate(src)]
        for i in range(1, len(spread)):
            if spread[i]["field_name"] == SET and spread[i-1]["field_name"] == END:
                spread[i]["physical_row_ordinal"] = spread[i-1]["physical_row_ordinal"]+1
        self.assertEqual(len(Timeline(spread, starts()).transitions), 7)
        for i, changes in ((5, dict(actor_net_guid=24)), (4, dict(actor_net_guid=20)), (6, dict(actor_net_guid=24)),
                           (6, dict(physical_row_ordinal=5)),
                           (5, dict(physical_row_ordinal=4)), (1, dict(physical_row_ordinal=0)),
                           (5, dict(field_name=START)), (6, dict(field_name=SET)), (4, dict(field_name=START)),
                           (7, dict(actor_net_guid=24)), (7, dict(status="corrupt"))):
            with self.subTest(i=i), self.assertRaises(WireError):
                try_edit(i, **changes)
        with self.assertRaises(WireError):
            Timeline([dict(r, actor_net_guid=22) if i in (4, 6) else r for i, r in enumerate(src)], starts())
        bad = [dict(r, physical_row_ordinal=j+(j>=5)) for j, r in enumerate(src)]
        with self.assertRaises(WireError):
            Timeline(bad, starts())
        bad = [dict(r, packet_id=r["packet_id"]+(j>=5)) for j, r in enumerate(src)]
        with self.assertRaises(WireError):
            Timeline(bad, starts())
