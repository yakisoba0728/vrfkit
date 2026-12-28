"""Spike evidence can start and stop twice within a single millisecond."""
from __future__ import annotations

import struct
import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
from effect_records import Records
import test_effect_custody as custody
import test_spike_calls as f
from wire_fixtures import packed


def record(tracker, i, kind, *, t=100, p=9, seconds=.09275, context=40, bomb=40):
    event = dict(record_kind=kind, time_stamp=seconds, target_net_guid=bomb,
                 objects={"FXC.EffectContext": context})
    tracker.effect([(i + j, dict(time_ms=t, packet_id=p)) for j in range(7)], event)


def prop(g, h, i, raw, w=8, t=900, p=20):
    return [(i, f.field(g, h, raw, w, t=t, p=p))]


def prepare(*, omit=(), extra=(), change=None, events=((3, 92),), dc=None):
    tracker = Records(dc or f.reader(), events)
    calls = [f.command(10, i=21), prop(f.BOMB, 16, 31, b"\1", 2, 100, 12),
             f.command(4, i=50, t=900, p=18), prop(f.USER, 2, 60, packed(42)),
             prop(f.USER, 5, 61, struct.pack("<f", 12.5), 32), prop(f.BOMB, 18, 63, b"\1", 2),
             prop(f.BOMB, 19, 64, packed(20)), f.command(1, i=70, t=4370, p=30),
             prop(f.BOMB, 20, 74, struct.pack("<d", 3.46875), 64, 4370, 31),
             prop(f.BOMB, 22, 75, struct.pack("<i", 1), 32, 4370, 31),
             f.command(2, i=80, t=7900, p=40), f.command(5, i=81, t=7900, p=41),
             prop(f.BOMB, 17, 85, b"\1", 1, 7900, 44), prop(f.BOMB, 18, 86, b"\2", 2, 7900, 44),
             prop(f.BOMB, 22, 88, struct.pack("<i", 2), 32, 7900, 44)]
    for rows in sorted([*calls, *extra], key=lambda seq: seq[0][0]):
        i = rows[0][0]
        if i not in omit:
            tracker.observe(f.change(rows, **(change or {}).get(i, {})))
    if 10 not in omit:
        record(tracker, 10, "tick")
    if 40 not in omit:
        record(tracker, 40, "defuse", t=900, p=16, seconds=.892, context=20)
    return tracker


def attempt(**kwargs):
    item, = prepare(**kwargs).attempts()
    return item


def plant(**kwargs):
    item, = prepare(**kwargs).plants()
    return item


class RecordTests(unittest.TestCase):
    def test_custody_rpc_does_not_interrupt_defuse_evidence(self):
        marker = f.change(f.extra(3, 52), time_ms=900, packet_id=18)
        normal = attempt()
        self.assertEqual(attempt(extra=[marker], dc=f.reader(f.EXTENDED)), normal)

    def test_ownership_uses_the_prior_holder_and_keeps_same_tick_order(self):
        tracker = Records(f.reader(f.EXTENDED), [])
        gear = custody.history()
        gear.observe(40, custody.owner(20, 30, 90))
        gear.observe(60, custody.owner(50, 70, 90))
        for h, i, who in ((6, 50, 20), (8, 51, 50), (0, 70, 50)):
            tracker.observe(f.change(f.extra(h, i, who=who), time_ms=70, packet_id=70))
        rows = list(tracker.ownership(gear))
        self.assertEqual([(r["basis"], r["owner_row_ordinal"]) for r in rows],
                         [("prior", 40), ("same_tick_after", 60), ("prior", 60)])
        gear.observe(75, custody.owner(50, 70, 90))
        self.assertEqual(list(tracker.ownership(gear))[1]["basis"], "ambiguous")

    def test_plant_can_close_the_equippable_earlier_in_the_same_millisecond_only(self):
        for when, expected in ((99, "missing"), (100, "prior_same_tick_close")):
            close = dict(event="close", actor_net_guid=90, channel_index=12, packet_id=10, time_ms=when,
                         class_path=None)
            gear = custody.history(more=[close])
            gear.observe(7, dict(custody.owner(20, 30, 90), packet_id=4))
            tracker = Records(f.reader(), [])
            tracker.observe(f.command(10, i=10, t=100, p=11))
            row, = tracker.ownership(gear)
            self.assertEqual(row["basis"], expected)
            self.assertEqual(row["owner_row_ordinal"], 7 if when == 100 else None)
            self.assertEqual(row["equippable_close_actor_ordinal"] is not None, when == 100)

    def test_pickup_cannot_reuse_a_superseded_or_contested_owner(self):
        for change, expected in ((None, "same_tick_before"), ("cleared", "missing"),
                                 ("malformed", "missing"), ("duplicate", "ambiguous")):
            with self.subTest(change=change):
                tracker = Records(f.reader(f.EXTENDED), [])
                gear = custody.history()
                gear.observe(40, custody.owner(20, 70, 90))
                if change == "cleared":
                    gear.observe(41, custody.owner(0, 70, 90))
                if change == "malformed":
                    gear.observe(41, dict(custody.owner(20, 70, 90), handle=1))
                tracker.observe(f.change(f.extra(8, 50), time_ms=70, packet_id=70))
                if change == "duplicate":
                    tracker.observe(f.change(f.extra(8, 51), time_ms=70, packet_id=70))
                rows = list(tracker.ownership(gear))
                self.assertEqual([r["basis"] for r in rows], [expected] * (2 if change == "duplicate" else 1))
                self.assertEqual(rows[0]["owner_row_ordinal"], None if change else 40)

    def test_truncation_and_plant_identity(self):
        value = plant()
        self.assertEqual(value["plant_row_ordinal"], 21)
        self.assertEqual(value["record_row_ordinal"], 10)
        self.assertEqual(value["clock_ms"], 92)
        self.assertEqual(value["plant_event_ordinal"], 3)
        self.assertEqual(value["bomb_net_guid"], 40)
        self.assertEqual(value["character_net_guid"], 20)
        self.assertEqual(value["site_row_ordinal"], 31)
        self.assertTrue(value["site_agrees"])
        self.assertFalse(plant(change={31: {"raw_bits": b"\2"}})["site_agrees"])
        self.assertIsNone(plant(omit=(31,))["site_agrees"])
        self.assertIsNone(plant(omit=(10,))["clock_ms"])
        self.assertIsNone(plant(events=((1, 93),))["plant_event_ordinal"])
        self.assertIsNone(plant(events=((1, 92), (11, 92)))["plant_event_ordinal"])
        self.assertIsNone(plant(change={31: {"time_ms": 101}})["site_row_ordinal"])
        self.assertIsNone(plant(change={31: {"packet_id": 9}})["site_row_ordinal"])
        self.assertIsNone(plant(extra=(prop(f.BOMB, 16, 17, b"\1", 2, 100, 12),),
                                omit=(31,))["site_row_ordinal"])
        self.assertIsNone(plant(extra=(prop(f.BOMB, 16, 32, b"\1", 2, 100, 12),))["site_row_ordinal"])

    def test_component_rpc_and_replay_record_have_independent_witnesses(self):
        row = attempt()
        expected = dict(start_row_ordinal=50, start_time_ms=900, character_net_guid=20, bomb_net_guid=40,
                        record_row_ordinal=40, plant_row_ordinal=21, clock_ms=892, state_row_ordinal=63,
                        current_defuser_row_ordinal=64, using_component_row_ordinal=60, using_clock_row_ordinal=61,
                        checkpoint_row_ordinal=70, checkpoint_progress_row_ordinal=74, progress_agrees=True,
                        checkpoint_section_row_ordinal=75, defused_row_ordinal=80, defused_flag_row_ordinal=85,
                        defused_section_row_ordinal=88, stop_row_ordinal=81, stop_time_ms=7900, duration_ms=7000,
                        end_state_row_ordinal=86, end_state=2, preceding_stop_row_ordinal=None)
        for k, v in expected.items():
            self.assertEqual(row[k], v, k)
        self.assertFalse(attempt(change={74: {"raw_bits": struct.pack("<d", 3.47)}})["progress_agrees"])
        self.assertIsNone(attempt(omit=(74,))["progress_agrees"])
        self.assertIsNone(attempt(omit=(70,))["checkpoint_progress_row_ordinal"])
        self.assertEqual(attempt(omit=(70,))["defused_row_ordinal"], 80)
        self.assertIsNone(attempt(omit=(80,))["defused_row_ordinal"])
        self.assertEqual(attempt(omit=(80,))["end_state"], 2)
        self.assertEqual(attempt(omit=(70, 80, 85, 86, 88))["duration_ms"], 7000)

    def test_missing_wrong_and_ambiguous_records(self):
        for kwargs in ({"context": 50}, {"p": 18}, {"t": 901}, {"t": 899}, {"i": 44}, {"i": 56}):
            values = dict(i=40, t=900, p=16, context=20) | kwargs
            h = prepare(omit=(40,))
            record(h, kind="defuse", **values)
            a, = h.attempts()
            for key in ("record_row_ordinal", "bomb_net_guid", "plant_row_ordinal", "state_row_ordinal",
                        "end_state_row_ordinal", "current_defuser_row_ordinal", "checkpoint_progress_row_ordinal"):
                self.assertIsNone(a[key], (kwargs, key))
            self.assertEqual(a["stop_row_ordinal"], 81)
        h = prepare()
        record(h, 5, "tick")
        record(h, 39, "defuse", t=900, p=16, context=20)
        self.assertIsNone(next(h.plants())["record_row_ordinal"])
        self.assertIsNone(next(h.attempts())["record_row_ordinal"])
        self.assertIsNone(attempt(omit=(10,))["plant_row_ordinal"])
        h = prepare(extra=(f.command(4, i=52, t=900, p=19),))
        a, b = h.attempts()
        self.assertIsNone(a["record_row_ordinal"])
        self.assertIsNone(b["record_row_ordinal"])
        self.assertIsNone(a["stop_row_ordinal"])

    def test_same_tick_stop_restart_stop_and_final_write(self):
        h = prepare(omit=(70, 74, 75, 80, 81, 85, 86, 88),
                    extra=(f.command(5, i=67, p=22, t=1200), f.command(4, i=77, p=26, t=1200),
                           f.command(5, i=79, p=28, t=1200), prop(f.BOMB, 18, 82, b"\0", 2, 1200, 30),
                           prop(f.USER, 5, 83, struct.pack("<f", -1.), 32, 1200, 30)))
        record(h, 69, "defuse", p=24, t=1200, context=20)
        a, b = h.attempts()
        self.assertEqual(a["duration_ms"], 300)
        self.assertIsNone(a["end_state"])
        self.assertEqual(b["record_row_ordinal"], 69)
        self.assertEqual(b["preceding_stop_row_ordinal"], 67)
        self.assertIsNone(b["state_row_ordinal"])
        self.assertIsNone(b["using_clock_row_ordinal"])
        self.assertEqual(b["end_state"], 0)
        self.assertEqual(b["stop_row_ordinal"], 79)
        self.assertEqual(b["duration_ms"], 0)
        ended = attempt(omit=(70, 80, 81), extra=(f.command(5, i=59, t=900, p=19),))
        for key in ("state", "current_defuser", "using_component", "using_clock"):
            self.assertIsNone(ended[key + "_row_ordinal"])

    def test_rejected_changed_and_out_of_order_calls_break_the_attempt(self):
        for i, delta in ((70, dict(raw_bits=packed(50))), (80, dict(raw_bits=packed(50))),
                         (81, dict(raw_bits=b"")), (81, dict(packet_id=39)), (81, dict(time_ms=7899)),
                         (81, dict(object_net_guid=14)), (81, dict(actor_net_guid=60, channel_index=30,
                                                               object_net_guid=62))):
            dec = f.reader(reg=f.REG | {14: f.REG[12], 62: ("Comp_BombEvents", 60)},
                           roster=f.actors() + [f.actors()[0] | dict(actor_net_guid=60, channel_index=30)])
            row = attempt(change={i: delta}, dc=dec)
            self.assertIsNone(row["stop_row_ordinal"], (i, delta))
            self.assertIsNone(row["duration_ms"])
        self.assertIsNone(attempt(omit=(81,))["duration_ms"])
        self.assertIsNone(attempt(extra=(f.command(1, i=76, t=4500, p=32),))["stop_row_ordinal"])
        self.assertIsNone(attempt(extra=(f.command(2, i=79, t=7800, p=39),))["stop_row_ordinal"])

    def test_foreign_or_regressing_command_still_bounds_start_writes(self):
        # The stop is on another component or predates the start. Neither
        # qualifies as a stop, but the later writes cannot cross it.
        for delta in (dict(object_net_guid=14), dict(time_ms=899), dict(packet_id=17),
                      dict(time_ms=None), dict(packet_id=None)):
            reader = f.reader(reg=f.REG | {14: f.REG[12]})
            stop = f.change(f.command(5, i=59, t=900, p=19), **delta)
            output = attempt(omit=(70, 80, 81), extra=(stop,), dc=reader)
            self.assertIsNone(output["stop_row_ordinal"])
            for key in ("state", "current_defuser", "using_component", "using_clock"):
                with self.subTest(key=key, delta=delta):
                    self.assertIsNone(output[key + "_row_ordinal"])

    def test_writes_before_a_stop_in_field_order_also_need_packet_order(self):
        for packet in (19, 20, 21):
            stop = f.command(5, i=66, t=900, p=packet)
            output = attempt(omit=(70, 80, 81), extra=(stop,))
            self.assertEqual(output["stop_row_ordinal"], 66)
            for key, ordinal in (("state", 63), ("current_defuser", 64), ("using_component", 60), ("using_clock", 61)):
                with self.subTest(key=key, packet=packet):
                    self.assertEqual(output[key + "_row_ordinal"], ordinal if packet >= 20 else None)

    def test_changes_never_supply_the_wrong_witness(self):
        for i, raw, key in ((60, packed(65), "using_component"), (61, struct.pack("<f", -1.), "using_clock"),
                            (63, b"\0", "state"), (64, packed(50), "current_defuser"),
                            (75, struct.pack("<i", 2), "checkpoint_section"),
                            (85, b"\0", "defused_flag"), (88, struct.pack("<i", 1), "defused_section")):
            self.assertIsNone(attempt(change={i: {"raw_bits": raw}})[key + "_row_ordinal"])
        self.assertIsNone(attempt(change={63: {"compatible_checksum": 4}})["state_row_ordinal"])
        self.assertIsNone(attempt(change={64: {"packet_id": 15}})["current_defuser_row_ordinal"])
        self.assertIsNone(attempt(change={86: {"time_ms": 8000}})["end_state"])

    def test_plant_clock_collision_and_open_time(self):
        h = prepare()
        record(h, 38, "tick", t=110, p=15, bomb=44)
        self.assertIsNone(next(h.plants())["plant_event_ordinal"])
        h = prepare(omit=(10,))
        record(h, 10, "tick", context=20)
        self.assertIsNone(next(h.plants())["record_row_ordinal"])
        roster = f.actors()
        roster[2]["time_ms"] -= 1
        self.assertIsNone(plant(dc=f.reader(roster=roster))["record_row_ordinal"])
        h = prepare(omit=(21,), extra=(f.command(10, i=22, site=None),))
        self.assertIsNone(next(h.plants())["site_agrees"])

    def test_only_an_earlier_stop_in_the_same_game_and_tick(self):
        args = dict(i=35, p=15, t=900)
        reader = f.reader(reg=f.REG | {14: f.REG[12]})
        for rows in (f.command(1, **args), f.command(5, **(args | {"t": 895})),
                     f.command(5, **(args | {"p": 19})), f.change(f.command(5, **args), object_net_guid=14)):
            self.assertIsNone(attempt(extra=(rows,), dc=reader)["preceding_stop_row_ordinal"])
        self.assertEqual(attempt(extra=(f.command(5, **args),))["preceding_stop_row_ordinal"], 35)
        # A malformed command between a start and a valid stop is a barrier.
        bad = f.change(f.command(5, i=66, t=3000, p=25), raw_bits=b"\0")
        self.assertIsNone(attempt(extra=(bad,))["stop_row_ordinal"])

    def test_call_interval_requires_both_game_and_component(self):
        for delta in ({"actor": 60}, {"object": 14}, {"packet_id": 30}):
            h = prepare()
            h.calls[0].update(delta)
            self.assertIsNone(next(h.attempts())["plant_row_ordinal"])
        h = prepare()
        h.calls[-1]["actor"] = 60
        self.assertIsNone(next(h.attempts())["stop_row_ordinal"])
