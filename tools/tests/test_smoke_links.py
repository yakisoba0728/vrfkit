"""Order, ownership and ambiguity tests across three independent histories."""
from __future__ import annotations

import unittest

import test_smoke_fields as f
import smoke_links as links
from wire_bits import WireError


def row(i, t=200, value=0, **other):
    return dict(physical_row_ordinal=i, time_ms=t, packet_id=t // 5, actor_net_guid=20, value=value,
                status="decoded", **other)


def machine(i, t, state, *, toggle=False, obj=None):
    component = "TargetingToggle_StateMachine" if toggle else "EquippableStateMachine"
    return row(i, t, 28 if toggle else 26, field_name=f.CURRENT, class_path=f.ITEM, state_path=state,
               component_path=component, object_net_guid=obj or (24 if toggle else 22))


def clock(i, t, obj=22, value=50.):
    return row(i, t, value, field_name=f.START, object_net_guid=obj)


def pose(i, t, held):
    return dict(row(i, t, held, field_name="bCrouchHeld"), actor_net_guid=10)


def charge(i, t, value=.5):
    return row(i, t, value, field_name="CurrentCharge")


def spend(i=39, t=200, delta=-1):
    return row(i, t, 1+delta, field_name="AuthResourceAmount", difference=delta)


def observations():
    return [clock(2, 30), machine(5, 50, "EquipDelayState"), clock(6, 50, value=49.85),
            pose(9, 100, True), machine(30, 200, "UnequipDelayState"), clock(32, 200),
            machine(34, 200, "TargetingToggle_WaitForUnequip", toggle=True), clock(35, 200, 24),
            pose(38, 200, False)]


def model(rows=None, owners=None, resources=None):
    return links.Machines(f.roster().actors, observations() if rows is None else rows,
                          [row(1, 20, 10)] if owners is None else owners,
                          [charge(8, 80), spend()] if resources is None else resources)


def released(*args, **kw):
    item, = model(*args, **kw).releases
    return item


def cast(index=0, ms=200, who=10, slot=5):
    return dict(cast_index=index, first_seen_ms=ms, actor_net_guid=who, source_character_net_guid=who,
                values={"slot": slot})


class SmokeLinks(unittest.TestCase):
    def test_item_machine_then_toggle_then_counter(self):
        data = model(resources=[charge(8, 80), charge(28, 192), charge(33, 200), spend(39, 263), spend(45, 271, 1)])
        r, = data.releases
        self.assertEqual(len(data.states), 3)
        self.assertEqual((r["physical_row_ordinal"], r["clock_row_ordinal"], r["seconds"]), (30, 32, 50.))
        self.assertEqual((r["toggle_row_ordinal"], r["toggle_clock_row_ordinal"]), (34, 35))
        self.assertTrue(r["paired"])
        self.assertEqual((r["equip_row_ordinal"], r["charge_row_ordinal"]), (5, 28))
        self.assertEqual((r["owner_row_ordinal"], r["character_net_guid"]), (1, 10))
        self.assertEqual(r["amount_rows"], [39, 45])
        self.assertEqual((r["spend_row_ordinal"], r["spend_lag_ms"]), (39, 63))
        self.assertEqual(r["pose"]["last_hold_ordinal"], 9)
        self.assertEqual(r["pose"]["pose_ticks"], 13)
        self.assertEqual(r["status"], "decoded")
        self.assertEqual(r["component"], "EquippableStateMachine")
        self.assertEqual([v["object_net_guid"] for v in data.states], [22, 22, 24])

    def test_clocks_cannot_cross_objects_packets_or_duplicate_states(self):
        rows = observations()
        for patch in ({"packet_id": 39}, {"object_net_guid": 24}, {"status": "bad"},
                      {"time_ms": 201}, {"physical_row_ordinal": 33}, {"physical_row_ordinal": 29}):
            v = released([*rows[:5], rows[5] | patch, *rows[6:]])
            self.assertIsNone(v["seconds"])
            self.assertNotEqual(v["status"], "decoded")
            self.assertFalse(v["paired"])
        for extra in (clock(31, 200), machine(31, 200, "InactiveState")):
            case = [*rows[:5], extra, *rows[5:]]
            z = model(case)
            self.assertFalse(z.releases[0]["paired"])
            self.assertIsNone(z.states[1]["seconds"])
        self.assertFalse(released(rows[:5] + rows[6:])["paired"])
        self.assertFalse(released(rows[:6] + rows[8:])["paired"])

    def test_mismatched_toggle_stays_separate(self):
        rows = observations()
        for j, patch in ((6, {"state_path": "TargetingToggle_NormalMode"}), (6, {"object_net_guid": 22}),
                         (6, {"packet_id": 41}), (6, {"time_ms": 201}), (7, {"value": 50.001})):
            q = rows.copy()
            q[j] = q[j] | patch
            self.assertFalse(released(q)["paired"])
        early = [*rows[:4], machine(25, 200, "TargetingToggle_WaitForUnequip", toggle=True),
                 clock(26, 200, 24), *rows[4:6]]
        self.assertFalse(released(early)["paired"])
        self.assertFalse(released(owners=[row(1, 20, 10), row(33, 200, 0)])["paired"])

    def test_no_lookahead_or_resurrection_of_a_prior_owner(self):
        before, future = row(1, 20, 10), row(31, 200, 10)
        for source in ([], [future], [before, row(28, 190, 0), future], [before, row(28, 190, 50)],
                       [before, row(28, 190, 30)], [before, row(28, 190, None)]):
            r = released(owners=source)
            for k in ("character_net_guid", "pose", "equip_row_ordinal", "charge_row_ordinal"):
                self.assertIsNone(r[k])
            self.assertFalse(r["paired"])
        r = released(owners=[before, row(14, 145, 10)])
        self.assertEqual(r["owner_row_ordinal"], 14)
        self.assertIsNone(r["equip_row_ordinal"])
        self.assertIsNone(r["charge_row_ordinal"])

    def test_window_ends_on_loss_of_equip_or_first_amount(self):
        rows = observations()
        for broken in (rows[:2] + rows[3:], rows[:4] + [machine(20, 160, "RespondToEventState_StartCast")] + rows[4:]):
            r = released(broken)
            self.assertIsNone(r["equip_row_ordinal"])
            self.assertIsNone(r["charge_row_ordinal"])
        first, second = model(rows + [machine(48, 300, "UnequipDelayState"), clock(50, 300)]).releases
        self.assertIsNotNone(first["equip_row_ordinal"])
        self.assertIsNone(second["equip_row_ordinal"])
        self.assertIsNone(second["charge_row_ordinal"])
        for name in ("InactiveState", "UnequipState", None):
            patch = [machine(20, 160, name), clock(21, 160)]
            r = released(rows[:4] + patch + rows[4:])
            self.assertIsNone(r["equip_row_ordinal"])
            self.assertIsNone(r["charge_row_ordinal"])
        self.assertIsNone(released([rows[0], *rows[3:]])["charge_row_ordinal"])
        self.assertIsNone(released(resources=[charge(3, 40), charge(40, 200)])["charge_row_ordinal"])
        self.assertIsNone(released(resources=[spend(28), spend(39, 281)])["spend_row_ordinal"])
        self.assertIsNone(released(resources=[spend(39, 199)])["spend_row_ordinal"])
        self.assertIsNone(released(resources=[spend(39, 200, 1), spend(50, 208)])["spend_row_ordinal"])
        self.assertEqual(released(resources=[spend(39, 280)])["spend_lag_ms"], 80)
        again = model(rows + [machine(44, 300, "Reactivate_ReactivateTimeState"), clock(45, 300)])
        self.assertEqual(again.reactivations[20][0]["physical_row_ordinal"], 44)

    def test_spend_and_charge_must_be_between_the_same_physical_and_packet_boundaries(self):
        for charge_row in (charge(7, 49), charge(7, 80) | {"packet_id": 9}, charge(5, 50)):
            with self.subTest(charge=charge_row):
                self.assertIsNone(released(resources=[charge_row])["charge_row_ordinal"])
        for earlier in (spend(31, 199), spend(31, 201) | {"packet_id": 39}):
            result = released(resources=[earlier, spend(39, 210)])
            with self.subTest(earlier=earlier):
                self.assertIsNone(result["spend_row_ordinal"])
                self.assertIsNone(result["spend_lag_ms"])
        matched = released(resources=[charge(7, 50), spend(31, 200)])
        self.assertEqual((matched["charge_row_ordinal"], matched["spend_row_ordinal"]), (7, 31))

    def test_order_barriers(self):
        a, b = row(1, 20, 10), row(2, 25, 10)
        for change in (dict(time_ms=18), dict(packet_id=3), dict(physical_row_ordinal=1)):
            with self.assertRaises(WireError):
                model(owners=[a, b | change])
        with self.assertRaises(WireError):
            model([observations()[1] | {"component_path": "Other"}])
        with self.assertRaises(WireError):
            model(list(reversed(observations())))
        with self.assertRaises(WireError):
            model(resources=[charge(20, 180), charge(18, 170)])

    def test_bounded_cast_window_and_shifted_comparison(self):
        r = released()
        casts = [cast(0, 950), cast(1, 199), cast(2, 951), cast(3, 2200), cast(4, 2950), cast(5, 2951),
                 cast(6, 200, 40), cast(7, 200, 10, 6), cast(8) | {"actor_net_guid": 40}]
        points = [dict(cast_index=j, parent_row_ordinal=i) for j, i in ((0, 50), (1, 60), (0, 70))]
        index = links.CastLinks(casts, points, [r])
        self.assertEqual(index.compare(r), dict(casts=[0], shifted_casts=[3, 4], cast_index=0, cast_lag_ms=750,
                                               placement_parents=[50, 70]))
        unbound = released(owners=[])
        self.assertEqual(links.CastLinks([cast(1, 200, None)], [], [unbound]).compare(unbound)["casts"], [])

    def test_neither_direction_breaks_a_tie(self):
        r = released()
        later = r | {"physical_row_ordinal": 70, "time_ms": 500}
        for commands in ([r], [r, later]):
            casts = [cast(1, 600), cast(2, 400)] if len(commands) == 1 else [cast(1, 600)]
            index = links.CastLinks(casts, [], commands)
            self.assertEqual(index.observed[1], [q["physical_row_ordinal"] for q in commands])
            for event in commands:
                z = index.compare(event)
                self.assertEqual(z["casts"], [v["cast_index"] for v in casts])
                self.assertIsNone(z["cast_index"])
                self.assertIsNone(z["cast_lag_ms"])
                self.assertEqual(z["placement_parents"], [])
