"""Cross-stream controls for grid, pulse, recipient and causer joins."""
import unittest
from unittest.mock import Mock

import support  # noqa: F401  (puts tools/ on sys.path)
from cellular_activity import Activity
from cellular_fixtures import OPEN, OPEN_PC, P
from movement_evidence import Actors


def record(i, actor=200, t=900, packet=9, *, event=None, **kw):
    return dict(first_row_ordinal=i, last_row_ordinal=i, time_ms=t, packet_id=packet, population="fields",
                actor_net_guid=actor, status="decoded", event=event) | kw


def pulse(i=100, flag=True, **kw):
    return record(i, event={"flag": flag}, **kw)


def step(i=90, actor=100, patch=200, **kw):
    return record(i, actor=actor, event={"patch_net_guid": patch, "recipient_net_guid": actor}, **kw)


def grid(i=10, **kw):
    return record(i, event={"id": i}, **kw)


def add(activity, i=50, patch=200, target=100, *, stamp=900, packet=9, channel=17, uid=12,
        path="Default__Debuff_Thorne_SlowField_C", events=(OPEN, OPEN_PC)):
    identity = {"actor_net_guid": target, "time_ms": stamp, "channel_index": channel,
                "packet_id": packet, "object_net_guid": 302}
    value = {"context": {"causer_net_guid": patch}, "definition_path": path, "replication_id": uid}
    return activity.effect(i, identity, value, Actors(events))


def compare(activity):
    moves = Mock()
    moves.bracket.return_value = None
    activity.compare(moves)
    return moves.bracket


class ActivityTests(unittest.TestCase):
    def test_millisecond_and_patch_both_matter_for_a_pulse(self):
        a, b, c, d = step(), step(91, actor=102), step(92, patch=202), step(93, t=899)
        x, y, z = pulse(), pulse(101, packet=10, flag=None), pulse(102, actor=202)
        rejected = pulse(103, status="bad")
        cp = step(94, population="checkpoint_fields")
        index = Activity({"pulses": [x, y, z, rejected], "footsteps": [a, b, c, d, cp]})
        self.assertEqual(index.patches, {200, 202})
        calls = compare(index)
        self.assertEqual(calls.call_count, 4)
        self.assertEqual(x["footstep_row_ordinals"], [90, 91])
        self.assertEqual(y["footstep_row_ordinals"], [90, 91])
        self.assertEqual(z["footstep_row_ordinals"], [92])
        self.assertNotIn("footstep_row_ordinals", rejected)
        self.assertNotIn("same_time_pulses", cp)
        self.assertEqual(a["same_time_pulses"], [{"physical_row_ordinal": 100, "later_packet": False, "flag": True},
                                                 {"physical_row_ordinal": 101, "later_packet": True, "flag": None}])
        self.assertEqual(d["same_time_pulses"], [])
        self.assertEqual(c["same_time_pulses"][0]["physical_row_ordinal"], 102)

    def test_a_damaged_or_disordered_update_prevents_fallback(self):
        for bad in ({"status": "bad"}, {"last_row_ordinal": 90}, {"packet": 10}, {"t": 901}):
            s = step()
            index = Activity({"grids": [grid(), grid(40, **bad)], "footsteps": [s]})
            compare(index)
            self.assertIsNone(s["grid_row_ordinal"], bad)
        shots = [step(), step(91, patch=202)]
        index = Activity({"grids": [grid(), grid(20), grid(30, actor=202),
                                    grid(50, population="checkpoint_fields"), grid(92)], "footsteps": shots})
        r = add(index, 19)
        self.assertEqual(r["grid_row_ordinal"], 10)
        self.assertEqual(r["patch_open_ordinal"], 0)
        self.assertEqual(r["target_open_ordinal"], 1)
        compare(index)
        self.assertEqual([v["grid_row_ordinal"] for v in shots], [20, 30])

    def test_a_grid_is_not_available_after_the_patch_closes(self):
        closed = dict(OPEN, event="close", class_path=None, packet_id=8, time_ms=875)
        history = Activity({"grids": [grid(t=810, packet=6)]})
        active = add(history, 40, stamp=825, packet=7, events=(OPEN, OPEN_PC, closed))
        expired = add(history, 50, events=(OPEN, OPEN_PC, closed))
        self.assertEqual((active["patch_open_ordinal"], active["grid_row_ordinal"]), (0, 10))
        self.assertIsNone(expired["patch_open_ordinal"])
        self.assertIsNone(expired["grid_row_ordinal"])

    def test_select_all_same_window_items_only_on_the_same_pair(self):
        shots = [step(), step(91, actor=102), step(92, patch=202)]
        index = Activity({"footsteps": shots})
        add(index, 40)
        add(index, 50, uid=11)
        add(index, 50, uid=13)
        add(index, 60, target=102, events=(OPEN, OPEN_PC | {"actor_net_guid": 102}))
        add(index, 70, patch=202, events=(OPEN | {"actor_net_guid": 202}, OPEN_PC))
        add(index, 90)
        compare(index)
        self.assertEqual(shots[0]["prior_debuffs"],
                         [{"physical_row_ordinal": 50, "replication_id": k, "time_ms": 900,
                           "packet_id": 9, "object_net_guid": 302} for k in (11, 13)])
        self.assertEqual(shots[1]["prior_debuffs"][0]["physical_row_ordinal"], 60)
        self.assertEqual(shots[2]["prior_debuffs"][0]["physical_row_ordinal"], 70)

    def test_preceding_position_alone_cannot_bind_a_slow_effect(self):
        for opts in (dict(stamp=901), dict(packet=10), dict(path="Buff"), dict(channel=18),
                     dict(events=(OPEN,)), dict(events=(OPEN_PC,)),
                     dict(events=(OPEN | {"class_path": P}, OPEN_PC)), dict(events=(OPEN, OPEN, OPEN_PC))):
            s = step()
            index = Activity({"footsteps": [s]})
            add(index, **opts)
            compare(index)
            self.assertEqual(s["prior_debuffs"], [], opts)
