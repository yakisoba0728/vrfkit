"""Counter unions, saved-frame cutoffs and independent flag evidence."""
from __future__ import annotations

import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
from ultimate_points import ACQUIRED, ACTIVE, HELD, History, claims, steps


def write(name, value, ms, i, actor=30, **extra):
    item = dict(field_name=name, value=value, time_ms=ms, physical_row_ordinal=i, packet_id=ms,
                actor_net_guid=actor, channel_index=7, status="decoded")
    item.update(extra)
    return item


def pair(held, acquired, ms=100, i=1, actor=30):
    return [write(HELD, held, ms, i, actor), write(ACQUIRED, acquired, ms, i+1, actor)]


class BalanceTests(unittest.TestCase):
    def test_net_zero_grant_and_removal_preserve_both_omissions(self):
        items = [*pair(4, 4), write(ACQUIRED, 12, 200, 3), write(HELD, 0, 300, 4), *pair(1, 13, 400, 5)]
        rows = list(steps(items))
        self.assertEqual([(r["held_delta"], r["grant"], r["removed"]) for r in rows],
                         [(4, 4, 0), (0, 8, 8), (-4, 0, 4), (1, 1, 0)])
        self.assertEqual([(r["held_present"], r["acquired_present"]) for r in rows],
                         [(True, True), (False, True), (True, False), (True, True)])
        self.assertEqual([r["zero_origin"] for r in rows], [True, False, False, False])
        self.assertEqual([r["half_grant"] for r in rows], [False, True, False, False])
        self.assertEqual([r["previous_row_ordinal"] for r in rows], [None, 2, 3, 4])
        self.assertEqual(sum(r["grant"] - r["removed"] for r in rows), rows[-1]["held"])

    def test_missing_or_invalid_baseline_resumes_only_after_a_complete_pair(self):
        for first in ([write(ACQUIRED, 4, 100, 1)], [write(HELD, 0, 100, 1)], pair(2, 4),
                      [write(HELD, None, 100, 1, status="bad")]):
            with self.subTest(first=first):
                a, b, c, d = steps([*first, write(HELD, 0, 200, 3), *pair(1, 7, 300, 4),
                                    write(HELD, 0, 400, 6)])
                self.assertEqual(a["status"], "invalid_operand" if first[0]["status"] == "bad" else "unseen_first_pair")
                self.assertEqual(b["status"], "unseen_first_pair")
                self.assertEqual(c["status"], "decoded")
                self.assertFalse(c["zero_origin"])
                self.assertIsNone(c["grant"])
                self.assertEqual(d["removed"], 1)

    def test_first_write_basis_never_infers_an_initial_grant(self):
        for acquired in (2, 9):
            rows = [*pair(2, acquired), *pair(1, acquired + 2, 200, 3)]
            initial, change = steps(rows, basis="first_write")
            self.assertEqual(initial["status"], "decoded")
            self.assertFalse(initial["zero_origin"])
            self.assertIsNone(initial["grant"])
            self.assertEqual((change["grant"], change["held_delta"], change["removed"]), (2, -1, 3))
            assumed = next(steps(rows))
            self.assertEqual(assumed["basis"], "conditional_zero")
            self.assertEqual(assumed["grant"], 2 if acquired == 2 else None)
        with self.assertRaisesRegex(ValueError, "basis"):
            list(steps(rows, basis="inferred"))

    def test_negative_grant_or_residual_keeps_the_signed_value_and_invalidates_carry(self):
        for change, grant, removed in ((pair(0, 3, 200, 3), -1, 3), ([write(HELD, 3, 200, 4)], 0, -1)):
            with self.subTest(change=change):
                seed = [*pair(4, 4), write(HELD, 2, 150, 3)] if grant == 0 else pair(4, 4)
                *_, error, tail = steps([*seed, *change, write(HELD, 1, 300, 5)])
                self.assertEqual((error["status"], error["grant"], error["removed"]),
                                 ("negative_residual", grant, removed))
                self.assertIsNone(tail["grant"])
                self.assertIsNone(tail["acquired"])

    def test_collisions_physical_gaps_and_regressions_are_not_balance_steps(self):
        a, b = pair(4, 4)
        for rows, reason in (([a, b, b], "timestamp_collision"), ([b, a], "nonadjacent_pair"),
                             ([a, dict(b, physical_row_ordinal=3)], "nonadjacent_pair"),
                             ([a, dict(b, packet_id=9)], "nonadjacent_pair"),
                             ([a, dict(b, packet_id=101)], "nonadjacent_pair"),
                             ([a, dict(b, channel_index=8)], "nonadjacent_pair"),
                             ([a, dict(b, channel_index=None)], "nonadjacent_pair"),
                             ([a, b, write(HELD, 2, 99, 3)], "counter_order"),
                             ([a, b, write(HELD, 2, 101, 2)], "counter_order"),
                             ([a, b, write(HELD, 2, 101, 3, packet_id=99)], "counter_order"),
                             (pair(10, 10), "point_range"), (pair(0, 0), "point_range"),
                             ([a, b, write(HELD, 5, 102, 3)], "point_range")):
            with self.subTest(rows=rows):
                row = list(steps(rows))[-1]
                self.assertEqual(row["status"], reason)
                self.assertIsNone(row["grant"])

    def test_interleaved_owners_cannot_supply_each_others_missing_counter(self):
        rows = list(steps([*pair(2, 2), *pair(3, 3, i=3, actor=90), write(HELD, 0, 120, 5),
                           write(ACQUIRED, 6, 120, 6, 90)]))
        self.assertEqual([(r["held"], r["acquired"]) for r in rows], [(2, 2), (3, 3), (0, 2), (3, 6)])


class EvidenceTests(unittest.TestCase):
    def test_next_millisecond_is_diagnostic_and_can_overshoot(self):
        before, after = write(HELD, 2, 1999, 4), write(HELD, 4, 2001, 5)
        saved = write(HELD, 4, 2000, 10)
        history = History([before, after], [])
        self.assertEqual(history.compare(saved), {
            "result": "cp_next_one", "through_row_ordinal": 4, "through_equal": False,
            "next_one_row_ordinal": 5, "next_one_equal": True, "overshoot": False})
        self.assertTrue(history.compare(dict(saved, value=2))["overshoot"])
        self.assertEqual(history.compare(dict(saved, time_ms=2001))["result"], "cp_exact")
        for edit in (dict(time_ms=2002), dict(actor_net_guid=90), dict(object_net_guid=4),
                     dict(status="invalid_operand")):
            self.assertEqual(History([before, dict(after, **edit)], []).compare(saved)["result"], "cp_gap")

    def test_next_frame_collisions_cannot_replace_primary_evidence_or_cross_owners(self):
        saved = write(HELD, 4, 2000, 20)
        for pair_values in ((3, 4), (4, 3)):
            for exact in (True, False):
                with self.subTest(order=pair_values, exact=exact):
                    rows = [write(HELD, 4 if exact else 2, 1999, 4),
                            write(HELD, pair_values[0], 2001, 5), write(HELD, 4, 2001, 6, actor=90),
                            write(HELD, pair_values[1], 2001, 7)]
                    history = History(rows, [])
                    self.assertEqual(history.compare(saved), {
                        "result": "cp_exact" if exact else "cp_gap", "through_row_ordinal": 4,
                        "through_equal": exact, "next_one_row_ordinal": 7, "next_one_equal": False,
                        "overshoot": exact})
                    self.assertEqual(history.compare(dict(saved, actor_net_guid=90)), {
                        "result": "cp_next_one", "through_row_ordinal": None, "through_equal": False,
                        "next_one_row_ordinal": 6, "next_one_equal": True, "overshoot": False})

    def test_out_of_order_acquired_counter_disqualifies_only_its_owners_decrease(self):
        rows = [*pair(4, 4), *pair(4, 4, i=3, actor=90), write(HELD, 0, 200, 5),
                write(HELD, 0, 200, 6, actor=90), write(ACTIVE, True, 201, 7)]
        def evidence(history, actor):
            proof = history.corroborate(actor, 180)
            return proof["held_decrease_row_ordinals"], proof["true_row_ordinals"], proof["corroborated"]

        baseline = History(rows, steps(rows))
        self.assertEqual(evidence(baseline, 30), ([5], [7], True))
        rows.append(write(ACQUIRED, 5, 210, 8, packet_id=99))
        history = History(rows, steps(rows))
        self.assertEqual(evidence(history, 30), ([], [7], True))
        self.assertEqual(evidence(history, 90), ([6], [], False))

    def test_ambiguous_or_disordered_flags_cannot_confirm_events_or_saved_values(self):
        a = write(ACTIVE, True, 100, 10)
        for edit in (dict(packet_id=99), dict(physical_row_ordinal=10), dict(time_ms=99), dict(time_ms=100)):
            with self.subTest(edit=edit):
                b = dict(write(ACTIVE, True, 105, 11), **edit)
                h = History([a, b], [])
                self.assertFalse(h.corroborate(30, 101)["corroborated"])
                self.assertFalse(h.compare(a)["through_equal"])
                self.assertEqual(list(h.spans([])), [])

    def test_true_spans_keep_repeated_uses_and_unmatched_open_or_interrupted_flags(self):
        flags = [write(ACTIVE, True, 100, 1), write(ACTIVE, True, 120, 2), write(ACTIVE, False, 150, 3),
                 write(ACTIVE, True, 300, 4), write(ACTIVE, None, 310, 5, status="bad"),
                 write(ACTIVE, True, 500, 6), write(ACTIVE, False, 510, 7),
                 write(ACTIVE, True, 600, 8)]
        history = History(flags, [])
        events = [dict(status="decoded", player_state_net_guid=30, time_ms=t, event_row_ordinal=i)
                  for i, t in enumerate((49, 50, 150, 151, 309, 310, 5010))]
        events.append(dict(status="rejected"))
        a, b, c, d = history.spans(events)
        self.assertEqual((a["start_ms"], a["end_ms"], a["event_row_ordinals"]), (100, 150, [1, 2]))
        self.assertEqual((a["association_lead_ms"], a["association_through_ms"]), (50, 150))
        self.assertEqual(a["active_event_row_ordinals"], [])
        self.assertEqual(b["active_event_row_ordinals"], [4])
        self.assertEqual(d["active_event_row_ordinals"], [6])
        self.assertEqual((b["end_ms"], b["interrupted"], b["event_row_ordinals"]), (None, True, [4]))
        self.assertEqual(c["event_row_ordinals"], [])
        self.assertEqual((d["end_ms"], d["interrupted"], d["event_row_ordinals"]), (None, False, [6]))

    def test_control_boundary_keeps_the_prior_flag_but_applies_a_same_time_reset(self):
        rows = [write(ACTIVE, True, 100, 1), write(ACTIVE, False, 200, 2), write(ACTIVE, True, 701, 3)]
        history = History(rows, [])
        match = history.corroborate(30, 200, delay=500)
        self.assertTrue(match["prior_flag"])
        self.assertEqual(match["prior_flag_row_ordinal"], 1)
        self.assertFalse(match["flag_at_start"])
        self.assertEqual(match["flag_at_start_row_ordinal"], 2)
        self.assertFalse(match["corroborated"])
        self.assertEqual((match["flag_window_ms"], match["held_decrease_window_ms"]), (500, 50))
        events = [dict(status="decoded", player_state_net_guid=30, time_ms=t, event_row_ordinal=i)
                  for i, t in enumerate((100, 199, 200))]
        span = next(history.spans(events))
        self.assertEqual(span["event_row_ordinals"], [0, 1, 2])
        self.assertEqual(span["active_event_row_ordinals"], [0, 1])
        self.assertTrue(history.corroborate(30, 199)["corroborated"])
        self.assertTrue(history.corroborate(30, 201, delay=500)["corroborated"])
        for extra in (write(ACTIVE, True, 200, 4), write(ACTIVE, None, 200, 4, status="bad")):
            result = History([*rows[:2], extra], []).corroborate(30, 200)
            self.assertIsNone(result["flag_at_start"])
            self.assertFalse(result["corroborated"])

    def test_flag_and_debit_windows_remain_distinct_and_never_consume_each_other(self):
        rows = [*pair(4, 4), write(HELD, 0, 200, 3), write(ACTIVE, True, 300, 4)]
        history = History(rows, steps(rows))
        early = history.corroborate(30, 150)
        self.assertFalse(early["corroborated"])
        self.assertEqual(early["held_decrease_row_ordinals"], [3])
        self.assertEqual(history.corroborate(30, 149, delay=500)["held_decrease_row_ordinals"], [])
        self.assertTrue(history.corroborate(30, 150, delay=500)["corroborated"])
        self.assertEqual(history.corroborate(30, 250)["true_row_ordinals"], [4])
        self.assertIsNone(history.corroborate(30, 300)["prior_flag"])
        self.assertTrue(history.corroborate(30, 301)["prior_flag"])
        self.assertFalse(history.corroborate(90, 301)["corroborated"])
        self.assertEqual(claims([dict(status="decoded", evidence=early)] * 3 + [dict(status="bad")]), 2)
