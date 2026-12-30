"""Only a certified terminal hit can supply the origin of a bolt placement."""
import math
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from tests.support import bolts
from tests.support.evidence import actor, export
from tests.support.projectiles import STOP
from vrfkit_tools.extract.projectile_contacts import build


class BoltPlacementTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(TemporaryDirectory())).resolve() / "flight"

    def read(self, data):
        return build(export(self.root, **data))

    def test_hit_uses_controller_point_and_projectile_instigator(self):
        for variant in ("recon", "shock", "prototype"):
            for bounce in (True, False):
                with self.subTest(variant=variant, bounce=bounce):
                    history = self.read(bolts.flight(variant, bounce=bounce, owner=4 if bounce else 200))
                    self.assertFalse(history.refused)
                    placement, = history.placements
                    hit = placement.reported
                    self.assertEqual((hit.role, hit.first.actor, hit.projectile.actor), ("hit", 2, 200))
                    self.assertTrue(hit.live)
                    self.assertFalse(hit.bounce)
                    self.assertEqual((hit.status, hit.sound, hit.intensity), ("live", None, None))
                    self.assertEqual(hit.location, bolts.POINT)
                    self.assertEqual(placement.spawn, (9., 0., 10.))
                    self.assertEqual(math.copysign(1., placement.spawn[1]), 1.)
                    self.assertEqual((placement.instigator, placement.destination.actor), (8, 300))
                    self.assertEqual((placement.direct_owner, placement.shared_owner), (not bounce, bounce))
                    self.assertLess(hit.last.packet_id, placement.stop.at.packet_id)
                    self.assertLess(placement.stop.at.packet_id, placement.destination.packet_id)
        self.assertFalse(build(self.root, with_placements=False).placements)

    def test_children_require_unique_ordered_actor_class_point_and_live_instigator(self):
        for change in (dict(child_packet=101), dict(instigator=4), dict(duplicate=True)):
            with self.subTest(change=change):
                self.assertFalse(self.read(bolts.flight(**change)).placements)
        for issue in ("position", "class", "closed"):
            data = bolts.flight()
            child = data["actors"][-2]
            if issue == "position":
                child["spawn_x"] = 9.1
            elif issue == "class":
                child["class_path"] = bolts.flight("shock")["actors"][-2]["class_path"]
            else:
                data["actors"].append(actor(8, None, 1000, "close", packet_id=102))
            with self.subTest(issue=issue):
                self.assertFalse(self.read(data).placements)

    def test_incomplete_or_disputed_terminal_chains_do_not_place_bolts(self):
        for issue in ("bounce_only", "duplicate_hit", "bad_rival", "duplicate_stop", "late_hit", "crc",
                      "wrong_component", "missing_launch", "missing_counter", "different_destroy"):
            data = bolts.flight()
            rows = data["fields"]
            stop = next(i for i, row in enumerate(rows) if row["field_name"] == STOP)
            hit = rows[stop - 7:stop]
            if issue == "bounce_only":
                rows[stop - 7:stop] = bolts.cue(305, bolts.POINT, 1000, 100)
            elif issue in ("duplicate_hit", "bad_rival"):
                rival = [row.copy() for row in hit]
                if issue == "bad_rival":
                    rival[-1]["compatible_checksum"] = 1
                rows[stop:stop] = rival
            elif issue == "duplicate_stop":
                rows.insert(stop, rows[stop])
            elif issue == "late_hit":
                for row in hit:
                    row["packet_id"] = 101
            elif issue == "crc":
                hit[3]["compatible_checksum"] = 1
            elif issue == "wrong_component":
                data["net_guids"][0]["outer_net_guid"] = 4
            elif issue == "missing_launch":
                del rows[2]
            elif issue == "missing_counter":
                del rows[stop + 2]
            else:
                rows[-1] = bolts.indicator(1100, 110, 214, (11, 12, 14))
            with self.subTest(issue=issue):
                self.assertFalse(self.read(data).placements)
