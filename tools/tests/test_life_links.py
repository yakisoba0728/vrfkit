"""Separate reset observations, resurrection witnesses and down-message pairs."""
from __future__ import annotations

import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
import life_links as links
from life_calls import RAISE
from life_history import Index
from temporary_deaths import DIRECT, POINT
from test_life_history import inv, reset


class Markers:
    def at(self, ms):
        return {"round": 2, "round_age_ms": ms-90}

    def resurrection(self, call):
        return {"caster_kills_agree": True, "target_kills_agree": False}

    def temporary(self, call):
        return dict(ultimate_time_ms=call["clock"], ultimate_rows=[6, 7])


def raise_call(i=15, t=120, p=11, who=80):
    return dict(reset(i, t, p, who), function=RAISE, caster={"player_state_net_guid": 10},
                target=dict(character_net_guid=who, player_state_net_guid=140))


def down(i=25, t=150, p=15, who=80, clock=100, hit=True):
    return dict(reset(i, t, p, who), function=POINT if hit else DIRECT,
                target=dict(character_net_guid=who, player_state_net_guid=140, character_path="player"),
                dealer=dict(player_state_net_guid=10) if hit else None, clock=clock)


def connect(records, writes=(), reports=(), invalid=None):
    start = [x for x in records if x["function"] == "MulticastResetForRespawn"]
    index = Index(start, writes, invalid_from=invalid)
    return links.Links(records, writes, reports, index, Markers())


class LinkTests(unittest.TestCase):
    def test_all_sources_remain_independent(self):
        a, b = reset(10, 120, 8), raise_call()
        report = dict(resurrector_row_ordinal=53, first_row_ordinal=42, time_ms=120, packet_id=20, status="decoded",
                      round_number=2, reporter={"player_state_net_guid": 140}, resurrector_player_state_net_guid=10)
        history = [inv(5, 80, 6, 0), inv(21, 120, 13, 1), inv(25, 120, 15, 1, who=300)]
        connect([a, b], history, [report])
        self.assertEqual(a["inventory_rows"], [21])
        self.assertEqual(a["revive_rows"], [15])
        self.assertEqual(a["new_reset_count"], 1)
        self.assertEqual(b["inventory_rows"], [21])
        self.assertEqual(b["reset_rows"], [10])
        self.assertEqual(b["report_rows"], [53])
        self.assertEqual(b["life"]["reset_count"], 1)
        self.assertFalse(b["events"]["target_kills_agree"])

    def test_no_implicit_fill_or_backward_match(self):
        for b in (raise_call(t=121), raise_call(who=300), raise_call(p=8)):
            a = reset(10, 120, 8)
            connect([a, b])
            self.assertEqual(b["reset_rows"], [])
            self.assertEqual(a["revive_rows"], [])
        a = reset(10, 120, 8)
        connect([a], [inv(5, 120, 7, 0), inv(15, 120, 8, 1), inv(22, 121, 12, 2)], invalid=5)
        self.assertEqual(a["inventory_rows"], [])
        self.assertIsNone(a["new_reset_count"])
        self.assertEqual(a["group_size"], 1)

    def test_do_not_count_followup_or_duplicate_ultimate_as_another_episode(self):
        a, b = down(), down(35, 158, 17, hit=False)
        c = down(40, 158, 17, who=300, hit=False)
        d = down(55, 205, 24, clock=None, hit=False)
        e = down(62, 224, 25, clock=None, hit=False)
        index = connect([a, b, c, d, e])
        index.match(dict(first_row_ordinal=29, status="decoded", temporary_rows=[25]))
        index.match(dict(first_row_ordinal=52, status="decoded", temporary_rows=[25]))
        index.match(dict(first_row_ordinal=57, status="bad", temporary_rows=[35]))
        self.assertEqual(a["damage_rows"], [29, 52])
        self.assertEqual(b["damage_rows"], [])
        entries = list(index.episodes())
        self.assertEqual(len(entries), 4)
        self.assertEqual(entries[0]["ultimate_rows"], [6, 7])
        self.assertEqual(entries[0]["call_rows"], [25, 35])
        self.assertEqual(entries[0]["dealer_rows"], [25])
        self.assertEqual(entries[0]["follow_up_ms"], 8)
        self.assertEqual(entries[1]["call_rows"], [40])
        self.assertIsNone(entries[2]["ultimate_time_ms"])
        self.assertIsNone(entries[3]["ultimate_time_ms"])

    def test_multiple_contacts_keep_all_ordered_rows(self):
        a, b = down(), down(31, 150, 16, hit=False)
        st = connect([a, b])
        pair, = st.episodes()
        self.assertEqual(pair["follow_up_ms"], 0)
        a, b = down(), down(31, 150, 16)
        st = connect([a, b])
        item, = st.episodes()
        self.assertIsNone(item["follow_up_ms"])
        self.assertEqual(item["dealer_rows"], [25, 31])
