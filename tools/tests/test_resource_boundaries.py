"""Post-death limits can be restored at a checkpoint before the main write."""
from __future__ import annotations

import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
from form_fixtures import ITEM, Scene, owner, write
from resource_boundaries import annotate
from test_resource_history import saved
from test_resource_respawns import respawn


def results(scene):
    before = scene.snapshots()
    return annotate(before, scene.context, scene.history, scene.limits)


class BoundaryTests(unittest.TestCase):
    def test_pair_must_preserve_both_comparisons_and_the_original_raw_values(self):
        s = Scene()
        rows = s.snapshots()
        linked = annotate(rows, s.context, s.history, s.limits)
        self.assertEqual([r["status"] for r in rows],
                         ["decoded", "resource_snapshot_bits", "decoded", "resource_snapshot_bits"])
        self.assertEqual([r["status"] for r in linked], ["decoded"]*4)
        for j, row in enumerate(linked):
            self.assertEqual(row["main"], rows[j]["main"])
            self.assertEqual(row["raw_bits_hex"], rows[j]["raw_bits_hex"])
            if j % 2:
                self.assertFalse(row["main"]["through_equal"])
                self.assertEqual(row["comparison_status"], "resource_snapshot_bits")
                self.assertEqual(row["boundary"], dict(form_net_guid=150, close_ordinal=3, clear_owner_row=34,
                                 return_owner_row=53, respawn_row=51, round_event_row=3, death_event_row=2,
                                 limit_row=19, restore_row=57, restore_delay_ms=112, restored_field_row=56+j))
            else:
                self.assertEqual(row, rows[j])

    def test_temporary_zero_and_no_amount_rewrite(self):
        s = Scene()
        s.fields = [x for x in s.fields if x["physical_row_ordinal"] != 56]
        s.fields.insert(3, write(13, 6, 0, 131, 10))
        s.saved[3:] = [saved(4, h=6, val=0, t=600, path=ITEM), saved(5, h=7, val=1, t=600, path=ITEM)]
        linked = results(s)
        self.assertEqual([r["status"] for r in linked], ["decoded"]*5)
        self.assertEqual([r["handle"] for r in linked if "boundary" in r], [3, 7])

    def assert_unresolved(self, scene):
        rows = scene.snapshots()
        self.assertTrue(any(r["status"] == "resource_snapshot_bits" for r in rows))
        self.assertEqual(annotate(rows, scene.context, scene.history, scene.limits), rows)

    def test_no_single_future_match_or_mixed_population(self):
        for change in ("wrong", "prior", "duplicate", "missing", "amount", "later", "packet", "id", "scope",
                       "order", "same_clock", "bad_bits", "bought"):
            s = Scene()
            if change in ("wrong", "prior"):
                s.saved[1] = saved(2, h=3, val=4 if change == "wrong" else 1, t=600, path=ITEM)
            elif change == "duplicate":
                s.saved.append(saved(5, h=5, val=1, t=600, path=ITEM))
            elif change == "missing":
                del s.saved[3]
            elif change == "amount":
                s.saved[0] = saved(1, h=2, val=1, t=600, path=ITEM)
            elif change == "later":
                s.saved[1]["time_ms"] += 1
            elif change == "packet":
                s.saved[0]["packet_id"] = 3
            elif change == "id":
                s.saved[2]["checkpoint_id"] = "different"
            elif change == "scope":
                s.saved[3]["checkpoint_index"] = 5
            elif change == "order":
                s.saved.reverse()
            elif change == "same_clock":
                s.fields.insert(5, write(31, 7, 0, 600, 29))
            elif change == "bad_bits":
                s.saved[3]["raw_bits_hex"] = "02000000"
            else:
                s.saved[2] = saved(3, h=5, val=0, t=600, path=ITEM)
            with self.subTest(change=change):
                self.assert_unresolved(s)


    def test_receipts_cannot_be_mixed_after_comparison(self):
        for change in ("wrong_item", "prior_packet", "lower_allowance", "max_row", "early", "carried_purchase",
                       "invalid_return", "other_body", "prior_return", "round", "duplicate", "new_purchase"):
            s = Scene()
            before = s.snapshots()
            lo, hi = s.limits.changes
            if change == "wrong_item":
                hi["inventory"]["item_net_guid"] = 24
            elif change == "prior_packet":
                lo["limits"]["TotalChargesAllowedToPurchaseThisRound"]["same_packet"] = False
            elif change == "lower_allowance":
                lo["limits"]["TotalChargesAllowedToPurchaseThisRound"]["value"] = 1
            elif change == "max_row":
                hi["row_ordinal"] = 59
            elif change == "early":
                s.limits.forms[0]["restore_minus_close_ms"] = -30
            elif change == "carried_purchase":
                hi["limits"]["ChargesBoughtThisRound"]["same_packet"] = False
            elif change == "invalid_return":
                s.owners[2]["status"] = "bad"
            elif change == "other_body":
                s.owners[2]["value"] = 200
            elif change == "prior_return":
                s.owners[2]["time_ms"] -= 1
            elif change == "round":
                s.rounds[1]["time_ms"] = 600
            elif change == "duplicate":
                s.limits.forms *= 2
            else:
                hi["limits"]["ChargesBoughtThisRound"]["value"] = 1
            with self.subTest(change=change):
                self.assertEqual(annotate(before, s.context, s.history, s.limits), before)

    def test_each_counter_and_saved_reference_is_required(self):
        for change in ("amount", "purchase", "temporary", "status", "same", "through", "prior", "width"):
            s = Scene()
            if change == "amount":
                s.fields[0] = write(10, 2, 2, 131, 10)
                s.saved[0] = saved(1, h=2, val=2, t=600, path=ITEM)
            elif change == "purchase":
                s.fields[1] = write(11, 5, 0, 131, 10)
                s.saved[2] = saved(3, h=5, val=0, t=600, path=ITEM)
            elif change == "temporary":
                s.fields.insert(3, write(13, 6, 1, 131, 10))
                s.saved[3:] = [saved(4, h=6, val=1, t=600, path=ITEM), saved(5, h=7, val=1, t=600, path=ITEM)]
            before = s.snapshots()
            if change == "status":
                before[3]["status"] = "resource_snapshot_actor"
            elif change == "same":
                before[3]["main"]["rows_at_time"] = 1
            elif change == "through":
                before[3]["main"]["through_row_ordinal"] = 12
            elif change == "prior":
                s.history.rows[-1]["previous_row_ordinal"] = 12
            elif change == "width":
                before[3]["bit_count"] -= 1
            with self.subTest(change=change):
                self.assertEqual(annotate(before, s.context, s.history, s.limits), before)

    def test_uninterrupted_owner_form_and_new_life(self):
        for change in ("owner", "clear_time", "absent", "body", "return_packet", "invalid", "extra", "death",
                       "double_death", "closed", "slot", "round", "life", "dupe", "stale", "prior_round", "no_end"):
            s = Scene()
            if change == "owner":
                s.owners[1]["value"] = 100
            elif change == "clear_time":
                s.owners[1]["time_ms"] -= 1
            elif change == "absent":
                s.owners.pop(1)
            elif change == "body":
                s.owners[2]["value"] = 220
            elif change == "return_packet":
                s.owners[2]["packet_id"] -= 1
            elif change == "invalid":
                s.owners[1]["status"] = "rejected"
            elif change == "extra":
                s.owners.insert(2, owner(35, 611, 31, 0))
            elif change == "death":
                s.deaths.clear()
            elif change == "double_death":
                s.deaths[100].append((7, 179, 30))
            elif change == "closed":
                s.end["time_ms"] -= 1
            elif change == "slot":
                s.find = lambda a, b, r, i: dict(slot=4, item_net_guid=b)
            elif change == "round":
                s.rounds.clear()
            elif change == "life":
                s.lives.pop()
            elif change == "dupe":
                s.lives.append((52, respawn(712, 2, 46)))
            elif change == "stale":
                s.lives[-1] = (51, respawn(712, 0, 46))
            elif change == "prior_round":
                s.rounds[1]["time_ms"] = 713
            else:
                s.actors.pop()
            with self.subTest(change=change):
                self.assert_unresolved(s)

    def test_restore_must_write_both_limits_and_reset_the_purchase_count(self):
        for change in ("earlier_limit", "late", "other_value", "purchase", "same_value", "later_max", "barrier"):
            s = Scene()
            if change == "earlier_limit":
                s.fields.insert(5, write(22, 7, 0, 190, 16))
            elif change == "late":
                s.fields[-1] = write(59, 7, 1, 713, 48)
            elif change == "other_value":
                s.fields[-1] = write(59, 7, 2, 712, 47)
            elif change == "purchase":
                s.fields[-2] = write(58, 5, 1, 712, 47)
            elif change == "same_value":
                s.fields[3] = write(19, 3, 0)
            elif change == "later_max":
                s.fields.insert(5, write(30, 3, 1, 190, 16))
            else:
                s.fields.insert(5, dict(write(30, 7, 0, 610, 34), status="bad", value=None))
            with self.subTest(change=change):
                self.assert_unresolved(s)
