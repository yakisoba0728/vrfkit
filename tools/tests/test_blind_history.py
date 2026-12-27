"""The same blind can move to another slot and lose its source reference."""
from __future__ import annotations

import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
import blind_fixtures as f
from blind_history import History, comparison
from wire_bits import WireError
from wire_fixtures import packed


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
        self.assertEqual(b["causer_clear"], {"time_ms": 1830, "packet_id": 1830, "parent_row_ordinal": 92})
        for cutoff in (1829, 1830, 1831):
            for causer in (426, 0):
                with self.subTest(cutoff=cutoff, causer=causer):
                    snapshot = dict(b, time_ms=cutoff, values=dict(b["values"], CausingActor=causer))
                    match = comparison(snapshot, h.entries)
                    if causer and cutoff >= 1830:
                        self.assertIsNone(match)
                    else:
                        self.assertEqual(match, {"entry_index": 1, "causer_cleared": causer == 0})
        update(h, 110, 1900, 1, [], extra=True)
        self.assertEqual(b["causer_clear"]["parent_row_ordinal"], 92)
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

    def test_single_slot_handoff_at_expiry_inherits_exactly_five_members(self):
        h = self.history
        update(h, 60, 80, 1, [(0, self.first)])
        replacement = f.item(1, 107, 430, 1.75, 6.)
        patch = {k: replacement[k] for k in (3, 4, 9, 11)}
        state = update(h, 101, 1831, 1, [(0, patch)])
        self.assertEqual(state["departures"], [0])
        self.assertEqual(state["items"][0]["kind"], "first")
        prior, fresh = h.entries
        self.assertEqual(prior["end"]["parent_row_ordinal"], fresh["first_parent_ordinal"])
        self.assertEqual((prior["values"]["BlindId"], prior["values"]["CausingActor"]), (0, 422))
        self.assertEqual((fresh["values"]["EffectID"], fresh["values"]["CausingActor"]), (107, 430))
        self.assertEqual(fresh["inherited"], dict(SourceID=60, bLocalEffect=60, bTransient=60,
                                                 InitialDuration=60, BlindConfig=60))
        self.assertEqual(prior["inherited"], {})
        cp = History(0)
        update(cp, 75, 2840, 1, [(0, f.item(1, 107, 0, 1.75, 6.))])
        self.assertEqual(comparison(cp.entries[0], h.entries), {"entry_index": 1, "causer_cleared": True})

    def test_sparse_handoff_requires_its_own_ids_source_clock_and_single_baseline(self):
        valid = f.item(1, 107, 430, 1.75, 6.)
        patch = {k: valid[k] for k in (3, 4, 9, 11)}
        changes = [{k: value for k, value in patch.items() if k != omit} for omit in patch]
        changes.extend([patch | {4: self.first[4]}, patch | {9: f.item(seconds=6. + 1/128)[9]},
                        patch | {11: self.first[11]}, patch | {11: f.item(source=0)[11]}, patch | {8: valid[8]}])
        for bad in changes:
            h = History()
            update(h, 60, 80, 1, [(0, self.first)])
            with self.assertRaises(WireError):
                update(h, 90, 1830, 1, [(0, dict(sorted(bad.items())))])
            self.assertEqual(h.entries[0]["invalidated_at"], 90)
        with self.assertRaises(WireError):
            update(History(), 90, 1830, 1, [(0, patch)])
        h = History()
        update(h, 60, 80, 2, [(0, self.first), (1, self.other)])
        with self.assertRaises(WireError):
            update(h, 90, 1830, 1, [(0, patch)])

        h = History()
        update(h, 60, 80, 1, [(0, self.first)])
        with self.assertRaises(WireError):
            update(h, 90, 1830, 2, [(0, patch), (1, self.other)])

    def test_config_switch_at_the_next_whole_tick(self):
        # 3.5 ticks of exposure expires on tick four.
        for ticks in (3, 4, 5):
            h = History()
            update(h, 60, 80, 1, [(0, f.item(duration=3.5/128))])
            new = f.item(2, 94, 432, 5/128, 4.25 + ticks/128)
            new[10] = f.member(packed(899), "value_i64", 899)
            patch = {k: new[k] for k in (3, 4, 8, 9, 10, 11)}
            if ticks != 4:
                with self.assertRaises(WireError):
                    update(h, 95, 111, 1, [(0, patch)])
                continue
            changed = update(h, 95, 111, 1, [(0, patch)])
            self.assertEqual(changed["max_initial"], 5/128)
            self.assertEqual(changed["departures"], [0])
            first, second = h.entries
            self.assertEqual(second["inherited"], {"SourceID": 60, "bLocalEffect": 60, "bTransient": 60})
            self.assertEqual((first["values"]["BlindConfig"], second["values"]["BlindConfig"]), (759, 899))
            self.assertEqual(second["values"]["InitialDuration"], 5/128)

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
