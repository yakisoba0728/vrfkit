"""The same blind can move to another slot and lose its source reference."""
from __future__ import annotations

import unittest

import support
import blind_fixtures as f
from blind_history import History, comparison
from wire_bits import WireError


def update(history, ordinal, t, n, items, *, extra=False, packet=None, **keys):
    args = {} if history.scope is None else {"checkpoint_index": history.scope, "checkpoint_id": "snapshot"}
    rows = f.delta(n, items, index=ordinal, t=t, packet=t if packet is None else packet, extra=extra, **args, **keys)
    decoder = f.decoder(checkpoint_index=history.scope, slots=15 if args else None)
    return history.apply(ordinal, rows[-1][1], decoder.array(rows))


class BlindHistoryTests(unittest.TestCase):
    def setUp(self):
        self.history = History()
        self.first = f.item()
        self.other = f.item(3, 105, 426, 1.25, 5.25)

    def test_end_the_departing_id_and_retain_initial_causer(self):
        h = self.history
        x = update(h, 60, 80, 1, [(0, self.first)])
        y = update(h, 80, 1080, 2, [(1, self.other)])
        self.assertEqual((x["max_initial"], y["max_initial"], y["latest_expiry_initial"]), (1.75, 1.75, 1.25))
        self.assertEqual([r["kind"] for r in y["items"]], ["retained", "first"])
        patch = {k: self.other[k] for k in (3, 4, 8, 9)}
        patch[11] = f.item(source=0)[11]
        z = update(h, 92, 1830, 1, [(0, patch)])
        self.assertEqual(z["departures"], [0])
        self.assertEqual(len(h.entries), 2)
        a, b = h.entries
        self.assertEqual(a["end"], {"parent_row_ordinal": 92, "time_ms": 1830, "packet_id": 1830})
        self.assertEqual((b["values"]["CausingActor"], b["first_index"], b["last_index"]), (426, 1, 0))
        self.assertIsNone(b["end"])
        self.assertEqual(b["first_parent_ordinal"], 80)
        self.assertEqual(b["last_parent_ordinal"], 92)
        self.assertEqual(b["moves"], 1)
        self.assertEqual(z["items"][0]["kind"], "moved")
        self.assertEqual(z["items"][0]["origins"]["SourceID"], 60)
        self.assertEqual(z["items"][0]["origins"]["BlindId"], 92)
        self.assertEqual(z["items"][0]["values"]["CausingActor"], 0)
        self.assertEqual(update(h, 120, 2340, 0, [])["departures"], [1])
        self.assertEqual(b["end"]["time_ms"], 2340)

    def test_shorter_overlap_can_disappear_without_members(self):
        h = self.history
        update(h, 65, 95, 2, [(0, self.first), (1, self.other)])
        z = update(h, 70, 109, 1, [], extra=True)
        self.assertEqual(z["departures"], [1])
        self.assertEqual(z["items"][0]["index"], 0)
        self.assertIsNone(h.entries[0]["end"])
        self.assertEqual(h.entries[1]["end"]["parent_row_ordinal"], 70)
        last = update(h, 80, 110, 0, [])
        self.assertEqual((last["items"], last["max_initial"], last["latest_expiry_initial"]), ([], 0., 0.))

    def test_invalid_baseline_order_and_recovery(self):
        for t, packet, ordinal in ((60, 72, 80), (71, 69, 80), (72, 72, 60)):
            h = History()
            update(h, 60, 70, 1, [(0, self.first)])
            with self.assertRaises(WireError):
                update(h, ordinal, t, 0, [], packet=packet)
            self.assertEqual(h.entries[0]["invalidated_at"], ordinal)
            self.assertIsNone(h.entries[0]["end"])
            with self.assertRaises(WireError):
                update(h, 90, 80, 1, [])
            x = update(h, 130, 100, 1, [(0, self.other)])
            self.assertEqual((x["items"][0]["kind"], len(h.entries)), ("first", 2))

    def test_partial_replacement_duplicated_identity_and_changed_evidence(self):
        for rows in ([(0, self.first), (1, self.first)], [(0, self.first), (1, f.item(number=5))],
                     [(0, self.first), (1, f.item(effect=6))], [(1, self.first)]):
            with self.assertRaises(WireError):
                update(History(), 55, 80, 2, rows)
        for change in ({3: self.other[3], 4: self.other[4]}, {4: self.other[4]}, {8: self.other[8]},
                       {9: self.other[9]}, {11: self.other[11]}):
            h = History()
            update(h, 60, 80, 1, [(0, self.first)])
            with self.assertRaises(WireError):
                update(h, 70, 88, 1, [(0, change)])
            self.assertEqual(h.entries[0]["invalidated_at"], 70)
        h = History()
        update(h, 60, 80, 1, [(0, self.first)])
        update(h, 70, 88, 0, [])
        with self.assertRaises(WireError):
            update(h, 90, 96, 1, [(0, self.first)])

    def test_scope_boundaries_and_no_future_or_ended_sample(self):
        h = self.history
        update(h, 60, 100, 1, [(0, self.first)])
        update(h, 70, 150, 0, [])
        cp = History(0)
        update(cp, 60, 130, 1, [(0, f.item(source=0))])
        copy = cp.entries[0]
        self.assertEqual(comparison(copy, h.entries), {"entry_index": 0, "causer_cleared": True})
        self.assertEqual(comparison(copy | {"values": h.entries[0]["values"]}, h.entries)["causer_cleared"], False)
        self.assertIsNone(comparison(copy, h.entries * 2))
        for k, value in (("actor_net_guid", 202), ("object_net_guid", 222),
                         ("time_ms", 99), ("time_ms", 151)):
            self.assertIsNone(comparison(copy | {k: value}, h.entries))
        for k in ("EffectID", "BlindId", "StartNetMovementTime", "BlindConfig", "InitialDuration", "CausingActor"):
            self.assertIsNone(comparison(copy | {"values": copy["values"] | {k: 10}}, h.entries))
        update(cp, 80, 134, 0, [])
        self.assertEqual(h.entries[0]["end"]["time_ms"], 150)
        with self.assertRaises(WireError):
            cp.apply(90, f.parent(t=140, packet=140), {"size": 0, "writes": {}})
