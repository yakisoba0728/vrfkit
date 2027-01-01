"""Synthetic movement and anonymous dossier contracts, without site packages."""
from __future__ import annotations

import io
import json
import math
import random
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from tempfile import TemporaryDirectory

from vrfkit_tools.analytics import analyze_match, estimate_sensitivity
from vrfkit_tools.analytics.mechanics import bang3d, movement_state, round_reason, segment_shots
from vrfkit_tools.analytics.sensitivity import YAW_BIN, sensitivity_profiles, yaw_delta
from vrfkit_tools.cli import main
from vrfkit_tools.core.errors import InvalidInput
from vrfkit_tools.report.html_report import html_report


def turns(sensitivity, count=1200):
    rng = random.Random(41)
    yaw = 359.
    for t in range(count):
        yaw += rng.randint(-90, 90) * sensitivity * .07
        yield dict(timestamp=t, player=40, round_number=0, yaw=round(yaw / YAW_BIN) * YAW_BIN % 360)


def report():
    players = [dict(player_state_net_guid=p, team=team, name="<bad>", last_kills=1, last_deaths=1,
                    last_assists=2, score_per_confirmed_round=150, enemy_damage_taken_by_targets=125)
               for p, team in [(40, "Blue"), (50, "Blue"), (60, "Red")]]
    rounds = [dict(round_number=0, winning_team="Blue", result="elimination", opening_victim=40,
                   opening_trade_player=50, live_deaths=2)]
    common = dict(round_number=0, enemy_damage=True, live_damage=True, damage_taken=20,
                  equippable_class="/Game/Equippables/Guns/Test")
    kill = dict(common, fatal=True, live_kill=True, enemy_kill=True)
    contacts = [dict(kill, damage_row_ordinal=1, time_ms=50, damager=60, killer=60, victim=40,
                     regional_damage=0, non_gun=True, reloading=False),
                dict(common, damage_row_ordinal=2, time_ms=60, damager=50, victim=60, regional_damage=0),
                dict(kill, damage_row_ordinal=3, time_ms=80, damager=50, killer=50, victim=60,
                     regional_damage=1, non_gun=False, reloading=True)]
    return dict(schema_version=1, players=players, rounds=rounds, contacts=contacts,
                trades=[dict(round_number=0, reply_player=50, first_damage_row_ordinal=1)],
                shots=[dict(player=50, round_number=0, time_ms=55, velocity=[0, 0, 0], yaw=0, damage_ms=60)],
                flashes=[dict(player=40, eye=[0, 0, 0], yaw=0, pitch=0, point=[0, 1, 0])],
                economy=[dict(round_number=0, player_state_net_guid=40, start_money=800)])


class Lattice(unittest.TestCase):
    def test_wrapped_and_quantized(self):
        self.assertEqual(yaw_delta(359, 1), 2)
        self.assertEqual(yaw_delta(1, 359), -2)
        for value in (.18, .377, .8, 1.5):
            with self.subTest(value=value):
                rows = list(turns(value))
                result = estimate_sensitivity(b["yaw"] - a["yaw"] for a, b in zip(rows, rows[1:]))
                self.assertAlmostEqual(result["sensitivity"], value, delta=.0003)
                self.assertGreater(result["coherence"], .4)
                self.assertGreater(result["samples"], 1000)
                self.assertTrue(result["warnings"])
        self.assertIn("S/2 harmonic", result["warnings"])

    def test_different_round_peaks_are_reported(self):
        movement = [dict(r, round_number=n) for n, value in enumerate((.2, .2, .23, .23, .265, .265))
                    for r in turns(value)]
        profile, = sensitivity_profiles(movement, [40])
        self.assertIn("round peaks differ", profile["warnings"])
        self.assertGreaterEqual(sum(bool(r["refit"]) for r in profile["rounds"]), 4)

    def test_boundaries_and_insufficient_evidence(self):
        rows = list(turns(.45))
        rows.append(dict(rows[-1], timestamp=1201, yaw=0))
        rows.append(dict(rows[-1], timestamp=1202, round_number=1, yaw=2))
        first, second = sensitivity_profiles(rows, [40, 50])
        self.assertAlmostEqual(first["sensitivity"], .45, places=3)
        self.assertGreater(first["rounds"][0]["rms_yaw_deg"], 0)
        self.assertEqual(first["rounds"][1]["samples"], 0)
        self.assertIsNone(second["sensitivity"])
        self.assertIsNone(estimate_sensitivity([.33] * 100)["sensitivity"])
        rng = random.Random(1)
        self.assertIsNone(estimate_sensitivity(rng.uniform(-5, 5) for _ in range(3000))["sensitivity"])
        with self.assertRaises(InvalidInput):
            estimate_sensitivity([math.nan])


class Mechanics(unittest.TestCase):
    def test_local_axes_and_bands(self):
        for v, y, expected in [((10, 0, 0), 0, "standing"), ((30, 40, 0), 0, "counter_strafe_deadzone"),
                               ((0, -300, 0), 0, "lateral_ad"), ((0, -300, 0), 90, "forward_back_ws"),
                               ((0, 0, 20), 0, "airborne")]:
            self.assertEqual(movement_state(v, y), expected)

    def test_bursts_use_first_pose_and_linked_times(self):
        shots = [dict(time_ms=t, velocity=(0, 0, 0), yaw=0) for t in (0, 400, 500, 900, 1000, 1100, 1200, 1300)]
        shots[1].update(velocity=(0, 160, 0), eye=(0, 0, 0), pitch=0, targets={10: (1, 1, 0)})
        shots[1]["pre_aim"] = dict(eye=(0, 0, 0), yaw=90, pitch=0, targets={10: (1, 0, 0)})
        shots[2].update(damage_ms=510, kill_ms=520, target=10)
        records = segment_shots(reversed(shots))
        self.assertEqual([r["pattern"] for r in records], ["tap", "burst", "spray"])
        self.assertEqual(records[1]["movement"], "lateral_ad")
        self.assertEqual(records[1]["aim_error_deg"], 45)
        self.assertEqual(records[1]["pre_aim_error_deg"], 90)
        self.assertEqual(records[1]["time_to_damage_ms"], 110)
        self.assertEqual(records[1]["time_to_kill_ms"], 120)
        self.assertIsNone(records[2]["time_to_damage_ms"])

    def test_bang3d(self):
        eye = (0, 0, 10)
        view = bang3d(eye, 90, 315, (0, 10, 0))
        self.assertEqual((view["gaze"], view["elevation_delta_deg"], view["dot"]), ("looked_at", 0, 1))
        self.assertEqual(bang3d(eye, 0, 0, (1, 0, 12))["gaze"], "partial_turn")
        self.assertEqual(bang3d(eye, 0, 0, (-1, 0, 10))["gaze"], "dodged")
        self.assertIsNone(bang3d(eye, 0, 0, eye))
        self.assertIsNone(bang3d(eye, 0, 0, (7000, 0, 0)))

    def test_reasons_and_precedence(self):
        cases = {"Ace": dict(max_kills=5, winner_deaths=0), "Clutch": dict(clutch_player=2),
                 "Flawless": dict(winner_deaths=0), "Retake": dict(defuse_ms=2, plant_ms=1),
                 "Post-Plant": dict(plant_ms=1), "Rush": dict(duration_ms=15000, attacker_team="Blue"),
                 "Anti-Rush": dict(duration_ms=17000, attacker_team="Red"),
                 "Man-Down Comeback": dict(max_deficit=2), "Thrifty": dict(winner_loadout=900, loser_loadout=3800),
                 "Eco": dict(winner_loadout=1000, loser_loadout=2500),
                 "Anti-Eco": dict(winner_loadout=3800, loser_loadout=800), "Op First-Pick": dict(opening_operator=True),
                 "Multi-Trade": dict(winner_trades=2), "Elimination": dict(result="elimination"),
                 "Time Expired": dict(result="time_expired")}
        for label, facts in cases.items():
            self.assertEqual(round_reason(dict(facts, winning_team="Blue")), label)
        self.assertIsNone(round_reason({}))

    def test_duos_mistakes_and_rates(self):
        doc = report()
        doc["ultimates"] = [dict(player=40, round_number=n, full=True, cast=n == 2) for n in (0, 1, 2, 3, 5)]
        data = analyze_match(doc)
        a, b, c = data["players"]
        self.assertEqual(a["banked_rounds"], [1])
        self.assertEqual((a["utility_deaths"], c["reload_deaths"]), (1, 1))
        self.assertEqual(a["flashes"][0]["gaze"], "dodged")
        self.assertEqual((b["hits"], b["head_hits"], b["observed_kills"], b["head_kills"]), (2, 1, 1, 1))
        self.assertEqual((data["duos"][0]["trade_rate"], data["duos"][0]["opening_pairs"]), (1, 1))
        doc["trades"] = []
        doc["contacts"][0]["distances"] = {50: 230}
        self.assertEqual(analyze_match(doc)["duos"][0]["untraded_distance_cm"], 230)

    def test_portable_and_anonymous(self):
        doc = report()
        doc["players"][0]["team"] = '<script src="https://invalid">'
        text = html_report(doc)
        for token in ("<bad>", "<script", "http:", "https:", "net_guid"):
            self.assertNotIn(token, text)
        for token in ("<svg", "Player 1", "50.0%", "100.0%", "Content-Security-Policy", "Mouse sensitivity"):
            self.assertIn(token, text)
        self.assertEqual(html_report(doc, redact=True), text)
        with TemporaryDirectory() as root:
            path, dest = Path(root) / "input.json", Path(root) / "output.html"
            path.write_text(json.dumps(doc), encoding="ascii")
            self.assertEqual(main(["card", str(path), "--format", "dossier", "--output", str(dest)]), 0)
            self.assertEqual(dest.read_text(encoding="ascii"), text)
            for cmd in ("sensitivity", "mechanics"):
                with redirect_stdout(io.StringIO()) as output:
                    self.assertEqual(main(["card", str(path), "--format", cmd]), 0)
                self.assertEqual(json.loads(output.getvalue()), analyze_match(doc, mode=cmd))
