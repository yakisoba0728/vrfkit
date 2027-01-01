"""Raw export projection and offline dossier tests."""
import math
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory

from tests.support.evidence import write
from tests.support.tactics import tactical_export
from vrfkit_tools.analytics import analyze_match
from vrfkit_tools.analytics.sensitivity import YAW_BIN, _movement_export
from vrfkit_tools.core.errors import InvalidInput
from vrfkit_tools.parquet import Export
from vrfkit_tools.report.html_report import html_report


def motion(i, t):
    angle = round(.07 * .4 * (i * (i + 1) // 2) / YAW_BIN) * YAW_BIN
    return dict(time_ms=t, packet_id=t, timestamp=i, character_net_guid=8, yaw=angle % 360,
                pitch=0, pos_x=i, pos_y=0, pos_z=0, vel_x=0, vel_y=200, vel_z=0)


class Dossier(unittest.TestCase):
    def setUp(self):
        self.root = tactical_export(Path(self.enterContext(TemporaryDirectory())) / "evidence")
        self.source = Export.open(self.root)
        self.rounds = [dict(round_number=0, buy_end_ms=160, post_round_ms=1200, has_played_result=True)]
        self.roster = [dict(body_at_buy_end=8, player_state_net_guid=6, round_number=0)]

    def test_anonymous_export(self):
        write(self.root, "movement", [motion(i, 160 + i * 3) for i in range(140)])
        result = analyze_match(self.root)
        self.assertEqual(len(result["players"]), 2)
        self.assertAlmostEqual(result["sensitivity"][0]["sensitivity"], .4, places=3)
        self.assertIsNone(result["sensitivity"][1]["sensitivity"])
        self.assertEqual(result["rounds"][0]["winner"], "Blue")
        html = html_report(self.root)
        self.assertIn("Player 2", html)
        self.assertIn("<svg", html)
        self.assertIn("0.4", html)
        for private in ("net_guid", "http://", "https://", str(self.root), "<script"):
            self.assertNotIn(private, html)

    def test_gap_and_pose_selection(self):
        write(self.root, "movement", [motion(i, t) for i, t in [(0, 159), (1, 160), (3, 180), (4, 190)]])
        estimates, poses = _movement_export(self.source, [6], self.rounds, self.roster, {0: [159, 189, 215, 216]})
        self.assertEqual(estimates[0]["samples"], 1)
        self.assertEqual(poses[6, 0, 189][0], 3)
        self.assertEqual(poses[6, 0, 215][0], 4)
        self.assertNotIn((6, 0, 159), poses)
        self.assertNotIn((6, 0, 216), poses)

    def test_invalid_angles_and_time_order(self):
        for rows in ([dict(motion(0, 160), yaw=math.nan)], [motion(0, 161), motion(1, 160)]):
            write(self.root, "movement", rows)
            with self.assertRaises(InvalidInput):
                _movement_export(self.source, [6], self.rounds, self.roster, {})
