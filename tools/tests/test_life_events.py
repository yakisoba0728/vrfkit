"""Synthetic evidence for round, switch, death and ultimate event joins."""
from __future__ import annotations

import json
import struct
import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
from life_events import Events
from wire_bits import WireError

ROUND = "EReplayEventGroup::RoundStart"
SWITCH = "EReplayEventGroup::SwitchTeams"
DEATH = "EReplayEventGroup::CharacterDeath"
ULTIMATE = "EReplayEventGroup::CharacterUltimateUsed"


def event(group, tag, name, words, time_ms):
    text = name.encode() + b"\0"
    stamp = struct.unpack("<f", struct.pack("<f", time_ms / 1000.0))[0]
    raw = struct.pack("<I", tag)
    raw += b"".join(struct.pack("<I", word) for word in words)
    raw += struct.pack("<i", len(text)) + text + struct.pack("<f", stamp)
    return {
        "group": group,
        "word0": words[0] if words else None,
        "word1": words[1] if len(words) > 1 else None,
        "payload_tag": tag,
        "payload_size": len(raw),
        "payload_name": name,
        "time1": time_ms,
        "payload_seconds": stamp,
        "raw_payload": raw,
    }


def round_start(time_ms, number):
    return event("roundStarted", 2, ROUND, [number], time_ms)


def switch(time_ms, side=0):
    return event("switchTeams", 3, SWITCH, [side], time_ms)


def death(time_ms, killer, victim):
    return event("characterDeath", 8, DEATH, [killer, victim], time_ms)


def ultimate(time_ms, actor):
    return event("characterUltimateUsed", 11, ULTIMATE, [actor], time_ms)


class RecordTests(unittest.TestCase):
    def test_records_are_json_safe_and_keep_original_ordinals(self):
        rows = [round_start(1000, 0), switch(1100, 1), death(1200, 80, 300), ultimate(1300, 80),
                {"group": "spikePlanted", "payload_name": None, "payload_tag": 4}]
        events = Events(rows)
        self.assertEqual([r["event_row_ordinal"] for r in events.records], [0, 1, 2, 3])
        self.assertEqual([r["group"] for r in events.records],
                         ["roundStarted", "switchTeams", "characterDeath", "characterUltimateUsed"])
        self.assertTrue(all(r["status"] == "decoded" for r in events.records))
        self.assertEqual(events.records[2]["word0"], 80)
        self.assertEqual(events.records[2]["word1"], 300)
        self.assertEqual(events.records[0]["time_ms"], 1000)
        json.dumps(events.records, allow_nan=False)
        self.assertNotIn("raw_payload", events.records[2])

    def test_malformed_and_contradictory_candidates_are_rejected(self):
        good = round_start(1000, 0)
        cases = [
            (dict(death(1200, 80, 300), time1=10**400), "payload_time"),
            (dict(death(1200, 80, 300), payload_tag=9), "payload_tag"),
            (dict(switch(1100), payload_name="Other"), "payload_name"),
            (dict(death(1200, 80, 300), group="other"), "event_group"),
            (dict(switch(1100), payload_tag=8), "payload_tag"),
            (dict(ultimate(1300, 80), word0=81), "payload_words"),
            ({k: v for k, v in switch(1100).items() if k != "raw_payload"}, "event_fields"),
        ]
        for row, status in cases:
            with self.subTest(status=status, group=row.get("group")):
                events = Events([good, row])
                self.assertEqual(len(events.records), 2)
                self.assertEqual(events.records[1]["status"], status)
        for bad in (dict(good, payload_tag=3), dict(good, word0=1), dict(good, time1=1100),
                    dict(good, time1=10**400),
                    dict(switch(1000), payload_name=ROUND), dict(switch(2000), payload_name=ROUND)):
            with self.subTest(bad=bad.get("group")):
                with self.assertRaises(WireError):
                    Events([good, bad])
        with self.assertRaises(WireError):
            Events([good, round_start(1000, 1)])
        with self.assertRaises(WireError):
            Events([{"group": "roundStarted"}])

    def test_rejected_death_is_not_evidence(self):
        bad = dict(death(1500, 80, 300), payload_tag=9)
        events = Events([round_start(1000, 0), bad])
        call = dict(time_ms=1600, caster={"character_net_guid": 80},
                    target={"character_net_guid": 300}, caster_kills=None, target_kills=None)
        result = events.resurrection(call)
        self.assertEqual(result["caster_kill_rows"], [])
        self.assertEqual(result["target_death_rows"], [])


class AtTests(unittest.TestCase):
    def setUp(self):
        self.events = Events([
            round_start(1000, 0), switch(1000), switch(1500), round_start(2000, 1),
            switch(2500), switch(2500), round_start(3000, 2),
        ])

    def test_round_ties_ages_and_missing_prefix(self):
        self.assertEqual(self.events.at(999), {"round": None, "round_age_ms": None,
                                               "round_event_row": None, "switch_event_row": None})
        self.assertEqual(self.events.at(1000), {"round": 0, "round_age_ms": 0,
                                                "round_event_row": 0, "switch_event_row": 1})
        self.assertEqual(self.events.at(1499)["round_age_ms"], 499)
        self.assertEqual(self.events.at(1500)["switch_event_row"], 2)
        self.assertEqual(self.events.at(2000), {"round": 1, "round_age_ms": 0,
                                                "round_event_row": 3, "switch_event_row": None})
        self.assertEqual(self.events.at(2500), {"round": 1, "round_age_ms": 500,
                                                "round_event_row": 3, "switch_event_row": [4, 5]})
        self.assertEqual(self.events.at(3000), {"round": 2, "round_age_ms": 0,
                                                "round_event_row": 6, "switch_event_row": None})
        with self.assertRaises(WireError):
            self.events.at("1000")
        with self.assertRaises(WireError):
            self.events.at(True)


class ResurrectionTests(unittest.TestCase):
    def setUp(self):
        rows = [
            round_start(1000, 0),
            death(1500, 80, 300),
            round_start(5000, 1),
            death(5000, 80, 10),
            death(5100, 20, 300),
            death(5150, 80, 80),
            death(5200, 80, 20),
            death(5250, 300, 300),
            death(5300, 300, 30),
            death(5300, 80, 40),
            death(5500, 80, 60),
            death(5600, 80, 50),
            ultimate(5400, 80),
            ultimate(5450, 80),
            ultimate(5500, 80),
            ultimate(5450, 20),
            ultimate(7450, 80),
            ultimate(7449, 80),
            ultimate(7500, 80),
            ultimate(7450, 80),
            dict(death(5400, 80, 70), payload_tag=9),
        ]
        self.events = Events(rows)

    def call(self, **changes):
        return dict({"time_ms": 5500, "caster": {"character_net_guid": 80},
                     "target": {"character_net_guid": 300}, "caster_kills": 4, "target_kills": 1},
                    **changes)

    def test_round_kills_deaths_and_ultimate_windows(self):
        call = self.call()
        before = json.dumps(call, sort_keys=True)
        result = self.events.resurrection(call)
        self.assertEqual(result["caster_kill_rows"], [3, 6, 9, 10])
        self.assertEqual(result["target_kill_rows"], [8])
        self.assertTrue(result["caster_kills_agree"])
        self.assertTrue(result["target_kills_agree"])
        self.assertEqual(result["target_death_rows"], [4, 7])
        self.assertEqual(result["ultimate_rows"], [13, 14])
        self.assertEqual(result["shifted_ultimate_rows"], [16, 18, 19])
        self.assertEqual(json.dumps(call, sort_keys=True), before)
        json.dumps(result, allow_nan=False)

    def test_omitted_kills_compare_as_zero_without_rewriting_source(self):
        call = self.call(target_kills=None)
        call.pop("target_kills")
        result = self.events.resurrection(call)
        self.assertFalse(result["target_kills_agree"])
        self.assertTrue(result["caster_kills_agree"])
        self.assertNotIn("target_kills", call)
        omitted = self.call()
        omitted.pop("caster_kills")
        omitted["target_kills"] = None
        result = self.events.resurrection(omitted)
        self.assertFalse(result["caster_kills_agree"])
        self.assertFalse(result["target_kills_agree"])
        empty = Events([round_start(1000, 0), round_start(2000, 1)])
        result = empty.resurrection({"time_ms": 2500, "caster": {"character_net_guid": 80},
                                     "target": {"character_net_guid": 300}})
        self.assertEqual((result["caster_kill_rows"], result["target_kill_rows"]), ([], []))
        self.assertTrue(result["caster_kills_agree"] and result["target_kills_agree"])

    def test_stale_round_is_excluded(self):
        result = self.events.resurrection(self.call(time_ms=4900, caster_kills=1, target_kills=None))
        self.assertEqual(result["caster_kill_rows"], [1])
        self.assertEqual(result["target_kill_rows"], [])
        self.assertEqual(result["target_death_rows"], [1])
        self.assertTrue(result["caster_kills_agree"] and result["target_kills_agree"])
        result = self.events.resurrection(self.call(time_ms=999, caster_kills=0, target_kills=0))
        self.assertEqual((result["caster_kill_rows"], result["target_kill_rows"],
                          result["target_death_rows"]), ([], [], []))
        self.assertTrue(result["caster_kills_agree"] and result["target_kills_agree"])

    def test_malformed_call_and_source_fail_closed(self):
        for change in ({"time_ms": None}, {"time_ms": "5500"}, {"time_ms": True},
                       {"caster": None}, {"target": {}}, {"caster": {"character_net_guid": 0}},
                       {"target": {"character_net_guid": True}}, {"caster_kills": -1},
                       {"target_kills": "1"}, {"caster_kills": True}):
            with self.subTest(change=change), self.assertRaises(WireError):
                self.events.resurrection(self.call(**change))
        with self.assertRaises(WireError):
            self.events.resurrection([])


class TemporaryTests(unittest.TestCase):
    def setUp(self):
        rows = [
            round_start(0, 0),
            ultimate(8000, 300),
            round_start(10000, 1),
            ultimate(9000, 300),
            ultimate(10000, 300),
            ultimate(15000, 300),
            ultimate(15000, 300),
            ultimate(19999, 300),
            ultimate(20000, 300),
            ultimate(20001, 300),
            ultimate(15000, 20),
            ultimate(19000, 20),
            death(19949, 80, 300),
            death(19950, 80, 300),
            death(20000, 80, 300),
            death(20000, 80, 300),
            death(20050, 80, 300),
            death(20051, 80, 300),
            death(20000, 80, 999),
            death(20000, 300, 300),
            round_start(21000, 2),
            ultimate(22000, 300),
            ultimate(21949, 300),
            ultimate(21950, 300),
            death(22000, 80, 300),
            death(22050, 80, 300),
            death(21950, 80, 300),
            death(22051, 80, 300),
            dict(ultimate(15000, 300), payload_tag=9),
        ]
        self.events = Events(rows)

    def call(self, **changes):
        return dict({"time_ms": 20000, "target": {"character_net_guid": 300}}, **changes)

    def test_same_round_ultimate_and_death_controls(self):
        result = self.events.temporary(self.call())
        self.assertEqual(result["ultimate_rows"], [4, 5, 6, 7, 8])
        self.assertIsNone(result["ultimate_time_ms"])
        self.assertEqual(result["death_rows"], [13, 14, 15, 16, 19])
        self.assertEqual(result["other_actor_ultimate_rows"], [10, 11])
        self.assertEqual(result["out_of_round_ultimate_rows"], [1, 3])
        self.assertEqual(result["shifted_ultimate_rows"], [21, 22, 23])
        self.assertEqual(result["shifted_death_rows"], [24, 25, 26])
        self.assertEqual(self.events.records[-1]["status"], "payload_tag")
        json.dumps(result, allow_nan=False)

    def test_single_distinct_timestamp_and_window_boundaries(self):
        duplicates = Events([
            round_start(0, 0),
            ultimate(4000, 300),
            ultimate(4000, 300),
        ])
        result = duplicates.temporary({"time_ms": 5000, "target": {"character_net_guid": 300}})
        self.assertEqual(result["ultimate_rows"], [1, 2])
        self.assertEqual(result["ultimate_time_ms"], 4000)
        one = Events([round_start(0, 0), ultimate(4000, 300)])
        self.assertEqual(one.temporary({"time_ms": 5000, "target": {"character_net_guid": 300}})
                         ["ultimate_time_ms"], 4000)
        none = Events([round_start(0, 0)])
        self.assertIsNone(none.temporary({"time_ms": 5000, "target": {"character_net_guid": 300}})
                          ["ultimate_time_ms"])
        edge = Events([round_start(0, 0), ultimate(999, 300), ultimate(1000, 300)])
        result = edge.temporary({"time_ms": 13000, "target": {"character_net_guid": 300}})
        self.assertEqual(result["ultimate_rows"], [2])
        self.assertEqual(result["ultimate_time_ms"], 1000)
        result = edge.temporary({"time_ms": 12999, "target": {"character_net_guid": 300}})
        self.assertEqual(result["ultimate_rows"], [1, 2])
        self.assertIsNone(result["ultimate_time_ms"])
        tie = Events([round_start(0, 0), ultimate(1000, 300)])
        result = tie.temporary({"time_ms": 1000, "target": {"character_net_guid": 300}})
        self.assertEqual(result["ultimate_rows"], [1])
        self.assertEqual(result["ultimate_time_ms"], 1000)

    def test_malformed_call_and_identity_fail_closed(self):
        for change in ({"time_ms": None}, {"time_ms": "20000"}, {"time_ms": False},
                       {"target": None}, {"target": {}}, {"target": {"character_net_guid": 0}},
                       {"target": {"character_net_guid": True}}):
            with self.subTest(change=change), self.assertRaises(WireError):
                self.events.temporary(self.call(**change))
        with self.assertRaises(WireError):
            self.events.temporary([])

    def test_out_of_order_and_tied_rows_keep_physical_order(self):
        events = Events([
            round_start(0, 0),
            ultimate(9000, 300), ultimate(10000, 300), ultimate(9000, 300),
            ultimate(9000, 20),
            death(10010, 80, 300), death(9990, 80, 300),
        ])
        result = events.temporary({"time_ms": 10000, "target": {"character_net_guid": 300}})
        self.assertEqual(result["ultimate_rows"], [1, 2, 3])
        self.assertIsNone(result["ultimate_time_ms"])
        self.assertEqual(result["death_rows"], [5, 6])
        self.assertEqual(result["other_actor_ultimate_rows"], [4])
        self.assertEqual(result["out_of_round_ultimate_rows"], [])


if __name__ == "__main__":
    unittest.main()
