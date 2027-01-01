"""Synthetic tactical evidence. No replay files or external packages."""

import json
import unittest
from copy import deepcopy
from itertools import permutations
from math import isclose

from vrfkit_tools import analytics
from vrfkit_tools.analytics.tactics import (
    analyze_contact_latency,
    analyze_crossfires,
    analyze_economy_impact,
    analyze_map_control,
    analyze_match_tactics,
    analyze_spike_baits,
    analyze_utility_assists,
    classify_round_strategies,
)


def event(kind, t, a=None, b=None, **data):
    return dict(kind=kind, time_ms=t, actor=a, target=b, **data)


def round_data(**data):
    return {
        "round_number": 0,
        "live_start_ms": 0,
        "live_end_ms": 90000,
        "attacker_team": 0,
        "winning_team": 1,
        **data,
    }


def match(*events, **meta):
    return {
        "players": [{"id": i, "team": int(i > 5)} for i in range(1, 11)],
        "rounds": [round_data(**meta)],
        "events": list(events),
    }


def pose(t, a, end=None, **data):
    return event("MovementTick", t, a, end_ms=end, **data)


def attack(*events, **meta):
    return classify_round_strategies(match(*events, **meta))["rounds"][0]


class InputTests(unittest.TestCase):
    def test_tactics_is_a_public_analytics_module(self):
        self.assertIn("tactics", analytics.__all__)
        functions = (
            analyze_contact_latency, analyze_crossfires, analyze_economy_impact, analyze_map_control,
            analyze_match_tactics, analyze_spike_baits, analyze_utility_assists, classify_round_strategies,
        )
        self.assertEqual(analytics.tactics.__all__, [fn.__name__ for fn in functions])
        for fn in functions:
            self.assertIs(getattr(analytics.tactics, fn.__name__), fn)

    def test_empty_and_unknown(self):
        empty = analyze_match_tactics({})
        self.assertEqual(empty["round_strategies"]["rounds"], [])
        self.assertIsNone(empty["crossfires"]["kill_rate"])
        self.assertFalse(empty["utility_assists"]["turns"])
        bare = analyze_match_tactics({"rounds": [{}]})
        self.assertEqual(bare["round_strategies"]["rounds"][0]["strategy"], "unknown")
        self.assertIsNone(bare["round_strategies"]["rounds"][0]["round"])
        self.assertEqual(bare["map_control"]["rounds"][0]["samples"], [])
        self.assertEqual(bare, json.loads(json.dumps(bare, allow_nan=False)))

    def test_closed_projection_and_repeatability(self):
        marker = "UNTRUSTED_MARKER"
        data = match(
            event("snapshot", 0, marker, 6),
            event("shot", 20, marker, 6),
            event("shot", 35, 2, 6),
            event("kill", 70, marker, 6, weapon=marker),
            event("status", 2, 2, 6, type="reveal", effect_id=marker, end_ms=100),
            pose(0, marker, 500, cell=marker, lane=marker),
            live_end_ms=500,
        )
        data["players"][0].update(id=marker, name=marker)
        data.update(source=marker, path=marker, metadata={"id": marker})
        before = deepcopy(data)
        result = analyze_match_tactics(data)
        self.assertEqual(data, before)
        self.assertNotIn(marker, json.dumps(result, allow_nan=False))
        self.assertEqual(result["contact_latency"]["responses"], 1)
        self.assertEqual(result, analyze_match_tactics(data))
        data["events"].reverse()
        self.assertEqual(result, analyze_match_tactics(data))

    def test_native_gameplay_and_report(self):
        data = {
            "players": [{"actor_net_guid": n, "team": n} for n in (17, 42)],
            "rounds": [{"round_number": 0, "buy_end_ms": 10, "post_round_ms": 500}],
            "deaths": [
                {
                    "time_ms": 505,
                    "killer": {"player_state_ref": 17},
                    "victim": {"player_state_ref": 42},
                    "round_number": 0,
                }
            ],
        }
        row = analyze_economy_impact(data)["kills"][0]
        self.assertEqual((row["actor"], row["target"], row["category"]), (1, 2, "post_round_exit"))
        del data["deaths"]
        data["contacts"] = [
            {
                "time_ms": 400,
                "killer": 17,
                "damager": 17,
                "victim": 42,
                "death_ms": 505,
                "damage_taken": 100,
                "fatal": True,
            }
        ]
        self.assertEqual(analyze_economy_impact(data)["kills"], [row])

        for numbers in ([1, 2], [1, None], [0, None], [None, None]):
            with self.subTest(numbers=numbers):
                rounds = [
                    dict(round_ordinal=i, round_number=n, open_ms=t, next_open_ms=t + 2000,
                         buy_end_ms=t + 10, post_round_ms=t + 1500)
                    for i, (n, t) in enumerate(zip(numbers, (1000, 3000)))
                ]
                deaths = [
                    dict(time_ms=t, killer=17, victim=42, round_number=n)
                    for t, n in zip((1100, 3100), numbers)
                ]
                result = analyze_match_tactics(dict(players=data["players"], rounds=rounds, deaths=deaths))
                for table in ("round_strategies", "map_control"):
                    self.assertEqual([r["round"] for r in result[table]["rounds"]], numbers)
                self.assertEqual([k["round"] for k in result["economy_impact"]["kills"]], numbers)

        # Neither a missing declaration nor an unknown number is a positional alias.
        data["rounds"] = [dict(round_number=1, open_ms=0, next_open_ms=100),
                          dict(round_number=None, open_ms=100, next_open_ms=200)]
        data["contacts"] = []
        data["deaths"] = [
            dict(time_ms=t, killer=17, victim=42, round_number=n)
            for t, n in ((99, 0), (100, 1), (101, 2), (102, None))
        ]
        (kill,) = analyze_economy_impact(data)["kills"]
        self.assertEqual((kill["time_ms"], kill["round"]), (102, None))

        # Local evidence stays with its physical owner even without clocks.
        data["deaths"] = []
        data["rounds"] = [
            dict(round_ordinal=1, round_number=None, kills=[event("kill", 20, 17, 42)]),
            dict(round_ordinal=0, round_number=7, kills=[event("kill", 10, 17, 42)]),
        ]
        kills = analyze_economy_impact(data)["kills"]
        self.assertEqual([(k["time_ms"], k["round"]) for k in kills], [(10, 7), (20, None)])

    def test_nested_envelopes_and_streams(self):
        data = match(live_end_ms=1000)
        data["rounds"][0]["shots"] = [{"time_ms": 10, "actor": 1, "target": 6}]
        data["rounds"][0]["effects"] = [
            {"kind": "suppress", "actor": 2, "target": 6, "time_ms": 0, "end_ms": 500}
        ]
        data["events"] = iter(
            [
                {
                    "header": {
                        "key": {"time_ms": 300, "packet_id": 1, "sequence": 1},
                        "actor": 1,
                        "target": 6,
                        "round": 0,
                    },
                    "payload": {"Kill": {"weapon": 11}},
                }
            ]
        )
        result = analyze_match_tactics(data)
        self.assertEqual(result["utility_assists"]["assisted_kills"], 1)
        self.assertEqual(result["economy_impact"]["kills"][0]["time_ms"], 300)

    def test_viewer(self):
        data = {
            "format": "vrfview",
            "players": [{"id": 0, "team": 0}, {"id": 1, "team": 1}],
            "rounds": [{"start": 0, "live": 10, "post": 20, "end": 30, "attack": 0}],
            "tracks": [{"p": i, "samples": [10, i * 1000, 0, 0, 0, 0]} for i in range(2)],
            "events": [{"kind": "kill", "t": 15, "p": 0, "target": 1}],
        }
        result = analyze_match_tactics(data)
        self.assertEqual(result["map_control"]["rounds"][0]["samples"][0]["attack_pct"], 50)
        self.assertEqual(result["economy_impact"]["kills"][0]["actor"], 1)

        first = dict(number=1, start=0, live=10, post=100, end=120)
        second = dict(number=2, start=200, live=200, post=300, end=320)
        for rounds in ([first], [first, second]):
            data["rounds"] = rounds
            for t, category in ((99, "open"), (100, "post_round_exit"), (119, "post_round_exit"),
                                (120, None), (125, None), (199, None)):
                with self.subTest(count=len(rounds), time_ms=t):
                    data["events"][0]["t"] = t
                    kills = analyze_economy_impact(data)["kills"]
                    self.assertEqual([(k["round"], k["category"]) for k in kills],
                                     [] if category is None else [(1, category)])

        data["events"][0]["t"] = 200
        self.assertEqual(analyze_economy_impact(data)["kills"][0]["round"], 2)
        data["rounds"] = [dict(first, end=220), second]
        self.assertFalse(analyze_economy_impact(data)["kills"])
        data["rounds"] = [first]
        data["events"][0].update(t=120, round=1)
        self.assertFalse(analyze_economy_impact(data)["kills"])
        data["rounds"] = [second]
        data["events"] = [dict(kind="kill", t=t, p=0, target=1) for t in (199, 200)]
        (kill,) = analyze_economy_impact(data)["kills"]
        self.assertEqual((kill["time_ms"], kill["round"]), (200, 2))

    def test_invalid_options_and_structure(self):
        for f in (analyze_crossfires, analyze_contact_latency, analyze_spike_baits):
            for w in (0, -1, True, 1.5):
                with self.assertRaises(ValueError):
                    f({}, window_ms=w)
        with self.assertRaises(ValueError):
            analyze_map_control({}, sample_ms=0)
        with self.assertRaises(ValueError):
            analyze_map_control(match(pose(0, 1), live_end_ms=2**32 - 1))
        with self.assertRaises(TypeError):
            analyze_match_tactics({"events": ["UNTRUSTED_MARKER"]})
        with self.assertRaises(ValueError):
            analyze_match_tactics({"rounds": [{"round": 1}, {"round": 1}]})
        with self.assertRaises(ValueError):
            analyze_match_tactics({"rounds": [dict(round_ordinal=i, round_number=0) for i in range(2)]})
        with self.assertRaises(ValueError):
            analyze_match_tactics(match(event("round", 1, round_ordinal=1, round_number=0)))
        for rounds in ([{"round_ordinal": 0}, {"round_ordinal": 0}], [{"round_number": []}],
                       [{"start": 10, "end": 10}], [{"open_ms": 101, "next_open_ms": 100}]):
            with self.subTest(rounds=rounds), self.assertRaises(ValueError):
                analyze_match_tactics({"rounds": rounds})


class ContactTests(unittest.TestCase):
    def test_miss_then_fatal(self):
        data = match(
            event("Spotting", 1000, 1, 6, cause="visual", edge="rising"),
            event("LOS", 1020, 1, 6, hidden_ms=500, end_ms=1600),
            event("Shot", 1200, 1, 6, id=1),
            event("Shot", 1350, 1, 6, id=2),
            event("Damage", 1370, 1, 6, id=3, shot_key=2, dealt=40),
            event("Kill", 1380, 1, 6, fatal_damage_key=3),
        )
        (row,) = analyze_contact_latency(data)["episodes"]
        self.assertEqual(row["tier"], "corroborated_los")
        self.assertEqual(row["los_to_shot_ms"], 180)
        self.assertEqual(row["snapshot_to_shot_ms"], 200)
        self.assertEqual(row["first_shot_to_hit_ms"], 170)
        self.assertEqual(row["hit_shot_to_hit_ms"], 20)
        self.assertEqual(row["hit_to_kill_ms"], 10)
        self.assertFalse(row["first_shot_hit"])

    def test_team_and_personal_snapshot(self):
        data = match(
            event("Spotting", 0, None, 6, scope="team", observer_team=0),
            event("snapshot", 0, 1, 6),
            event("shot", 50, 2, 6),
            event("shot", 80, 1, 6),
        )
        rows = {e["tier"]: e for e in analyze_contact_latency(data)["episodes"]}
        self.assertIsNone(rows["team_snapshot"]["actor"])
        self.assertEqual(rows["team_snapshot"]["snapshot_to_shot_ms"], 50)
        self.assertEqual(rows["snapshot"]["snapshot_to_shot_ms"], 80)
        self.assertIsNone(rows["snapshot"]["los_to_shot_ms"])
        delays = analyze_contact_latency(data)["delays"]
        self.assertEqual(delays["snapshot"]["median_ms"], 80)
        self.assertEqual(delays["team_snapshot"]["median_ms"], 50)
        self.assertIsNone(delays["geometric_los"]["median_ms"])

    def test_only_unique_geometry_match_and_uncertainty(self):
        data = match(
            event("snapshot", 0, 1, 6, uncertainty_ms=3),
            event("shot", 150, 1, 6, weapon_epoch=5, uncertainty_ms=5),
            event("damage", 300, 1, 6, weapon_epoch=5, geometry_verified=True, amount=5),
        )
        (row,) = analyze_contact_latency(data)["episodes"]
        self.assertEqual(row["hit_link"], "geometry_proxy")
        self.assertEqual(row["shot_delay_bounds_ms"], [142, 158])
        data["events"].append(event("shot", 160, 1, 6, weapon_epoch=5))
        self.assertIsNone(analyze_contact_latency(data)["episodes"][0]["hit_link"])
        data["events"].append(event("aim_transfer", 100, 1, 7))
        self.assertEqual(analyze_contact_latency(data)["responses"], 0)

    def test_life_gap_round_and_prefire(self):
        anchor = event("snapshot", 200, 1, 6)
        shot = event("shot", 400, 1, 6)
        for cut in ("revive", "gap", "teleport", "pause"):
            result = analyze_contact_latency(match(anchor, event(cut, 300, 6), shot))
            self.assertEqual(result["responses"], 0)
        data = match({**anchor, "target_life": 0}, {**shot, "target_life": 1})
        self.assertEqual(analyze_contact_latency(data)["responses"], 0)
        data = match({**anchor, "round": 0}, {**shot, "round": 1})
        data["rounds"].append(round_data(round_number=1))
        self.assertEqual(analyze_contact_latency(data)["responses"], 0)
        (row,) = analyze_contact_latency(match(anchor, shot, event("shot", 0, 1, 6)))["episodes"]
        self.assertEqual(row["status"], "prefire")
        self.assertEqual(analyze_contact_latency(match(anchor, shot), window_ms=200)["responses"], 0)

    def test_unlinked_evidence_and_header(self):
        key = {"time_ms": 50, "sequence": 2**53 + 1, "packet_id": 0}
        data = match(
            event("Snapshot", 0, 1, 6),
            {"kind": "Shot", "header": {"key": key, "actor": 1, "target": 6}, "payload": {}},
            event("damage", 60, 1, 6, shot_key=key, dealt=5),
            event("kill", 61, 1, 6),
        )
        (row,) = analyze_contact_latency(data)["episodes"]
        self.assertTrue(row["first_shot_hit"])
        self.assertIsNone(row["hit_to_kill_ms"])
        data["events"][2]["shot_key"] = 9
        self.assertIsNone(analyze_contact_latency(data)["episodes"][0]["first_shot_hit"])


class CrossfireTests(unittest.TestCase):
    def test_strict_threshold_and_chain(self):
        for delta, count in ((399, 1), (400, 0), (401, 0)):
            shots = [event("shot", 0, 1, 6), event("shot", delta, 2, 6)]
            for order in permutations(shots):
                self.assertEqual(len(analyze_crossfires(match(*order))["groups"]), count)
        data = match(*(event("shot", i * 300, i + 1, 6) for i in range(3)))
        (group,) = analyze_crossfires(data)["groups"]
        self.assertEqual(group["actors"], [1, 2])
        self.assertEqual(group["tier"], "cofire_proxy")
        self.assertEqual(len(analyze_crossfires(data, window_ms=700)["groups"][0]["actors"]), 3)

    def test_overlap_separation_and_rate(self):
        data = match(
            event("los", 0, 1, 6, end_ms=700, hidden_ms=300),
            event("los", 100, 2, 6, end_ms=700, hidden_ms=350),
            event("shot", 200, 1, 6),
            event("shot", 300, 2, 6),
            pose(300, 1, xyz=[0, 1]),
            pose(300, 2, xyz=[1, 0]),
            pose(300, 6, xyz=[0, 0]),
            event("kill", 1300, 1, 6),
        )
        result = analyze_crossfires(data)
        self.assertEqual(result["kill_rate"], 1)
        self.assertEqual(result["swing_pairs"], [{"actors": [1, 2], "count": 1}])
        duo = result["groups"][0]["duos"][0]
        self.assertEqual(duo["angle_deg"], 90)
        self.assertTrue(duo["angular_crossfire"])
        self.assertEqual(duo["overlap_ms"], 600)
        data["events"][0]["end_ms"] = 100
        self.assertEqual(analyze_crossfires(data)["swing_pairs"], [])

    def test_incomplete_followup_censors_kill_rate(self):
        data = match(event("shot", 0, 1, 6), event("shot", 10, 2, 6), event("revive", 800, 6))
        self.assertIsNone(analyze_crossfires(data)["kill_rate"])
        data = match(event("shot", 0, 1, 6), event("shot", 10, 2, 6), live_end_ms=1010)
        self.assertIsNone(analyze_crossfires(data)["kill_rate"])

    def test_sight_without_fire_and_timing_error(self):
        data = match(
            event("los", 0, 1, 6, hidden_ms=300, end_ms=1000),
            event("los", 100, 2, 6, hidden_ms=300, end_ms=1000),
        )
        result = analyze_crossfires(data)
        self.assertEqual(result["swing_pairs"][0]["count"], 1)
        self.assertEqual(result["groups"], [])
        data["events"].extend([event("shot", 200, 1, 6), event("shot", 599, 2, 6, uncertainty_ms=1)])
        self.assertEqual(analyze_crossfires(data)["groups"], [])

    def test_maximal_group_in_one_exchange(self):
        data = match(*(event("shot", t, a, 6) for t, a in ((0, 1), (300, 2), (500, 3), (550, 4))))
        (group,) = analyze_crossfires(data)["groups"]
        self.assertEqual((group["actors"], group["span_ms"]), ([2, 3, 4], 250))

    def test_damage_only_and_friendly(self):
        data = match(
            event("damage", 10, 1, 6, amount=10),
            event("damage", 20, 2, 6, amount=30),
            event("shot", 30, 7, 6),
            event("shot", 40, 1, 5),
            live_end_ms=50,
        )
        result = analyze_crossfires(data)
        self.assertEqual(result["groups"][0]["actors"], [1, 2])
        self.assertIsNone(result["kill_rate"])


class BaitTests(unittest.TestCase):
    def test_inclusive_limit_and_inverse(self):
        for action, stop in (("PlantStart", "PlantCancel"), ("DefuseStart", "DefuseStop")):
            base = [event(action, 10, 1, attempt=5), event(stop, 100, 1, attempt=5), event("Peek", 200, 6, 1)]
            for delay, expected in ((2500, 1), (2501, 0)):
                outcome = analyze_spike_baits(match(*base, event("kill", 100 + delay, 1, 6)))
                self.assertEqual(outcome["successful"], expected)
            result = analyze_spike_baits(match(*base, event("kill", 500, 6, 1)))
            self.assertEqual(result["punished"], 1)

    def test_invalid_and_unverified(self):
        start = event("defusestart", 0, 1)
        stop = event("defusestop", 100, 1)
        kill = event("kill", 200, 1, 6)
        for extra in (event("defuse", 100, 1), event("kill", 100, 6, 1), event("reset", 100)):
            self.assertEqual(analyze_spike_baits(match(start, stop, extra, kill))["releases"], [])
        self.assertEqual(analyze_spike_baits(match(stop, kill))["releases"], [])
        self.assertEqual(analyze_spike_baits(match(start, stop, kill))["releases"][0]["outcome"], "unknown")

    def test_repeated_unkeyed_attempts_and_life_change(self):
        data = match(
            event("plantstart", 0, 1),
            event("plantcancel", 100, 1),
            event("plantstart", 200, 1),
            event("plantcancel", 300, 1),
            event("peek", 350, 6, 1),
            event("kill", 400, 1, 6),
        )
        result = analyze_spike_baits(data)
        self.assertEqual([e["outcome"] for e in result["releases"]], ["censored", "successful"])
        data["events"].append(event("revive", 360, 6))
        self.assertEqual(analyze_spike_baits(data)["successful"], 0)

    def test_rotation_and_cover(self):
        data = match(
            event("plantstart", 0, 1),
            event("plantcancel", 450, 1),
            *(
                pose(t, 6, objective_distance_cm=d, stable_topology=True)
                for t, d in ((0, 800), (500, 750), (1000, 550))
            ),
            event("los", 500, 2, 6, end_ms=1200),
            event("shot", 1100, 2, 6, objective_distance_cm=1500),
            event("kill", 1150, 2, 6),
        )
        (row,) = analyze_spike_baits(data)["releases"]
        self.assertEqual((row["credit"], row["response_delay_ms"]), ("cover", 50))


class UtilityTests(unittest.TestCase):
    def test_half_open_fatal_hit_and_shared_ownership(self):
        flash = event("status", 100, 2, 6, effect="flash", end_ms=500)
        data = match(
            flash,
            flash,
            event("status", 200, 2, 6, effect="concuss", end_ms=800),
            event("status", 0, 3, 6, effect="reveal", verified=True, end_ms=400),
            event("status", 0, 4, 6, effect="reveal", end_ms=400),
            event("status", 0, 5, 6, effect="nearsight", end_ms=450),
            event("status", 0, 7, 6, effect="suppress", end_ms=800),
            event("shot", 300, 1, 6, id=1),
            event("damage", 450, 1, 6, id=2, dealt=5, shot_key=1),
            event("kill", 500, 1, 6, fatal_damage_key=2),
        )
        (row,) = analyze_utility_assists(data)["kills"]
        self.assertEqual(row["tier"], "fatal_hit")
        self.assertEqual(
            [x["category"] for x in row["assists"]], ["cc_assist", "flash_assist", "recon_assist"]
        )
        self.assertEqual([x["share"] for x in row["credits"]], [0.5, 0.5])
        data["events"][-1].pop("fatal_damage_key")
        (row,) = analyze_utility_assists(data)["kills"]
        self.assertEqual([x["category"] for x in row["assists"]], ["cc_assist"])

    def test_removal_and_missing_end(self):
        apply = event("VisionEffect", 0, 2, 6, effect_type="flash", effect_id=4, phase="apply")
        remove = event("VisionEffect", 600, 2, 6, effect_type="flash", effect_id=4, phase="end")
        kill = event("Kill", 500, 1, 6)
        self.assertEqual(analyze_utility_assists(match(apply, kill))["assisted_kills"], 0)
        self.assertEqual(analyze_utility_assists(match(apply, kill, remove))["assisted_kills"], 1)
        update = {**apply, "phase": "update", "duration_ms": 1000}
        self.assertEqual(analyze_utility_assists(match(update, kill))["assisted_kills"], 0)

    def test_smoke_union_and_tangent(self):
        data = match(
            event("smoke", 0, 2, end_ms=1000, center=[4, 0], radius_cm=2),
            event("smoke", 0, 3, end_ms=1000, center=[6, 0], radius_cm=2),
            event("shot", 100, 1, 6),
            event("shot", 200, 1, 6),
            event("shot", 300, 1, 6, id=8, origin=[0, 0], target_position=[10, 0], no_sight_500ms=True),
            event("kill", 350, 1, 6, shot_key=8),
        )
        (row,) = analyze_utility_assists(data)["kills"]
        self.assertAlmostEqual(row["smoke_length_cm"], 6)
        self.assertTrue(row["smoke_spam_candidate"])
        for volume in data["events"][:2]:
            volume["center"][1] = 2
        (row,) = analyze_utility_assists(data)["kills"]
        self.assertEqual(row["smoke_length_cm"], 0)
        self.assertFalse(row["smoke_spam_candidate"])

    def test_dodge_proof(self):
        data = match(
            event(
                "flashpop",
                300,
                6,
                1,
                xyz=[10, 0],
                exposed=True,
                stable_pose=True,
                uninterrupted=True,
                observed_ms=250,
                baseline_ms=1000,
            ),
            *(pose(t, 1, xyz=[0, 0], yaw=yaw) for t, yaw in ((50, 0), (300, 120), (900, 30))),
        )
        (row,) = analyze_utility_assists(data)["turns"]
        self.assertEqual((row["tier"], row["return_ms"]), ("anti_flash_dodge", 600))
        data["events"][0]["exposed"] = False
        self.assertEqual(analyze_utility_assists(data)["turns"][0]["tier"], "turn_away")
        data["events"][1]["yaw"] = 140
        self.assertFalse(analyze_utility_assists(data)["turns"])


def entries(time=10000, split=False):
    return [
        event("entry", time, i, gate=int(split and i > 2), site=1, carrier=i == 1, distance_cm=0)
        for i in range(1, 5)
    ] + [event("plant", time + 1500, 1, site=1)]


class StrategyTests(unittest.TestCase):
    def test_rush_and_split(self):
        poses = [pose(5000, i, 10000, lane=0, site=1, distance_cm=1200) for i in range(1, 5)]
        self.assertEqual(attack(*poses, *entries())["strategy"], "fast_rush")
        row = attack(*poses, *entries(split=True))
        self.assertEqual(row["tags"], ["split_execute", "fast_rush"])
        self.assertEqual(row["strategy"], "split_execute")
        self.assertEqual(attack(*poses, *entries()[:-1])["strategy"], "unknown")
        self.assertEqual(attack(*entries(split=True), attacker_team=None)["confidence"], "unknown")

    def test_default_and_centroid(self):
        poses = [
            pose(t, i, t + 6000, lane=i, xyz=[i * 2000 + x, 0])
            for t, x in ((0, 0), (6000, 100))
            for i in range(1, 4)
        ]
        row = attack(*poses, *entries(55000))
        self.assertEqual(row["strategy"], "default_late_hit")
        self.assertEqual(row["spread_ms"], 12000)
        self.assertEqual(row["centroid_motion_cm"], 100)

    def test_fake_rotate(self):
        events = [pose(0, i, 2000, site=0, lane=0) for i in (1, 2)]
        events += [event("ability_cast", 500, i, site=0) for i in (1, 2)]
        events += [pose(2500, i, 9000, site=1, lane=i, distance_cm=1500) for i in (1, 2, 3)]
        self.assertEqual(attack(*events, *entries())["strategy"], "fake_rotate")
        self.assertEqual(attack(*events, event("plant", 1000, 1, site=0), *entries())["strategy"], "unknown")

    def test_contact_requires_coverage(self):
        poses = [pose(2000, i, 10000, lane=0, speed_cm_s=100) for i in range(1, 4)]
        meta = {"quiet_speed_cm_s": 100, "cues_complete": True}
        self.assertEqual(attack(*poses, *entries(), **meta)["strategy"], "contact_play")
        self.assertEqual(attack(*poses, *entries())["strategy"], "unknown")
        self.assertEqual(attack(*poses, *entries(), event("shot", 4000, 1, 6), **meta)["strategy"], "unknown")

    def test_post_plant_independent(self):
        hold = pose(12000, 1, 20000, spike_los=True, inside=False, stationary=True, remaining_ms=8000)
        row = attack(*entries(split=True), hold, chase_coverage=True)
        self.assertEqual(row["tags"], ["split_execute", "post_plant_play_time"])
        self.assertEqual(attack(*entries(), hold, chase_coverage=True)["strategy"], "post_plant_play_time")
        self.assertEqual(
            attack(*entries(), {**hold, "deep_chase": True}, chase_coverage=True)["strategy"], "unknown"
        )


class EconomyTests(unittest.TestCase):
    def test_gift_proof_and_refunds(self):
        data = match(
            event("buyrequest", 10, 1, 2, request=1, action="fulfill"),
            event("buyrequest", 11, 1, 3, request=2, action="cancel"),
            event("purchase", 10, 1, 2, item_instance=1, request=1, net_paid=2900),
            event("equipment", 11, 2, item_instance=1),
            event("equipment", 12, 2, item_instance=1),
            event("purchase", 12, 1, item_instance=2, net_paid=1000),
            event("purchase", 13, 1, 3, item_instance=3, net_paid=1000, delivered=True),
            event("purchase", 14, 1, 3, item_instance=3, refund=True),
            live_start_ms=100,
        )
        report = analyze_economy_impact(data)
        self.assertEqual(report["excluded_refunds"], 1)
        self.assertEqual(
            report["payers"],
            [{"actor": 1, "paid": 3900, "given": 2900, "fulfilled": 1, "generosity_pct": 74.36}],
        )
        data["events"].append(event("equipment", 99, 1, item_instance=1))
        self.assertEqual(analyze_economy_impact(data)["payers"][0]["given"], 0)

    def test_exit_lock_and_impact(self):
        lock = {"remaining_upper_ms": 1000, "no_alternative": True}
        result = analyze_economy_impact(
            match(
                event("plant", 0, 1),
                event("kill", 100, 1, 6, min_defuse_ms=1000, **lock),
                event("kill", 200, 1, 7, min_defuse_ms=1001, **lock),
                event("kill", 300, 1, 8, interrupts_attempt=True),
                event("kill", 400, 1, 9),
                live_end_ms=400,
            )
        )
        self.assertEqual(
            [e["category"] for e in result["kills"]],
            ["open", "objective_locked_exit", "impactful", "post_round_exit"],
        )

    def test_custody_upgrade_and_save(self):
        item = {"item_instance": 2, "generation": 1, "rifle": True, "price": 2900}
        data = match(
            event("equipment", 0, 1, slot="primary", item_instance=1, price=1000),
            event("loot", 100, 6, action="drop", **item),
            event("loot", 200, 1, action="pickup", **item),
            live_end_ms=2000,
        )
        data["rounds"].append(
            round_data(
                round_number=1,
                live_start_ms=3000,
                live_end_ms=4000,
                events=[event("equipment", 2500, 1, carry_over=True, **item)],
            )
        )
        result = analyze_economy_impact(data)
        self.assertEqual(result["upgrades"][0]["value_gain"], 1900)
        self.assertEqual(result["saved_rifles"][0]["value"], 2900)
        for i in range(2):
            with self.subTest(missing_number=i):
                data["rounds"][i]["round_number"] = None
                self.assertFalse(analyze_economy_impact(data)["saved_rifles"])
                data["rounds"][i]["round_number"] = i
        data["rounds"][1]["reset"] = True
        self.assertFalse(analyze_economy_impact(data)["saved_rifles"])
        data["events"].append(event("loot", 900, 1, action="drop", **item))
        self.assertFalse(analyze_economy_impact(data)["upgrades"])

    def test_custody_after_death_and_same_life_requirement(self):
        data = match(
            event("equipment", 10, 1, rifle=True, item_id=1, price=800),
            event("kill", 100, 1, 6),
            {**event("loot", 100, transfer="drop", item_id=2, rifle=True), "from": 6},
            event("loot", 200, to=1, transfer="pickup", item_id=2, price=2800, rifle=True),
        )
        self.assertEqual(analyze_economy_impact(data)["upgrades"][0]["value_gain"], 2000)
        data["events"].append(event("revive", 180, 1))
        self.assertEqual(analyze_economy_impact(data)["upgrades"], [])

    def test_post_result_death_prevents_save(self):
        item = {"item_instance": 1, "generation": 1, "rifle": True}
        data = match(event("equipment", 500, 1, **item), event("kill", 1200, 6, 1), live_end_ms=1000)
        data["rounds"].append(
            round_data(
                round_number=1,
                live_start_ms=2000,
                live_end_ms=3000,
                events=[event("equipment", 1500, 1, carry_over=True, **item)],
            )
        )
        self.assertFalse(analyze_economy_impact(data)["saved_rifles"])


def corridor():
    data = match(pose(0, 1, 1000, cell=0), pose(0, 6, 1000, cell=2), live_end_ms=1000)
    data["players"] = [data["players"][0], data["players"][5]]
    data["geometry"] = {
        "validated": True,
        "cells": [{"id": i, "area": 1} for i in range(4)],
        "edges": [{"from": 0, "to": 1, "travel_ms": 800}, {"from": 2, "to": 1, "travel_ms": 800}],
    }
    return data


class ControlTests(unittest.TestCase):
    def test_presence_and_staleness(self):
        data = match(
            pose(0, 1, 500, xyz=[0, 0]),
            pose(0, 6, 250, xyz=[0, 0]),
            pose(250, 6, 500, xyz=[0, 0], floor=1),
            live_end_ms=750,
        )
        (result,) = analyze_map_control(data)["rounds"]
        samples = result["samples"]
        self.assertEqual(result["mode"], "observed_presence")
        self.assertEqual([s["attack_pct"] for s in samples], [0, 50, 0])
        self.assertEqual(samples[0]["contested_pct"], 100)
        self.assertEqual(samples[2]["unknown_pct"], 100)
        self.assertEqual(result["swings"], [{"time_ms": 250, "attack_delta_pp": 50, "defense_delta_pp": 50}])

    def test_symmetric_corridor_and_door(self):
        data = corridor()
        data["geometry"]["edges"][0]["end_ms"] = 375
        (result,) = analyze_map_control(data)["rounds"]
        samples = result["samples"]
        self.assertEqual([s["time_ms"] for s in samples], [0, 250, 375, 500, 750])
        for k in ("attack", "defense", "neutral", "contested"):
            self.assertEqual(samples[0][k + "_pct"], 25)
        self.assertEqual(samples[2]["defense_pct"], 50)
        self.assertEqual(result["swings"][0]["defense_delta_pp"], 25)
        self.assertEqual(result["time_weighted_pct"]["defense"], (25 * 375 + 50 * 625) / 1000)

    def test_missing_side_and_graph_horizon(self):
        data = corridor()
        data["geometry"]["edges"] = [{"from": 0, "to": 1, "travel_ms": 4000}]
        self.assertEqual(analyze_map_control(data)["rounds"][0]["samples"][0]["attack_pct"], 50)
        data["geometry"]["edges"][0]["travel_ms"] = 4001
        self.assertEqual(analyze_map_control(data)["rounds"][0]["samples"][0]["attack_pct"], 25)
        data["players"].pop()
        self.assertEqual(analyze_map_control(data)["rounds"][0]["samples"][0]["unknown_pct"], 100)

    def test_uncertainty_directed_edges_and_conservation(self):
        data = corridor()
        data["geometry"]["edges"][1]["uncertain"] = True
        data["geometry"]["cells"][-1]["area"] = 2
        data["geometry"]["edges"].append({"from": 3, "to": 1, "travel_ms": 0})
        data["events"][1]["end_ms"] = 500
        samples = analyze_map_control(data)["rounds"][0]["samples"]
        self.assertEqual(samples[0]["unknown_pct"], 20)
        self.assertEqual(samples[0]["neutral_pct"], 40)
        self.assertEqual(samples[-1]["unknown_pct"], 100)
        for s in samples:
            self.assertTrue(isclose(sum(v for k, v in s.items() if k.endswith("_pct")), 100))

    def test_uncertain_arrival_near_reach_horizon(self):
        data = corridor()
        for e in data["geometry"]["edges"]:
            e.update(travel_ms=3900, uncertain=True)
        sample = analyze_map_control(data)["rounds"][0]["samples"][0]
        self.assertEqual(sample["unknown_pct"], 25)

    def test_no_living_players(self):
        data = corridor()
        data["events"] += [event("life", 250, p, action="death") for p in (1, 6)]
        sample = analyze_map_control(data)["rounds"][0]["samples"][1]
        self.assertEqual(sample["neutral_pct"], 100)


if __name__ == "__main__":
    unittest.main()
