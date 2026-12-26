"""Only unique, reciprocal same-millisecond forms can bind a smoke limit."""
from __future__ import annotations

import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
from form_fixtures import Scene, actor, owner, write
from test_resource_respawns import FORM, ultimate


class FormTests(unittest.TestCase):
    def test_unregistered_open_form_does_not_borrow_a_nearby_death(self):
        scene = Scene()
        scene.actors.pop()
        scene.registrations.clear()
        result = scene.run()
        form, = result.forms
        self.assertEqual(form["open_ms"], 180)
        self.assertIsNone(form["close_ms"])
        self.assertEqual(form["player_state_rows"], [])
        self.assertIsNone(form["possession"])
        self.assertEqual(form["death_events"], [])
        self.assertEqual(form["limit_candidates"], [])
        self.assertEqual([r["value"] for r in result.changes], [1, 2])
        self.assertIsNone(form["restore_row"])

    def test_limit_and_restoration_are_separate_writes(self):
        result = Scene().run()
        self.assertEqual(len(result.changes), 2)
        low, high = result.changes
        self.assertEqual([v["row_ordinal"] for v in result.changes], [19, 57])
        self.assertEqual((low["value"], low["previous_value"]), (1, None))
        self.assertEqual(low["owner_row_ordinal"], 8)
        self.assertEqual(low["inventory"], dict(slot=5, item_net_guid=20))
        self.assertEqual(low["limits"]["MaxCharges"], dict(row_ordinal=19, value=1, same_packet=True))
        self.assertEqual(low["limits"]["TotalChargesAllowedToPurchaseThisRound"]["row_ordinal"], 20)
        self.assertFalse(low["limits"]["ChargesBoughtThisRound"]["same_packet"])
        self.assertIsNone(low["limits"]["CurrentTemporaryCharges"])
        self.assertEqual(high["previous_row_ordinal"], 19)
        self.assertEqual(high["owner_row_ordinal"], 53)
        form, = result.forms
        self.assertEqual((form["open_ms"], form["close_ms"]), (180, 600))
        self.assertEqual((form["open_ordinal"], form["close_ordinal"]), (2, 3))
        self.assertEqual(form["possession"]["source_body"]["character_net_guid"], 100)
        self.assertEqual(form["death_events"], [{"event_row_ordinal": 2, "lag_ms": 9}])
        self.assertEqual((form["shifted_death_events"], form["shifted_limits"]), ([], []))
        self.assertEqual((form["limit_candidates"], form["limit_row"], form["restore_row"]), ([19], 19, 57))
        self.assertEqual(form["restore_minus_close_ms"], 112)
        self.assertEqual(form["owner_changes"], [34, 53])
        self.assertEqual(form["restore_signals"]["respawn_rows"], [51])
        self.assertTrue(form["restore_signals"]["advanced"])
        self.assertEqual(form["round_starts"], [3])

    def test_respawn_while_form_still_open_keeps_shifted_controls(self):
        s = Scene()
        s.end.update(time_ms=900, packet_id=50)
        s.owners = s.owners[:1]
        s.rounds = s.rounds[:1]
        s.events.extend([(3, ultimate(711)), (4, ultimate(2712))])
        s.deaths[100].append((10, 2179, 44))
        form, = s.run().forms
        self.assertEqual(form["shifted_death_events"], [{"event_row_ordinal": 10, "lag_ms": 1}])
        self.assertEqual(form["restore_minus_close_ms"], -188)
        self.assertEqual(form["restore_signals"]["ultimate_rows"], [3])
        self.assertEqual(form["restore_signals"]["shifted_ultimate_rows"], [4])
        self.assertEqual(form["round_starts"], [])
        self.assertFalse(form["owner_changes"])
        s.actors.pop()
        form, = s.run().forms
        self.assertIsNone(form["close_ms"])
        self.assertIsNone(form["restore_minus_close_ms"])
        self.assertEqual(form["restore_row"], 57)

    def test_missing_or_nonunique_body_cannot_assign_a_limit(self):
        for change in ("missing", "duplicate", "conflict", "clock", "body", "owner", "slot", "late", "wrong_limit"):
            s = Scene()
            if change == "missing":
                s.registrations.clear()
            elif change == "duplicate":
                s.registrations *= 2
            elif change == "conflict":
                s.actors.append(s.start)
            elif change == "clock":
                s.start["time_ms"] -= 1
            elif change == "body":
                s.body["character_net_guid"] = 300
            elif change == "owner":
                s.owners[0]["value"] = 300
            elif change == "slot":
                s.slots = False
            elif change == "late":
                s.start["packet_id"] = 16
            else:
                s.fields[3] = write(19, 3, 2)
            with self.subTest(change=change):
                form, = s.run().forms
                self.assertIsNone(form["limit_row"])
                self.assertIsNone(form["restore_row"])
                self.assertIsNone(form["restore_signals"])

    def test_two_registered_forms_cannot_share_one_limit(self):
        s = Scene()
        s.actors.append(actor(170, FORM, 180, 13))
        second = dict(s.possession, pawn_net_guid=170, pawn_open_ordinal=4)
        s.registrations.append(dict(pawn_net_guid=170, player_state_row_ordinal=15, evidence=second))
        a, b = s.run().forms
        for item in (a, b):
            self.assertEqual(item["limit_candidates"], [19])
            self.assertIsNone(item["limit_row"])
            self.assertIsNone(item["restore_row"])

    def test_clear_ownership_future_and_bad_writes_never_bridge_changes(self):
        for mutate in ("rejected", "null", "future", "multiple", "dropped"):
            s = Scene()
            if mutate == "rejected":
                s.fields.insert(5, dict(write(30, 2, 1, 600, 31), status="bad", value=None))
            elif mutate == "null":
                s.owners.insert(1, owner(18, 180, 14, 0))
            elif mutate == "future":
                s.owners[0]["physical_row_ordinal"] = 20
            elif mutate == "multiple":
                s.fields.insert(5, write(30, 3, 1, 200, 18))
            else:
                s.fields = s.fields[:5]
            with self.subTest(mutate=mutate):
                form, = s.run().forms
                self.assertIsNone(form["restore_row"])
                self.assertIsNone(form["restore_signals"])

    def test_death_range_both_ends_and_shifted_limit(self):
        s = Scene()
        s.rounds.append(dict(event_row_ordinal=33, time_ms=720, round=2))
        s.deaths[100] = [(1, 129, 40), (2, 130, 40), (3, 180, 40), (4, 181, 40)]
        s.fields.append(write(70, 3, 1, 2180, 70))
        s.find = lambda *args: {"slot": 5}
        row, = s.run().forms
        self.assertEqual([e["lag_ms"] for e in row["death_events"]], [50, 0])
        self.assertEqual(row["shifted_limits"], [70])
        self.assertEqual(row["round_starts"], [3])

    def test_source_actor_and_opening_ordinal_are_independent_checks(self):
        s = Scene()
        s.actors[0] = actor(100, "unknown")
        self.assertIsNone(s.run().forms[0]["limit_row"])
        s = Scene()
        s.possession["pawn_open_ordinal"] = 55
        self.assertIsNone(s.run().forms[0]["possession"])
        s = Scene()
        s.end["channel_index"] = 1
        self.assertIsNone(s.run().forms[0]["possession"])
        s = Scene()
        s.actors[-2:] = [s.end, s.start]
        s.possession["pawn_open_ordinal"] = 3
        self.assertIsNone(s.run().forms[0]["possession"])

    def test_rejected_maximum_or_unrelated_item_is_never_a_change(self):
        for change in (dict(status="bad", value=None), dict(class_path="other")):
            s = Scene()
            s.fields[3].update(change)
            result = s.run()
            self.assertEqual([x["row_ordinal"] for x in result.changes], [57])
            self.assertIsNone(result.forms[0]["limit_row"])
