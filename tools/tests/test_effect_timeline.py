"""Collision, scope, manager and chronology controls for effect observations."""
from __future__ import annotations

import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
from effect_timeline import Timeline

PLAY = "MulticastPlayContinuousEffect"
CLIENT = PLAY + "FromClient"
STOP = "MulticastStopContinuousEffect"
LOC = "ReplayPlayContinuousEffectAtLocation"
END = "ReplayStopContinuousEffectAtLocation"
UPDATE = "MulticastUpdateContinuousEffect"
ACTIVE = "ServerActiveEffects"
SOURCE = "DedicatedServerWorldSourceID"


def member(function, *, index=0, **changes):
    loc = function in (LOC, END)
    item = dict(function=function, effect_id=87, source_id=SOURCE, local=False,
                transient=loc, target_net_guid=40 if loc else 20, manager_net_guid=42 if loc else 22,
                target_class="Ctrl" if loc else "Character", target_open_ordinal=2 if loc else 1,
                movement_time=1.5, stop_effect_type=None)
    if function in (PLAY, CLIENT, LOC, ACTIVE):
        item.update(container_path="Test_C", container_package="/Game/Test", container_net_guid=51)
    if function == ACTIVE:
        item.update(index=index, start_time_stamp=12.25)
    return item | changes


def observe(timeline, fn, ordinal, *, cp=None, packet=None, time=None, array_index=0, **changes):
    entry = member(fn, index=array_index, **changes)
    row = dict(packet_id=ordinal if packet is None else packet, time_ms=ordinal if time is None else time,
               actor_net_guid=entry["target_net_guid"], object_net_guid=entry["manager_net_guid"])
    if cp is not None:
        row.update(checkpoint_index=cp, checkpoint_id="shared")
    if fn in (LOC, END):
        entry["controller_open_ordinal"] = entry.pop("target_open_ordinal")
        for key in ("target_net_guid", "manager_net_guid", "target_class"):
            del entry[key]
    if fn == CLIENT:
        row.update(actor_net_guid=70, object_net_guid=None)
    rows = [(ordinal, row), (ordinal + 1, row)]
    if fn == ACTIVE:
        entry.update(first_row_ordinal=ordinal, last_row_ordinal=ordinal)
        state = {k: entry.pop(k) for k in ("target_net_guid", "manager_net_guid", "target_open_ordinal", "target_class")}
        state.update(parent_row_ordinal=ordinal + 1, items=[entry])
        timeline.snapshot(rows, state)
    else:
        timeline.command(rows, entry)


class TimelineTests(unittest.TestCase):
    def test_initial_state_can_precede_multiple_stops_and_an_update(self):
        series = Timeline()
        observe(series, ACTIVE, 100, array_index=1)
        observe(series, STOP, 120, stop_effect_type=1)
        observe(series, STOP, 150)
        observe(series, UPDATE, 160)
        first, second, update = series.links()
        for rec in (first, second, update):
            self.assertEqual(rec["basis"], "same_manager")
            self.assertEqual(rec["anchor"]["function"], ACTIVE)
            self.assertEqual(rec["anchor"]["array_index"], 1)
            self.assertEqual(rec["anchor"]["parent_row_ordinal"], 101)
            self.assertEqual(rec["anchor"]["start_time_stamp"], 12.25)
        self.assertEqual(first["observation"]["stop_effect_type"], 1)
        self.assertIsNone(second["observation"]["stop_effect_type"])
        self.assertIsNone(first["prior_stop_row_ordinal"])
        self.assertEqual(second["prior_stop_row_ordinal"], 120)
        self.assertEqual(update["prior_stop_row_ordinal"], 150)

    def test_source_time_and_ordinal_are_all_checked(self):
        cases = (dict(source_id="0"), dict(local=True), dict(transient=True), dict(manager_net_guid=24),
                 dict(target_net_guid=30), dict(target_open_ordinal=8), dict(time=70), dict(packet=88))
        for kw in cases:
            series = Timeline()
            observe(series, PLAY, 100)
            observe(series, STOP, 200, **kw)
            with self.subTest(changed=kw):
                rec, = series.links()
                self.assertIsNone(rec["anchor"])
        for index in (90, 100, 101):
            series = Timeline()
            observe(series, PLAY, 100)
            observe(series, STOP, index, packet=100, time=100)
            self.assertEqual(next(series.links())["basis"], "unordered")

    def test_client_manager_is_the_argument_and_foreign_manager_stops_do_not_count(self):
        series = Timeline()
        observe(series, CLIENT, 100)
        observe(series, STOP, 110, manager_net_guid=24)
        observe(series, STOP, 120)
        other, same = series.links()
        self.assertEqual(other["basis"], "different_manager")
        self.assertIsNone(other["anchor"])
        self.assertIsNone(same["prior_stop_row_ordinal"])
        self.assertEqual(same["anchor"]["manager_net_guid"], 22)
        self.assertEqual(same["anchor"]["target_net_guid"], 20)

    def test_effect_number_alone_cannot_resolve_a_duplicate_even_later_in_the_file(self):
        timeline = Timeline()
        observe(timeline, PLAY, 1)
        observe(timeline, STOP, 10)
        observe(timeline, PLAY, 20, manager_net_guid=24)
        observe(timeline, UPDATE, 30, effect_id=88)
        ambig, outside = timeline.links()
        self.assertEqual(ambig["basis"], "ambiguous")
        self.assertEqual(ambig["candidate_count"], 2)
        self.assertIsNone(ambig["anchor"])
        self.assertEqual(outside["basis"], "unmatched")

    def test_controller_stop_and_tracking_updates_name_distinct_components(self):
        series = Timeline()
        observe(series, LOC, 100)
        observe(series, UPDATE, 110, target_net_guid=40, target_open_ordinal=2, manager_net_guid=44,
                transient=True, target_class="Ctrl")
        observe(series, END, 130)
        observe(series, END, 140, target_net_guid=42)
        observe(series, STOP, 150, transient=True)
        observe(series, UPDATE, 160, transient=True)
        tracking, end, foreign, other, other_update = series.links()
        self.assertEqual(tracking["basis"], "location_update")
        self.assertEqual(tracking["anchor"]["manager_net_guid"], 42)
        self.assertEqual(end["basis"], "replay_controller")
        self.assertEqual(end["observation"]["target_open_ordinal"], 2)
        for entry in (foreign, other, other_update):
            self.assertIsNone(entry["anchor"])

    def test_controller_stop_without_a_manager_reference_only_matches_identity(self):
        for fn in (ACTIVE, PLAY):
            timeline = Timeline()
            observe(timeline, fn, 10)
            observe(timeline, END, 20, transient=False)
            observe(timeline, END, 30, transient=False, local=True)
            one, other = timeline.links()
            self.assertEqual(one["basis"], "controller_id")
            self.assertIsNotNone(one["anchor"])
            self.assertEqual(other["basis"], "different_identity")
            self.assertIsNone(other["anchor"])

    def test_snapshot_exact_and_partial_identity_are_different(self):
        timeline = Timeline()
        observe(timeline, PLAY, 110)
        observe(timeline, STOP, 150)
        observe(timeline, ACTIVE, 1, time=110, cp=2, target_open_ordinal=60, container_net_guid=99)
        observe(timeline, ACTIVE, 3, time=155, cp=3, source_id=None, local=None, transient=None)
        observe(timeline, ACTIVE, 5, time=155, cp=4, local=None, source_id="0")
        stop, precise, partial, bad = timeline.links()
        self.assertEqual(stop["basis"], "same_manager")
        self.assertEqual(precise["basis"], "snapshot")
        self.assertEqual(precise["observation"]["checkpoint_index"], 2)
        self.assertEqual(precise["observation"]["container_net_guid"], 99)
        self.assertEqual(precise["anchor"]["container_net_guid"], 51)
        self.assertEqual(partial["basis"], "sparse_snapshot")
        self.assertEqual(partial["observation"]["checkpoint_index"], 3)
        self.assertIsNone(partial["observation"]["source_id"])
        self.assertIsNone(partial["prior_stop_row_ordinal"])
        self.assertEqual(bad["basis"], "different_identity")
        self.assertIsNone(bad["anchor"])

    def test_checkpoint_does_not_admit_a_start_or_use_a_later_main_play(self):
        series = Timeline()
        observe(series, ACTIVE, 1, cp=1, effect_id=1)
        observe(series, ACTIVE, 3, cp=2, effect_id=1)
        observe(series, STOP, 7, effect_id=1)
        observe(series, PLAY, 130)
        observe(series, ACTIVE, 5, cp=3, time=129)
        for rec in series.links():
            self.assertIsNone(rec["anchor"])

    def test_checkpoint_compares_observed_manager_class_package_and_time_only(self):
        for change in (dict(target_class="Other"), dict(target_net_guid=24), dict(manager_net_guid=90),
                       dict(container_path="Bad_C"), dict(container_package="/Other"), dict(start_time_stamp=12.5)):
            series = Timeline()
            observe(series, ACTIVE, 90)
            observe(series, ACTIVE, 3, cp=1, time=100, **change)
            with self.subTest(change=change):
                self.assertIsNone(next(series.links())["anchor"])
        series = Timeline()
        observe(series, ACTIVE, 90)
        observe(series, ACTIVE, 3, cp=1, time=100)
        self.assertEqual(next(series.links())["basis"], "snapshot")
