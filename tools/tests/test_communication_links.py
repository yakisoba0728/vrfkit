"""Packet adjacency, repeated pings and missing observations."""
from __future__ import annotations

import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
from communication_links import Signals

HALO, VOICE, ALL = "UpdateHalosEvent", "TriggerVOLineToTeam", "TriggerVOLineToAll"
UPDATE, PLAY = "MulticastUpdateContinuousEffect", "ReplayPlayContinuousEffectAtLocation"
ROOT = "/Game/UI/InGame/QuickComms/Pings/"
PULSE = "Gameplay.NonVerbalComm"


def rows(first, last, packet, time=500):
    return [(j, dict(time_ms=time, packet_id=packet)) for j in range(first, last + 1)]


def ping(h, at=(10, 20, 5), actor=42, package=ROOT + "BasePing", chat=2., function=PLAY):
    h.location(rows(*at), dict(function=function, effect_id=621, container_package=package,
                               container_path="BasePing_C", position=(2., 3., 4.),
                               objects={"FXC.EffectContext": actor} if actor else {},
                               floats={"Gameplay.PlayPingChatMsg": chat} if chat else {}))


def voice(h, at=(10, 20, 5), actor=42, function=VOICE):
    h.call(rows(*at), dict(function=function, character_net_guid=actor, event_name="Play_VO_Test"))


def halo(h, at=(21, 21, 6), action=41):
    h.call(rows(*at), dict(function=HALO, character_net_guid=42, action=action))


def pulse(h, at=(22, 27, 7), actor=42, floats=None, function=UPDATE):
    h.update(rows(*at), dict(function=function, target_net_guid=actor, effect_id=987,
                             floats={PULSE: 18.} if floats is None else floats))


class LinkTests(unittest.TestCase):
    def test_location_action_and_manager_update(self):
        h = Signals()
        ping(h)
        halo(h)
        pulse(h)
        row, = h.links()
        pinged, = h.pings()
        self.assertEqual(pinged["halo_row_ordinal"], 21)
        self.assertEqual(row["action"], 41)
        self.assertEqual(row["context_net_guid"], 42)
        self.assertEqual(row["first_row_ordinal"], 21)
        self.assertEqual(row["time_ms"], 500)
        self.assertEqual(row["packet_id"], 6)
        self.assertEqual(pinged, {**row["preceding"], "halo_row_ordinal": 21})
        self.assertEqual(row["preceding"], dict(first_row_ordinal=10, last_row_ordinal=20, packet_id=5,
                                               time_ms=500, context_net_guid=42, effect_id=621, function=PLAY,
                                               play_ping_chat_msg=2., container_path="BasePing_C", position=(2., 3., 4.)))
        self.assertEqual(row["following"], dict(first_row_ordinal=22, last_row_ordinal=27, packet_id=7,
                                               time_ms=500, context_net_guid=42, effect_id=987,
                                               function=UPDATE, value=18.))
        self.assertEqual(list(h.unmatched()), [])

    def test_unlinked_rows_and_omitted_arguments(self):
        h = Signals()
        ping(h, actor=None, chat=None)
        halo(h, action=None)
        pulse(h, actor=30)
        row, = h.links()
        for key in ("preceding", "following", "action"):
            self.assertIsNone(row[key])
        other, = h.unmatched()
        self.assertEqual(other["context_net_guid"], 30)
        where, = h.pings()
        self.assertIsNone(where["halo_row_ordinal"])
        self.assertIsNone(where["context_net_guid"])
        self.assertIsNone(where["play_ping_chat_msg"])

    def test_repeated_same_tick_requests(self):
        h = Signals()
        ping(h)
        halo(h)
        pulse(h)
        voice(h, (28, 36, 8))
        halo(h, (37, 37, 9), 7)
        pulse(h, (38, 44, 10), floats={PULSE: 17.})
        halo(h, (45, 45, 11), 7)
        a, b, c = h.links()
        self.assertEqual(a["following"]["value"], 18.)
        self.assertEqual(b["preceding"]["first_row_ordinal"], 28)
        self.assertEqual(b["preceding"]["event_name"], "Play_VO_Test")
        self.assertEqual(b["following"]["value"], 17.)
        self.assertIsNone(c["preceding"])
        self.assertIsNone(c["following"])
        self.assertEqual(len(list(h.pings())), 1)
        self.assertEqual(list(h.unmatched()), [])

    def test_one_changed_coordinate_is_enough(self):
        for method in (ping, voice):
            for changes in ({"actor": 30}, {"at": (10, 20, 4)}, {"at": (10, 20, 6)},
                            {"at": (10, 19, 5)}, {"at": (10, 20, 5, 499)}):
                h = Signals()
                method(h, **changes)
                halo(h)
                self.assertIsNone(next(h.links())["preceding"])
                if method == ping:
                    self.assertIsNone(next(h.pings())["halo_row_ordinal"])
        for changes in ({"at": (22, 27, 6)}, {"at": (22, 27, 8)}, {"at": (23, 27, 7)},
                        {"actor": 32}, {"at": (22, 27, 7, 501)}):
            h = Signals()
            halo(h)
            pulse(h, **changes)
            self.assertIsNone(next(h.links())["following"])
            self.assertEqual(len(list(h.unmatched())), 1)

    def test_no_custody_global_or_unrelated_sound(self):
        for f, delta in ((ping, {"package": "/Game/Ability/SonarPing"}), (ping, {"function": UPDATE}),
                         (voice, {"function": ALL})):
            h = Signals()
            f(h, **delta)
            halo(h)
            self.assertIsNone(next(h.links())["preceding"])
            self.assertEqual(list(h.pings()), [])
        for changes in ({"floats": {"Gameplay.HasBomb": 2., PULSE: 1.}}, {"floats": {}},
                        {"floats": {"FXC.Percentage": 1.}}, {"function": PLAY}):
            h = Signals()
            halo(h)
            pulse(h, **changes)
            self.assertIsNone(next(h.links())["following"])
            self.assertEqual(list(h.unmatched()), [])
        h = Signals()
        pulse(h)
        self.assertEqual(next(h.unmatched())["first_row_ordinal"], 22)
        # The start index alone must not hide overlapping windows.
        halo(h, at=(21, 22, 6))
        self.assertIsNone(next(h.links())["following"])
        self.assertEqual(next(h.unmatched())["first_row_ordinal"], 22)
