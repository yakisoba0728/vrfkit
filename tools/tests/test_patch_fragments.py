"""Synthetic wire-order histories for the two ground fragment identities."""
import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
import patch_fragments as fr
from patch_effects import Patch
from test_patch_components import DEADEYE, PIT
from wire_bits import WireError


def change(rid=1, identity=4, status=2, x=0, y=1, z=10.0, edge=80.0, active=False):
    return rid, {
        "253": identity, "X": x, "Y": y, "Status": status, "bIsActive": active, "TravelDistance": 1.5,
        "Floor": z, "Ceiling": z + 20, "ConvexHullCeilings": [z + 20] * 3,
        "ConvexHullTravelDistances": [1., 2., 1.5],
        "ConvexHullPoints": [[0., 160., z], [160., 160., z], [edge, 240., z]],
        "ExteriorSegments": [{"Begin": 1, "End": 2}],
    }


def history(*batches, version="13.05", owner=DEADEYE, corrupt=None):
    patch = Patch(20, owner, 5, 60)
    group = "/Script/DynamicVolume.GroundVolumeComponent" if owner == PIT else "PatchVolume"
    obj = "GroundVolume" if owner == PIT else "PatchVolume"
    windows = []
    for k, batch in enumerate(batches, 1):
        identity = dict(actor_net_guid=20, object_net_guid=22, time_ms=10 * k, channel_index=7,
                        packet_id=5 * k, group_path=group)
        entry = dict(changed_items=len(batch), array_replication_key=k, base_replication_key=k - 1,
                     deleted_item_ids=[])
        w = dict(status="decoded_exact", physical_row_ordinal=40 * k, identity=identity, entries=[entry])
        items = []
        for i, (rid, fields) in enumerate(batch):
            hull = dict(points_xy=[p[:2] for p in fields["ConvexHullPoints"]],
                        floor=fields["Floor"], ceiling=fields["Ceiling"])
            items.append(dict(**identity, physical_row_ordinal=40 * k, entry_index=0, item_index=i,
                              array_replication_key=k, base_replication_key=k - 1, item_id=rid,
                              object_outer_net_guid=20, object_path=obj, owner_class_path=owner,
                              complete=True, hull=hull, fields=fields, status_name=None))
        windows.append((w, items))
    if corrupt:
        corrupt(windows)
    return fr.timeline(patch, version, windows)


class FragmentTests(unittest.TestCase):
    def test_status_3_connects_two_different_ids_with_an_intervening_item(self):
        old, invalid = change(), change(status=3)
        same_xy = change(2, identity=5, z=90)
        successor = change(3, status=0, edge=110)
        stats, data = history([old], [invalid, same_xy, successor])
        self.assertEqual(stats["network_items"], 3)
        self.assertEqual(stats["distinct_grid_positions"], 1)
        self.assertEqual(stats["fragment_ids"], 2)
        self.assertEqual(stats["latest_without_status_3"], 2)
        self.assertEqual(stats["resends"], 1)
        self.assertEqual(stats["pairs"], 1)
        self.assertEqual(stats["cell_writes"], 4)
        self.assertEqual([r["item_id"] for r in data], [1, 1, 2, 3])
        self.assertEqual([r["fragment_id"] for r in data], [4, 4, 5, 4])
        self.assertEqual([r["status"] for r in data], [2, 3, 2, 0])
        self.assertEqual([r["age_ms"] for r in data], [5, 15, 15, 15])
        self.assertIsNone(data[0]["pair"])
        self.assertIsNone(data[0]["previous_write"])
        self.assertIsNone(data[2]["pair"])
        self.assertEqual(data[1]["previous_write"]["physical_row_ordinal"], 40)
        self.assertEqual(data[1]["previous_write"]["status"], 2)
        self.assertEqual(data[1]["pair"]["other"]["item_index"], 2)
        self.assertEqual(data[3]["pair"]["other"]["item_index"], 0)
        self.assertEqual(data[3]["pair"]["other"]["item_id"], 1)
        self.assertEqual(data[1]["pair"]["role"], "status_3")
        self.assertEqual(data[3]["pair"]["role"], "successor")
        self.assertEqual(data[3]["pair"]["shared_points"], 2)
        self.assertTrue(data[3]["pair"]["points_changed"])
        self.assertFalse(data[1]["pair"]["floor_changed"])
        self.assertFalse(data[1]["pair"]["travel_changed"])
        self.assertEqual(old[1]["Status"], 2)

    def test_status_3_can_first_arrive_in_a_single_delta(self):
        stats, rows = history([change(status=3), change(2, status=1, active=True, z=99)], owner=PIT)
        self.assertEqual(stats["resends"], 0)
        self.assertEqual(stats["pairs"], 1)
        self.assertEqual(stats["first_seen_status_3"], 1)
        self.assertEqual(stats["flag_true"], 1)
        self.assertEqual(stats["flag_windows"], 1)
        self.assertFalse(stats["flags_lead_each_window"])
        self.assertIsNone(rows[0]["previous_write"])
        self.assertIs(rows[1]["cell_active"], True)
        self.assertEqual(rows[0]["pair"]["shared_points"], 0)
        self.assertTrue(rows[1]["pair"]["floor_changed"])

    def test_early_layout_does_not_manufacture_an_id_from_xy_or_item_index(self):
        a, b = change(active=True), change(2, active=False, z=30)
        for _, fields in (a, b):
            del fields["253"]
        stats, rows = history([a, b], version="12.07")
        self.assertEqual(stats["network_items"], 2)
        self.assertEqual(stats["distinct_grid_positions"], 1)
        self.assertIsNone(stats["fragment_ids"])
        self.assertTrue(stats["flags_lead_each_window"])
        self.assertEqual([r["fragment_id"] for r in rows], [None, None])
        with self.assertRaises(WireError):
            history([a], version="12.08")
        with self.assertRaises(WireError):
            history([change()], version="12.07")

    def test_old_id_can_only_resend_an_unchanged_cell_with_new_status_3(self):
        first = change(status=1)
        self.assertEqual(history([first], [change(status=3), change(2)])[0]["pairs"], 1)
        for bad in (change(status=3, x=9), change(status=3, edge=0), change(status=2),
                    change(status=3, active=True), change(status=3, identity=5)):
            with self.subTest(fields=bad[1]), self.assertRaises(WireError):
                history([first], [bad, change(2)])
        with self.assertRaises(WireError):
            history([change(status=0)], [change(status=3), change(2)])

    def test_pairing_never_crosses_a_delta_or_chooses_an_ambiguous_key(self):
        a, b = change(status=3), change(2)
        for batches in (([a], [b]), ([a, change(2, identity=8)],), ([a, change(2, x=-1)],),
                        ([a, change(2, y=-1)],), ([a, b, change(3)],), ([a, change(2, status=3), change(3)],),
                        ([change(), b],), ([change(2)],), ([change(identity=-1)],)):
            with self.subTest(batches=batches), self.assertRaises(WireError):
                history(*batches)

    def test_array_evidence_and_wire_order_must_be_complete(self):
        for key, value in (("ConvexHullCeilings", []), ("ConvexHullTravelDistances", [0., 1.]),
                           ("ExteriorSegments", [{"Begin": 3, "End": 1}]),
                           ("ExteriorSegments", [{"Begin": 0, "End": 3}])):
            a = change()
            a[1][key] = value
            with self.subTest(key=key), self.assertRaises(WireError):
                history([a])
        for mutate in (lambda w: w[1][0].update(physical_row_ordinal=40),
                       lambda w: (w[1][0].update(physical_row_ordinal=40),
                                  w[1][1][0].update(physical_row_ordinal=40)),
                       lambda w: w[1][1][0].update(packet_id=9),
                       lambda w: w[1][1][0].update(base_replication_key=8),
                       lambda w: w[1][0]["entries"][0].update(base_replication_key=0),
                       lambda w: w[0][1][0].update(complete=False)):
            with self.assertRaises(WireError):
                history([change()], [change(2, identity=5)], corrupt=mutate)

    def test_empty_arrays_are_distinct_from_missing_early_arrays(self):
        a = change()
        for key in ("253", "ConvexHullTravelDistances", "ConvexHullCeilings"):
            del a[1][key]
        self.assertEqual(history([a], version="11.08")[0]["network_items"], 1)
        with self.assertRaises(WireError):
            history([a], version="12.04")
        a[1].update(ConvexHullTravelDistances=[], ConvexHullCeilings=[])
        self.assertEqual(history([a], version="12.05")[0]["network_items"], 1)
        for version in ("11.08", "12.06"):
            with self.assertRaises(WireError):
                history([a], version=version)
        a[1]["Status"] = 3
        with self.assertRaises(WireError):
            history([a], version="12.05")
