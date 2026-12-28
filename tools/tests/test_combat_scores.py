"""Scoreboard writes and event payloads supply separate, fallible witnesses."""
from __future__ import annotations

from collections import Counter
import struct
import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
from test_combat_kills import damage, index
import combat_scores as scores

SPIKE = "DmgType_ObjectiveBombPlantExplosion"
REGISTRY = {115: (SPIKE + "_C", 119), 119: ("/Game/" + SPIKE, None)}


def death(killer=20, target=80, seconds=.5):
    label = "EReplayEventGroup::CharacterDeath"
    text = label.encode() + b"\0"
    raw = struct.pack("<IIIi", 8, killer, target, len(text)) + text + struct.pack("<f", seconds)
    return dict(group="characterDeath", raw_payload=raw, payload_size=len(raw), word0=killer, word1=target,
                payload_tag=8, payload_name=label, payload_seconds=seconds, time1=round(seconds * 1000))


def mark(totals, i=75, tm=100, credit=30, *, blast=True, reported=True, who=200):
    hit = damage(i, tm=tm, credit=credit)
    if not blast:
        hit["parameters"]["DamageType"] = 111
    hit["parameters"]["EventInstigatorPawn"] = 20
    links = {"credit_player_state_net_guid": credit,
             "assists": [{"Assister": who, "reports": [dict(type=14)] if reported else []}]}
    totals.mark(hit, links)


def score(time, i, value):
    return dict(time_ms=time, physical_row_ordinal=i, value=value)


class CounterTests(unittest.TestCase):
    def test_team_rule_separates_damager_credit_and_assist_reports(self):
        totals = scores.Totals(REGISTRY)
        hit = damage(credit=202)
        hit["parameters"]["DamageType"] = 111
        totals.mark(hit, {"credit_player_state_net_guid": 202, "damager_opposes_victim": True,
                          "assists": [{"Assister": 200, "opposes_victim": True, "reports": []},
                                      {"Assister": 202, "opposes_victim": False, "reports": [{}]}]})
        records = {(r["player_state_net_guid"], r["counter"]): r for r in totals.compare({})}
        for key, expected in (((30, "AggregateKills"), (0, 1)), ((202, "AggregateKills"), (1, 0)),
                              ((200, "AggregateAssists"), (0, 1)), ((202, "AggregateAssists"), (1, 0))):
            with self.subTest(key=key):
                record = records[key]
                self.assertEqual((record["candidate_total"], record["side_total"]), expected)
                self.assertIsNone(record["side_agrees"])
                self.assertIsNone(record["score"])

    def test_self_blast_unbound_blast_and_null_type_have_no_death_credit(self):
        totals = scores.Totals(REGISTRY)
        for i, source, kind in ((10, 90, 115), (50, 0, 115), (90, 30, 0), (130, 90, 111)):
            hit = damage(i, killer=source, credit=source)
            hit["parameters"]["DamageType"] = kind
            totals.mark(hit, {"credit_player_state_net_guid": source, "assists": [],
                              "damager_opposes_victim": source == 30})
        writes = {(90, "AggregateDeaths", 180): [score(180, 190, 1)]}
        rows = list(totals.compare(writes))
        deaths, = [x for x in rows if x["counter"] == "AggregateDeaths"]
        self.assertEqual((deaths["raw_total"], deaths["candidate_total"], deaths["side_total"]), (4, 3, 1))
        self.assertTrue(deaths["side_agrees"])
        self.assertEqual(deaths["side_row_ordinals"], [130])
        self.assertFalse(any(r["side_total"] for r in rows if r["counter"] == "AggregateKills"))

    def test_only_complete_calls_precede_a_write_and_unknown_sides_remain_unknown(self):
        totals = scores.Totals(REGISTRY)
        for first, opposes in ((10, True), (60, False), (110, None), (160, True)):
            totals.mark(damage(first), {"credit_player_state_net_guid": 30, "assists": [],
                                        "damager_opposes_victim": opposes})
        writes = {(30, "AggregateKills", 100): [score(100, 42, 0), score(100, 93, 1), score(100, 145, 1)],
                  (30, "AggregateKills", 900): [score(900, 200, 2)]}
        rows = [r for r in totals.compare(writes) if r["counter"] == "AggregateKills"]
        self.assertEqual([r["side_total"] for r in rows], [0, 1, None, None])
        self.assertEqual([r["side_agrees"] for r in rows], [True, True, None, None])
        self.assertEqual([r["side_row_ordinals"] for r in rows], [[], [10], [], [160]])
        self.assertEqual(rows[2]["side_unknown_row_ordinals"], [110])
        self.assertEqual(rows[3]["side_unknown_total"], 1)
        self.assertEqual(rows[3]["side_delay_ms"], [800])
        self.assertEqual([r["score_delta"] for r in rows], [None, 1, 0, 1])
        self.assertEqual([r["side_delta"] for r in rows], [None, 1, None, 1])
        self.assertEqual([r["side_delta_agrees"] for r in rows], [None, True, None, True])

    def test_successive_writes_are_independent_of_the_initial_balance(self):
        totals = scores.Totals(REGISTRY)
        totals.mark(damage(), {"credit_player_state_net_guid": 30, "assists": [],
                               "damager_opposes_victim": True})
        writes = {(30, "AggregateKills", 100): [score(100, 35, 8), score(100, 96, 9), score(100, 106, 10)]}
        rows = [r for r in totals.compare(writes) if r["counter"] == "AggregateKills"]
        self.assertEqual([r["side_agrees"] for r in rows], [False] * 3)
        self.assertEqual([r["side_delta_agrees"] for r in rows], [None, True, False])
        self.assertEqual([r["side_delta"] for r in rows], [None, 1, 0])

    def test_all_body_deaths_and_distinct_killer_hypothesis(self):
        s = scores.Totals(REGISTRY)
        mark(s, credit=90)
        mark(s, i=110, tm=180, credit=90, blast=False, reported=False)
        mark(s, i=160, tm=220, credit=30, blast=False)
        writes = {(90, "AggregateDeaths", 250): [score(250, 290, 2)],
                  (30, "AggregateKills", 220): [score(220, 199, 1)],
                  (200, "AggregateAssists", 220): [score(220, 201, 2)]}
        records = {(r["player_state_net_guid"], r["counter"]): r for r in s.compare(writes)}
        self.assertEqual(len(records), 4)
        deaths = records[90, "AggregateDeaths"]
        self.assertEqual(deaths["score"], 2)
        self.assertEqual(deaths["raw_total"], 3)
        self.assertFalse(deaths["raw_agrees"])
        self.assertTrue(deaths["candidate_agrees"])
        self.assertEqual(deaths["candidate_total"], 2)
        self.assertEqual(deaths["candidate_row_ordinals"], [110, 160])
        self.assertEqual(deaths["other_row_ordinals"], [75])
        self.assertEqual(deaths["delay_ms"], [70, 30])
        self.assertEqual(records[90, "AggregateKills"]["other_row_ordinals"], [75, 110])
        self.assertEqual(records[30, "AggregateKills"]["candidate_row_ordinals"], [160])
        assists = records[200, "AggregateAssists"]
        self.assertEqual(assists["candidate_row_ordinals"], [75, 160])
        self.assertEqual(assists["other_row_ordinals"], [110])
        self.assertEqual(assists["delay_ms"], [120, 0])

    def test_untrusted_class_name_and_missing_writes_cannot_hide_candidates(self):
        for reg in ({}, {**REGISTRY, 119: ("/Game/Other", None)}, {**REGISTRY, 119: ("/Other/" + SPIKE, None)},
                    {**REGISTRY, 119: ("/Game/" + SPIKE, 121)}):
            s = scores.Totals(reg)
            mark(s, credit=90)
            deaths, = [x for x in s.compare({}) if x["counter"] == "AggregateDeaths"]
            self.assertEqual(deaths["candidate_total"], 1)
            self.assertIsNone(deaths["score"])
            self.assertIsNone(deaths["candidate_agrees"])
            self.assertIsNone(deaths["raw_agrees"])
            self.assertEqual(deaths["delay_ms"], [])
        named = scores.Totals({**REGISTRY, 119: ("/Game/GameModes/Bomb/" + SPIKE, None)})
        mark(named, credit=90)
        deaths, = [x for x in named.compare({}) if x["counter"] == "AggregateDeaths"]
        self.assertEqual(deaths["candidate_total"], 0)
        mark(named, i=130, tm=200, credit=30)
        deaths, = [x for x in named.compare({}) if x["counter"] == "AggregateDeaths"]
        self.assertEqual(deaths["candidate_row_ordinals"], [130])

    def test_multiple_hits_delay_and_rows_after_last_write(self):
        s = scores.Totals(REGISTRY)
        for i in (70, 150, 210):
            mark(s, i=i)
        src = {(30, "AggregateKills", 100): [score(100, 110, 1), score(100, 190, 3)]}
        a, b, c = [r for r in s.compare(src) if r["counter"] == "AggregateKills"]
        self.assertTrue(a["raw_agrees"])
        self.assertEqual((a["raw_total"], b["raw_total"], c["raw_total"]), (1, 2, 3))
        self.assertEqual((a["score"], b["score"], c["score"]), (1, 3, None))
        self.assertEqual(b["previous_score_row_ordinal"], 110)
        self.assertFalse(b["candidate_agrees"])
        self.assertIsNone(c["candidate_agrees"])
        self.assertEqual(c["candidate_row_ordinals"], [210])
        self.assertEqual(c["previous_score_row_ordinal"], 190)
        self.assertEqual(a["candidate_row_ordinals"], [70])

    def test_filter_nonfatal_and_unresolved_bodies(self):
        s = scores.Totals(REGISTRY)
        for hit in (damage(target=None), damage(fatal=False)):
            s.mark(hit, {})
        self.assertFalse(list(s.compare({})))
        only, = s.compare({(30, "AggregateKills", 100): [score(100, 199, 1)]})
        self.assertFalse(only["candidate_agrees"])
        self.assertEqual(only["candidate_total"], 0)


class EventTests(unittest.TestCase):
    @staticmethod
    def lethal(i, *, time=508, pawn=80, instigator=20, source=30, kind=115):
        hit = damage(i, tm=time, killer=source)
        hit.update(actor_net_guid=pawn, packet_id=16)
        hit["parameters"].update(EventInstigatorPawn=instigator, DamageType=kind)
        return hit

    def test_event_instigator_is_independent_of_credit_and_damage_source(self):
        events, counts = scores.Deaths(), Counter()
        events.add(1, death(killer=80))
        events.add(2, death(killer=0, target=82))
        events.add(3, death(killer=20, target=84))
        calls = [self.lethal(50, instigator=80), self.lethal(90, pawn=82, instigator=0),
                 self.lethal(130, pawn=84, instigator=80)]
        links = events.match(calls, index(), counts)
        self.assertTrue(links[50]["death_events"][0]["instigator_agrees"])
        self.assertFalse(links[50]["instigator_state_matches_damager"])
        self.assertEqual(links[50]["instigator_player_state_net_guid"], 90)
        self.assertIsNone(links[90]["instigator_state_matches_damager"])
        self.assertFalse(links[130]["death_events"][0]["instigator_agrees"])
        self.assertTrue(links[130]["instigator_state_matches_damager"])
        self.assertEqual(counts["unique_event_matches"], 3)
        for key in ("null_instigator", "same_pawn", "instigator_state_disagrees", "instigator_disagrees"):
            self.assertEqual(counts[key], 1, key)

    def test_full_candidate_sets_expose_reuse_and_an_unused_event(self):
        events, counts = scores.Deaths(), Counter()
        events.add(1, death())
        events.add(2, death(seconds=.53125))
        events.add(3, death(target=82))
        calls = [self.lethal(60), self.lethal(100, time=536), self.lethal(140, pawn=86),
                 self.lethal(180, pawn=82, kind=0)]
        links = events.match(calls, index(), counts)
        self.assertEqual([r["death_event_status"] for r in links.values()],
                         ["shared", "ambiguous", "missing", "ineligible"])
        self.assertEqual(counts["death_eligible"], 3)
        self.assertEqual(counts["unique_event_matches"], 0)
        for key in ("no_time_candidate", "multiple_time_candidates", "event_reused", "event_unused"):
            self.assertEqual(counts[key], 1, key)

    def test_only_time_and_victim_match_then_compare_instigator(self):
        events = scores.Deaths()
        for i, row in enumerate((death(), death(killer=92), death(target=82), death(seconds=2.5))):
            self.assertEqual(events.add(i, row)["status"], "decoded")
        hit = damage(tm=508)
        hit["parameters"]["EventInstigatorPawn"] = 20
        links = events.for_hit(hit)
        self.assertEqual([e["event_row_ordinal"] for e in links["death_events"]], [0, 1])
        self.assertEqual([e["instigator_agrees"] for e in links["death_events"]], [True, False])
        self.assertEqual(links["death_events"][0]["lag_ms"], 8)
        self.assertEqual([e["event_row_ordinal"] for e in links["plus_2s_death_events"]], [3])
        for when in (499, 551):
            self.assertFalse(events.for_hit(hit | {"time_ms": when})["death_events"])
        self.assertEqual(len(events.for_hit(hit | {"time_ms": 550})["death_events"]), 2)
        hit["parameters"]["bDamageKilledTarget"] = False
        self.assertFalse(events.for_hit(hit)["death_events"])

    def test_malformed_event_stays_visible_and_cannot_match(self):
        events = scores.Deaths()
        for changes in ({"word1": 2}, {"group": "other"}, {"raw_payload": b"\1\2"}, {"payload_seconds": .625}):
            row = death() | changes
            rejected = events.add(0, row)
            self.assertNotEqual(rejected["status"], "decoded")
            self.assertEqual(rejected["raw_payload_hex"], row["raw_payload"].hex())
        self.assertFalse(events.for_hit(damage(tm=510))["death_events"])

    def test_nonbinary_raw_payload_is_controlled_and_binary_length_stays_visible(self):
        events = scores.Deaths()
        for raw in (None, b"\1\2"):
            rejected = events.add(0, death() | {"raw_payload": raw})
            self.assertEqual(rejected["status"], "payload_size")
            self.assertEqual(rejected["raw_payload_hex"], raw.hex() if raw is not None else None)
        for raw in ("x", 1):
            with self.subTest(raw=raw), self.assertRaises(ValueError):
                events.add(0, death() | {"raw_payload": raw})
