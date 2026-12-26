"""Check the prediction against the observed ID without using it as a join key."""
from __future__ import annotations

import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
import aim_history
from aim_history import Snapshots, allocations, records
from aim_targets import Decoder, grouped
from movement_evidence import Actors
from test_aim_targets import BODY, BUILD, GUIDS, declarations, fields, opens


def reader(scope=None, data=GUIDS):
    return Decoder(BUILD, declarations(), data, Actors(opens()), scope)


def captured(rows=None):
    pairs = fields(BODY, 7) + fields(code=60, first=23) if rows is None else rows
    return list(records(reader(), grouped(pairs)))


def sample(i, code=None):
    return {"actor_net_guid": i * 2 + 20, "first_row_ordinal": 11 + i * 3,
            "registration": {"target_id": i if code is None else code}, "status": "decoded",
            "channel_index": i + 3, "time_ms": i * 10, "packet_id": i * 5}


def close(i, tm, pk, ch=None):
    return {"actor_net_guid": i * 2 + 20, "event": "close", "time_ms": tm, "packet_id": pk,
            "channel_index": i + 3 if ch is None else ch}


class TargetHistoryTests(unittest.TestCase):
    def test_simultaneous_ids_are_a_set_even_when_actor_order_differs(self):
        a, b, c = sample(0, 1), sample(1, 0), sample(2)
        b.update(time_ms=0)
        ticks = list(aim_history.allocation_ticks([b, c, a], Actors([])))
        first, second = ticks
        self.assertEqual((first["time_ms"], first["first_packet_id"], first["start"]), (0, 0, 0))
        self.assertEqual(first["first_row_ordinals"], [11, 14])
        self.assertEqual(first["target_ids"], [1, 0])
        self.assertEqual(first["predicted"], [0, 1])
        self.assertTrue(first["agrees"])
        self.assertFalse(first["order_agrees"])
        self.assertTrue(first["without_skips_agrees"])
        self.assertEqual((second["start"], second["predicted"], second["agrees"]), (2, [2], True))
        self.assertEqual(second["first_row_ordinals"], [17])

    def test_unresolved_batch_needs_an_observed_singleton_to_resume(self):
        rows = [sample(0, 2), dict(sample(1, 2), time_ms=0), sample(2, 4), sample(3, 5), sample(4, 9),
                sample(5, 10)]
        a, b, c, d, e = aim_history.allocation_ticks(rows, Actors([]))
        self.assertEqual((a["target_ids"], a["predicted"], a["agrees"]), ([2, 2], [0, 1], False))
        self.assertEqual((a["missing"], a["unexpected"]), ([0, 1], [2, 2]))
        for name in ("agrees", "predicted", "start", "without_skips_agrees", "order_agrees",
                     "skipped", "missing", "unexpected"):
            self.assertIsNone(b[name], name)
        self.assertEqual((c["start"], c["agrees"]), (5, True))
        self.assertEqual((d["missing"], d["unexpected"], d["agrees"]), ([6], [9], False))
        self.assertEqual((e["start"], e["agrees"]), (10, True))
        self.assertEqual(list(aim_history.allocation_ticks([*rows, {"status": "aim_missing"}], Actors([]))), [])

    def test_reuse_needs_a_close_before_the_first_packet_of_the_batch(self):
        rows = [sample(i) for i in range(255)]
        rows += [dict(sample(255, 3), packet_id=1300), dict(sample(256, 1), packet_id=1280, time_ms=2550)]
        actors = Actors([close(0, 2550, 1280), close(1, 2550, 1279), close(2, 2550, 1281),
                         close(3, 2549, 1270)])
        last = list(aim_history.allocation_ticks(rows, actors))[-1]
        self.assertEqual((last["first_packet_id"], last["start"], last["predicted"]), (1280, 0, [1, 3]))
        self.assertEqual([r["target_id"] for r in last["skipped"]], [0, 2])
        self.assertEqual([r["close_packet_id"] for r in last["skipped"]], [1280, 1281])
        self.assertEqual((last["agrees"], last["order_agrees"], last["without_skips_agrees"]),
                         (True, False, False))

    def test_retirement_uses_the_channel_in_force_after_each_wake(self):
        rows = [sample(i) for i in range(255)] + [sample(255, 0)]
        opened = dict(close(0, 0, 0), event="open", class_path=BODY)
        events = [opened, dict(opened, event="dormant", time_ms=100, packet_id=11),
                  dict(opened, time_ms=150, packet_id=12, channel_index=500),
                  dict(opened, event="dormant", time_ms=200, packet_id=15, channel_index=500),
                  dict(opened, time_ms=230, packet_id=16, channel_index=54)]
        for channel in (3, 500, 54):
            actors = Actors([*events, close(0, 2510, 1267, ch=channel)])
            last = list(allocations(rows, actors))[-1]
            batch = list(aim_history.allocation_ticks(rows, actors))[-1]
            with self.subTest(channel=channel):
                self.assertEqual(last["previous_use"]["closed_before"], channel == 54)
                self.assertEqual(last["predicted"], 0 if channel == 54 else None)
                self.assertEqual(batch["predicted"], [0] if channel == 54 else [])

    def test_tick_never_allocates_twice_or_releases_a_live_duplicate(self):
        full = [sample(i) for i in range(255)] + [sample(255, 1)]
        last = list(aim_history.allocation_ticks(full, Actors([])))[-1]
        self.assertEqual((last["agrees"], last["predicted"], last["unexpected"]), (False, [], [1]))
        self.assertEqual(len(last["skipped"]), 255)
        rows = [sample(0), dict(sample(1, 0), time_ms=0), sample(2, 254), sample(3, 1)]
        last = list(aim_history.allocation_ticks(rows, Actors([close(1, 13, 7)])))[-1]
        self.assertEqual(last["predicted"], [1])
        self.assertEqual([r["actor_net_guid"] for r in last["skipped"]], [20])

    def test_missing_seeker_window_also_interrupts_the_sequence(self):
        data = {**GUIDS, 402: ("AimToolingSkeletalTarget", 400)}
        rows = list(records(reader(data=data), grouped(fields(BODY) + fields(first=23))))
        self.assertEqual([r["status"] for r in rows], ["decoded", "decoded", "aim_missing"])
        self.assertEqual(rows[-1]["object_net_guid"], 402)
        self.assertEqual(list(allocations(rows, Actors(opens()))), [])

    def test_all_windows_and_fully_missing_registration(self):
        first, second = captured()
        self.assertEqual((first["first_row_ordinal"], first["last_row_ordinal"]), (20, 22))
        self.assertEqual((second["first_row_ordinal"], second["last_row_ordinal"]), (23, 26))
        for r, (_, raw) in zip(first["windows"] + second["windows"], fields(BODY, 7) + fields(code=60, first=23),
                               strict=True):
            self.assertEqual(r["raw_bits_hex"], raw["raw_bits"].hex())
            for key in ("handle", "field_name", "compatible_checksum", "bit_count"):
                self.assertEqual(r[key], raw[key])
        seen, missing = captured(fields(BODY, 7))
        self.assertEqual(seen, first)
        self.assertEqual(missing, dict(status="aim_missing", actor_net_guid=300, component_path="PMAimToolingPointsTarget",
                                       object_net_guid=302, registration=None, windows=[], checkpoint_index=None))
        self.assertEqual(list(allocations((seen, missing), Actors([]))), [])
        self.assertEqual(len(captured([])), 2)

    def test_malformed_and_duplicate_sources_are_never_used(self):
        pairs = fields()
        pairs[-1][1]["bit_count"] = 7
        bad, _ = captured(pairs)
        self.assertEqual(bad["status"], "aim_byte")
        self.assertIsNone(bad["registration"])
        self.assertEqual([w["physical_row_ordinal"] for w in bad["windows"]], [20, 21, 22, 23])
        self.assertEqual(bad["windows"][-1]["raw_bits_hex"], "00")
        self.assertEqual(list(allocations([bad], Actors([]))), [])
        rows = captured(fields(BODY, 7) + fields(first=23) + fields(BODY, 7, first=27))
        self.assertEqual([q["status"] for q in rows], ["aim_duplicate", "decoded", "aim_duplicate"])
        self.assertIsNone(Snapshots(rows, Actors([])).compare(captured()[0]))
        self.assertIsNone(Snapshots(captured(), Actors([])).compare(rows[0]))
        data = {**GUIDS, 402: ("PMAimToolingTarget", 200)}
        pairs = [(j, dict(r, object_net_guid=402)) for j, r in fields(BODY, 3, first=23)]
        rows = list(records(reader(data=data), grouped(fields(BODY) + pairs)))
        self.assertEqual([q["status"] for q in rows], ["aim_duplicate", "aim_duplicate", "aim_missing"])
        # A damaged second actor can claim another actor's component.
        other = [(j, dict(r, object_net_guid=202)) for j, r in fields(first=23)]
        rows = captured(fields(BODY) + other)
        self.assertEqual([q["status"] for q in rows], ["aim_duplicate", "aim_component", "aim_missing"])

    def test_tick_sort_actual_advancement_and_negative_controls(self):
        src = [sample(0), sample(2), sample(1), sample(3, 8), sample(4, 9)]
        src[2]["time_ms"] = src[1]["time_ms"]
        src[2]["packet_id"] = src[1]["packet_id"] + 1
        src[-1]["actor_net_guid"] = 2
        cells = list(allocations(src, Actors([])))
        self.assertEqual([x["arrival_index"] for x in cells], [0, 2, 1, 3, 4])
        self.assertEqual([x["comparison_index"] for x in cells], list(range(5)))
        self.assertEqual([x["predicted"] for x in cells], [0, 1, 2, 3, 9])
        self.assertEqual([x["agrees"] for x in cells], [True, True, True, False, True])
        self.assertEqual([x["target_id"] for x in cells], [0, 1, 2, 8, 9])
        self.assertEqual(cells[1]["first_row_ordinal"], 14)
        self.assertEqual(cells[1]["arrival_mod_256"], 2)

    def test_reuse_skips_still_open_ids_and_resumes_after_a_gap(self):
        src = [sample(i) for i in range(255)] + [sample(255, 6), sample(256, 10)]
        actors = Actors([close(j, 2400, 1230) for j in (6, 10)])
        seq = list(allocations(src, actors))
        self.assertTrue(all(x["agrees"] for x in seq))
        a, b = seq[-2:]
        self.assertEqual((a["without_skips"], b["without_skips"]), (0, 7))
        self.assertEqual((a["arrival_mod_256"], b["arrival_mod_256"]), (255, 0))
        self.assertEqual([x["target_id"] for x in a["skipped"]], list(range(6)))
        self.assertEqual([x["target_id"] for x in b["skipped"]], [7, 8, 9])
        self.assertIsNone(a["skipped"][0]["close_ordinal"])
        self.assertEqual(a["previous_use"], dict(actor_net_guid=32, first_row_ordinal=29, target_id=6,
                                                 closed_before=True, close_ordinal=0, close_ms=2400,
                                                 close_packet_id=1230))
        self.assertEqual(b["previous_use"]["close_ordinal"], 1)

    def test_no_free_entry_without_a_prior_compatible_close(self):
        src = [sample(i) for i in range(255)] + [sample(255, 6)]
        for event in (close(6, 2550, 1275), close(6, 2551, 1270), close(6, 2550, 1274, ch=4),
                      close(6, 59, 1270), close(6, 2550, 29)):
            with self.subTest(event=event):
                tail = list(allocations(src, Actors([event])))[-1]
                self.assertIsNone(tail["predicted"])
                self.assertFalse(tail["agrees"])
                self.assertEqual(len(tail["skipped"]), 255)
                self.assertFalse(tail["previous_use"]["closed_before"])
        right = list(allocations(src, Actors([close(6, 2550, 1274)])))[-1]
        self.assertEqual(right["predicted"], 6)
        self.assertTrue(right["previous_use"]["closed_before"])

    def test_snapshot_matches_actor_component_and_lifetime_before_comparing_code(self):
        main = captured()
        ref = Snapshots(main, Actors([dict(opens()[0], event="close", time_ms=99)]))
        sub = {k: v for k, v in GUIDS.items() if v[1] == 200}
        snapshot, = records(reader(2, sub), grouped(fields(BODY, 7, scope=2)))
        got = ref.compare(dict(snapshot, time_ms=99, packet_id=1, channel_index=7))
        self.assertEqual(got, dict(first_row_ordinal=20, in_lifetime=True, target_id_agrees=True, component_agrees=True))
        for t in (89, 100):
            self.assertFalse(ref.compare(dict(snapshot, time_ms=t))["in_lifetime"])
        for kw in (dict(actor_net_guid=300), dict(object_net_guid=302)):
            self.assertIsNone(ref.compare(dict(snapshot, **kw)))
        old = snapshot["registration"]
        changed = dict(snapshot, registration=dict(old, target_id=60))
        self.assertEqual(ref.compare(changed), dict(got, target_id_agrees=False))
        for k in ("actor_class", "component_path", "parent_net_guid", "parent_path", "point_net_guid", "should_be_attached"):
            with self.subTest(k=k):
                record = dict(snapshot, registration=dict(old, **{k: "changed"}))
                self.assertEqual(ref.compare(record), dict(got, component_agrees=False))
        self.assertFalse(ref.compare(dict(snapshot, group_path="other"))["component_agrees"])


if __name__ == "__main__":
    unittest.main()
