"""Synthetic tests for the counts-only connection event comparison."""
from __future__ import annotations

import struct
import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
from connection_events import KEYS, summarize
from wire_bits import WireError

ROUND_GROUP = "roundStarted"
SWITCH_GROUP = "switchTeams"
ROUND_NAME = "EReplayEventGroup::RoundStart"
SWITCH_NAME = "EReplayEventGroup::SwitchTeams"
PLAYERS = (2, 4, 6)


def payload(tag, word0, name, seconds, *, terminator=b"\0"):
    text = name.encode("ascii") + terminator
    return struct.pack("<IIi", tag, word0, len(text)) + text + struct.pack("<f", seconds)


def event(group=ROUND_GROUP, time=1000, word0=0):
    tag = 2 if group == ROUND_GROUP else 3
    name = ROUND_NAME if group == ROUND_GROUP else SWITCH_NAME
    seconds = struct.unpack("<f", struct.pack("<f", time / 1000.0))[0]
    raw = payload(tag, word0, name, seconds)
    return dict(group=group, word0=word0, word1=None, time1=time,
                payload_size=len(raw), payload_name=name, payload_tag=tag,
                raw_payload=raw, payload_seconds=seconds)


def call(**overrides):
    args = dict(events=[], players=PLAYERS, first_full_ms=None, clears=[],
                flags={"owner": [], "base": []})
    args.update(overrides)
    return summarize(**args)


class SummaryTests(unittest.TestCase):
    def test_output_has_exact_flat_integer_keys(self):
        result = call()
        self.assertEqual(set(result), set(KEYS))
        self.assertEqual(len(result), 14)
        self.assertTrue(all(type(value) is int for value in result.values()))
        self.assertTrue(all(value == 0 for value in result.values()))

    def test_switch_and_full_boundaries(self):
        switch = [event(SWITCH_GROUP, 1000)]
        expected = {None: (0, 0, 0), 999: (1, 0, 0), 1000: (1, 1, 0),
                    2000: (1, 1, 0), 2001: (1, 0, 0), 2999: (1, 0, 0),
                    3000: (1, 0, 1), 4000: (1, 0, 1), 4001: (1, 0, 0)}
        for full, (present, after, shifted) in expected.items():
            with self.subTest(full=full):
                result = call(events=switch, first_full_ms=full)
                self.assertEqual(result["switched"], 1)
                self.assertEqual(result["full"], present)
                self.assertEqual(result["full_after_switch"], after)
                self.assertEqual(result["full_after_shifted_switch"], shifted)
        result = call(events=[], first_full_ms=1000)
        self.assertEqual((result["switched"], result["full"],
                          result["full_after_switch"],
                          result["full_after_shifted_switch"]), (0, 1, 0, 0))

    def test_switch_at_zero_and_earliest_of_repeated_switches(self):
        result = call(events=[event(SWITCH_GROUP, 0)], first_full_ms=0)
        self.assertEqual(result["switched"], 1)
        self.assertEqual((result["full_after_switch"],
                          result["full_after_shifted_switch"]), (1, 0))
        repeated = [event(SWITCH_GROUP, 5000), event(SWITCH_GROUP, 1000),
                    event(SWITCH_GROUP, 3000), event(SWITCH_GROUP, 1000)]
        result = call(events=repeated, first_full_ms=2000)
        self.assertEqual(result["switched"], 1)
        self.assertEqual(result["full_after_switch"], 1)
        self.assertEqual(result["full_after_shifted_switch"], 0)

    def test_round_clear_exact_edges_use_most_recent_start(self):
        rounds = [event(ROUND_GROUP, 1000, 0), event(ROUND_GROUP, 2000, 1)]
        cases = [(999, 0), (1000, 1), (1500, 1), (1501, 0), (1800, 0),
                 (2000, 1), (2500, 1), (2501, 0), (2600, 0)]
        for time_ms, expected in cases:
            with self.subTest(time_ms=time_ms):
                result = call(events=rounds, clears=[(time_ms, 2)])
                self.assertEqual(result["clears"], 1)
                self.assertEqual(result["clears_after_round"], expected)

    def test_no_round_evidence_is_allowed(self):
        result = call(events=[], clears=[(0, 2), (1000, 2)])
        self.assertEqual(result["clears"], 2)
        self.assertEqual(result["clears_after_round"], 0)
        result = call(events=[{"group": "characterDeath"},
                              {"payload_name": "Other", "payload_tag": 8}],
                      clears=[(1000, 2)])
        self.assertEqual(result["clears_after_round"], 0)

    def test_duplicate_clears_are_counted(self):
        rounds = [event(ROUND_GROUP, 1000, 0)]
        clears = [(1000, 2), (1000, 2), (1600, 4)]
        result = call(events=rounds, clears=clears)
        self.assertEqual(result["clears"], 3)
        self.assertEqual(result["clears_after_round"], 2)

    def test_recent_and_earlier_flag_window_edges(self):
        clear = [(100000, 2)]
        for time_ms, recent, earlier in [
            (100001, 0, 0), (100000, 1, 0), (70001, 1, 0), (70000, 1, 1),
            (69999, 0, 1), (40000, 0, 1), (39999, 0, 0), (0, 0, 0),
        ]:
            with self.subTest(time_ms=time_ms):
                result = call(clears=clear,
                              flags={"owner": [(time_ms, 2)], "base": []})
                self.assertEqual(result["owner_recent"], recent)
                self.assertEqual(result["owner_earlier"], earlier)
                result = call(clears=clear,
                              flags={"owner": [], "base": [(time_ms, 2)]})
                self.assertEqual(result["base_recent"], recent)
                self.assertEqual(result["base_earlier"], earlier)

    def test_unsorted_duplicate_flag_times_keep_inclusive_windows_and_order(self):
        flags = {"owner": [(100400, 2), (40000, 2), (100000, 2),
                           (70000, 2), (100000, 2)],
                 "base": [(100400, 2)]}
        original = {"owner": list(flags["owner"]), "base": list(flags["base"])}
        cases = [(39999, 0, 0, 0), (40000, 1, 0, 0), (70000, 1, 1, 0),
                 (100000, 1, 1, 0), (100400, 1, 1, 1), (130000, 1, 1, 1),
                 (140000, 0, 1, 0)]
        for time_ms, owner_recent, owner_earlier, base_recent in cases:
            with self.subTest(time_ms=time_ms):
                result = call(clears=[(time_ms, 2)], flags=flags)
                self.assertEqual((result["owner_recent"], result["owner_earlier"],
                                  result["base_recent"]),
                                 (owner_recent, owner_earlier, base_recent))
        self.assertEqual(flags, original)

    def test_flag_matching_is_per_player_and_requires_both_for_both_recent(self):
        clear = [(100000, 2)]
        both = {"owner": [(90000, 2)], "base": [(95000, 2)]}
        result = call(clears=clear, flags=both)
        self.assertEqual((result["owner_recent"], result["base_recent"],
                          result["both_recent"]), (1, 1, 1))
        other = {"owner": [(90000, 2)], "base": [(95000, 4)]}
        result = call(clears=clear, flags=other)
        self.assertEqual((result["owner_recent"], result["base_recent"],
                          result["both_recent"]), (1, 0, 0))
        only_owner = {"owner": [(90000, 2)], "base": []}
        result = call(clears=clear, flags=only_owner)
        self.assertEqual((result["owner_recent"], result["base_recent"],
                          result["both_recent"]), (1, 0, 0))
        repeated = {"owner": [(90000, 2), (90000, 2)], "base": [(95000, 2)]}
        result = call(clears=clear, flags=repeated)
        self.assertEqual(result["both_recent"], 1)
        duplicated = call(clears=[(100000, 2), (100000, 2)], flags=both)
        self.assertEqual((duplicated["clears"], duplicated["both_recent"],
                          duplicated["owner_recent"]), (2, 2, 2))

    def test_rotated_uses_next_manifest_player_and_skips_singleton(self):
        clear = [(100000, 2)]
        flags = {"owner": [(95000, 4)], "base": [(99000, 4)]}
        result = call(clears=clear, flags=flags)
        self.assertEqual((result["owner_rotated"], result["base_rotated"]), (1, 1))
        same = {"owner": [(95000, 2)], "base": [(99000, 2)]}
        result = call(clears=clear, flags=same)
        self.assertEqual((result["owner_rotated"], result["base_rotated"]), (0, 0))
        wrap = call(clears=[(100000, 6)],
                    flags={"owner": [(95000, 2)], "base": []})
        self.assertEqual(wrap["owner_rotated"], 1)
        earlier = call(clears=clear,
                       flags={"owner": [(69999, 4)], "base": []})
        self.assertEqual(earlier["owner_rotated"], 0)
        singleton = call(players=(2,), clears=[(100000, 2)],
                         flags={"owner": [(95000, 2)], "base": [(95000, 2)]})
        self.assertEqual((singleton["owner_recent"], singleton["base_recent"],
                          singleton["owner_rotated"],
                          singleton["base_rotated"]), (1, 1, 0, 0))

    def test_both_in_round_requires_both_recent_and_round_window(self):
        round_row = [event(ROUND_GROUP, 100000, 0)]
        both = {"owner": [(100400, 2)], "base": [(100400, 2)]}
        result = call(events=round_row, clears=[(100400, 2)], flags=both)
        self.assertEqual((result["both_recent"], result["clears_after_round"],
                          result["both_in_round"]), (1, 1, 1))
        result = call(events=round_row, clears=[(100400, 2)],
                      flags={"owner": [(100400, 2)], "base": []})
        self.assertEqual((result["both_recent"], result["clears_after_round"],
                          result["both_in_round"]), (0, 1, 0))
        result = call(events=round_row, clears=[(100501, 2)], flags=both)
        self.assertEqual((result["both_recent"], result["clears_after_round"],
                          result["both_in_round"]), (1, 0, 0))
        outside = {"owner": [(70399, 2)], "base": [(70399, 2)]}
        result = call(events=round_row, clears=[(100400, 2)], flags=outside)
        self.assertEqual((result["both_recent"], result["clears_after_round"],
                          result["both_in_round"]), (0, 1, 0))

    def test_missing_sources_are_allowed(self):
        result = call(events=[], clears=[(100000, 2)],
                      flags={"owner": [], "base": [(95000, 2)]})
        self.assertEqual((result["owner_recent"], result["base_recent"],
                          result["both_recent"]), (0, 1, 0))
        result = call(events=[], clears=[(100000, 2)],
                      flags={"owner": [(95000, 2)], "base": []})
        self.assertEqual((result["owner_recent"], result["base_recent"],
                          result["both_recent"]), (1, 0, 0))
        result = call(events=[event(SWITCH_GROUP, 1000)], clears=[],
                      first_full_ms=1000)
        self.assertEqual((result["clears"], result["owner_recent"],
                          result["full_after_switch"]), (0, 0, 1))

    def test_events_accept_generator_and_ignore_unrelated_rows(self):
        rows = [{"group": "characterDeath", "payload_tag": 8, "raw_payload": None},
                event(SWITCH_GROUP, 1000),
                {"payload_name": "Other", "payload_tag": 9}]
        result = call(events=iter(rows), first_full_ms=1000)
        self.assertEqual((result["switched"], result["full_after_switch"]), (1, 1))

    def test_invalid_players(self):
        for players in [[2], (2, 2), (0,), (-2,), (1,), (2, 4.0), (2, True),
                        (2, "4"), (2, None), None]:
            with self.subTest(players=players), self.assertRaises(WireError):
                call(players=players)

    def test_invalid_first_full(self):
        for full in [True, False, -1, 1.0, "1", [], ()]:
            with self.subTest(full=full), self.assertRaises(WireError):
                call(first_full_ms=full)
        self.assertEqual(call(first_full_ms=0)["full"], 1)

    def test_invalid_clears(self):
        bad = [((100, 2),), [[100, 2]], [(100, 2, 3)], ["x"], [None],
               [(True, 2)], [(-1, 2)], [(1.0, 2)], [("1", 2)], [(None, 2)],
               [(100, 3)], [(100, 8)], [(100, 0)], [(100, -2)],
               [(100, True)], [(100, "2")], None]
        for clears in bad:
            with self.subTest(clears=clears), self.assertRaises(WireError):
                call(clears=clears)

    def test_invalid_flags(self):
        bad = [None, [], {"owner": []}, {"base": []},
               {"owner": [], "base": [], "other": []},
               {1: [], "base": []},
               {"owner": (), "base": []}, {"owner": None, "base": []},
               {"owner": [(100, 2, 3)], "base": []},
               {"owner": [], "base": [(True, 2)]},
               {"owner": [], "base": [(-1, 2)]},
               {"owner": [], "base": [(100, 8)]},
               {"owner": [], "base": [(100, "2")]}]
        for flags in bad:
            with self.subTest(flags=flags), self.assertRaises(WireError):
                call(flags=flags)

    def test_invalid_events_container_and_rows(self):
        for events in [None, 5, object(), [None], [1], ["row"], ["abc"]]:
            with self.subTest(events=events), self.assertRaises(WireError):
                call(events=events)

    def test_event_group_name_tag_mismatches(self):
        base = event(ROUND_GROUP)
        variants = [
            dict(base, group=SWITCH_GROUP),
            dict(base, payload_name=SWITCH_NAME),
            dict(base, payload_tag=3),
            dict(base, group="other"),
            dict(base, payload_name="other"),
            dict(base, payload_tag=9),
            dict(base, payload_tag=True),
            dict(base, payload_tag=2.0),
            dict(base, group=None, payload_name=None, payload_tag=2),
            dict(base, group=None, payload_tag=None, payload_name=ROUND_NAME),
            dict(base, payload_name=None, payload_tag=None),
            dict(event(SWITCH_GROUP), group=ROUND_GROUP),
            dict(event(SWITCH_GROUP), payload_name=ROUND_NAME),
            dict(event(SWITCH_GROUP), payload_tag=2),
        ]
        for row in variants:
            with self.subTest(row=row), self.assertRaises(WireError):
                call(events=[row])

    def test_event_payload_and_coordinate_failures(self):
        base = event(ROUND_GROUP, 1000, 0)
        variants = [
            dict(base, word0=1),
            dict(base, word0=True),
            dict(base, word0=-1),
            dict(base, word1=0),
            dict(base, payload_tag=9),
            dict(base, payload_name="Wrong"),
            dict(base, payload_size=len(base["raw_payload"]) + 1),
            dict(base, payload_size=float(len(base["raw_payload"]))),
            dict(base, raw_payload=bytearray(base["raw_payload"])),
            dict(base, raw_payload=None),
            dict(base, raw_payload="x", payload_size=1),
            dict(base, raw_payload=5, payload_size=5),
            dict(base, raw_payload=base["raw_payload"][:-1]),
            dict(base, payload_seconds=2.0),
            dict(base, payload_seconds=True),
            dict(base, time1=1002),
            dict(base, time1=None),
            dict(base, time1=-1),
            dict(base, time1=True),
            dict(base, time1=1.0),
            dict(base, time1="1000"),
        ]
        raw = payload(3, 0, ROUND_NAME, base["payload_seconds"])
        variants.append(dict(base, raw_payload=raw, payload_size=len(raw)))
        raw = payload(2, 0, "Wrong", base["payload_seconds"])
        variants.append(dict(base, raw_payload=raw, payload_size=len(raw)))
        raw = payload(2, 0, ROUND_NAME, base["payload_seconds"], terminator=b"x")
        variants.append(dict(base, raw_payload=raw, payload_size=len(raw)))
        for row in variants:
            with self.subTest(row=row), self.assertRaises(WireError):
                call(events=[row])

    def test_round_number_and_time_order_are_enforced(self):
        bad = [
            [event(ROUND_GROUP, 1000, 1)],
            [event(ROUND_GROUP, 1000, 0), event(ROUND_GROUP, 2000, 2)],
            [event(ROUND_GROUP, 1000, 0), event(ROUND_GROUP, 2000, 0)],
            [event(ROUND_GROUP, 1000, 0), event(ROUND_GROUP, 1000, 1)],
            [event(ROUND_GROUP, 2000, 0), event(ROUND_GROUP, 1000, 1)],
            [event(ROUND_GROUP, 1000, 1), event(ROUND_GROUP, 2000, 0)],
        ]
        for events in bad:
            with self.subTest(events=events), self.assertRaises(WireError):
                call(events=events)
        good = [event(ROUND_GROUP, 1000, 0), event(ROUND_GROUP, 2000, 1)]
        result = call(events=good, clears=[(2000, 2)])
        self.assertEqual(result["clears_after_round"], 1)

    def test_switch_word_is_validated_but_not_numbered(self):
        base = event(SWITCH_GROUP, 1000, 7)
        self.assertEqual(call(events=[base], first_full_ms=1000)["switched"], 1)
        raw = payload(2, 7, SWITCH_NAME, base["payload_seconds"])
        bad = dict(base, raw_payload=raw, payload_size=len(raw))
        with self.assertRaises(WireError):
            call(events=[bad])


if __name__ == "__main__":
    unittest.main()
