"""No checkpoint can grant a kill, cover a gap or repair a malformed main write."""
from dataclasses import replace
import unittest

import support  # noqa: F401
import combat_snapshots as saved
from test_combat_actors import read, row
from wire_bits import WireError


KILLS = "AggregateKills"
FIRST = saved.Write(10, 100, 5, 4, 30, 32, KILLS, 1)
SECOND = replace(FIRST, row=18, time_ms=200, packet=8, value=2)
ECHO = replace(FIRST, row=0, packet=0, time_ms=120, channel=3, checkpoint=0)


class CombatSnapshotTests(unittest.TestCase):
    def test_last_physical_write_wins_a_clock_tie(self):
        second = replace(SECOND, time_ms=FIRST.time_ms)
        echo = replace(ECHO, time_ms=FIRST.time_ms, value=2)
        history = saved.History([FIRST, second], [echo])
        self.assertEqual(history.snapshots, (saved.Snapshot(echo, second, None),))
        self.assertTrue(history.snapshots[0].agrees)
        self.assertEqual(list(history.for_counter(30, KILLS)), list(history.snapshots))
        self.assertFalse(list(history.for_counter(30, "AggregateDeaths")))

    def test_prior_component_and_actor_are_independent(self):
        for changes in (dict(component=34), dict(player=90), dict(counter="AggregateAssists"),
                        dict(time_ms=99, value=0)):
            entry, = saved.History([FIRST], [replace(ECHO, **changes)]).snapshots
            self.assertIsNone(entry.prior)
            self.assertIsNone(entry.agrees)

    def test_following_value_is_only_a_diagnostic(self):
        entry, = saved.History([FIRST, SECOND], [replace(ECHO, time_ms=199, value=2)]).snapshots
        self.assertFalse(entry.agrees)
        self.assertEqual(entry.prior, FIRST)
        self.assertEqual(entry.following, SECOND)
        self.assertTrue(entry.next_millisecond)
        early, = saved.History([FIRST], [replace(ECHO, time_ms=99)]).snapshots
        self.assertTrue(early.next_millisecond)
        self.assertIsNone(early.agrees)

    def test_saved_echoes_need_a_strictly_later_clock_and_exact_write(self):
        at_hit = replace(ECHO, checkpoint=1, row=100, time_ms=119)
        after_next = replace(ECHO, checkpoint=2, row=200, time_ms=200, value=2)
        history = saved.History([FIRST, SECOND], [ECHO, at_hit, after_next])
        self.assertEqual([x.saved for x in history.echoes_after(FIRST, 119)], [ECHO])
        self.assertFalse(list(history.echoes_after(FIRST, 120)))
        self.assertFalse(list(history.echoes_after(replace(FIRST, row=9), 110)))

    def test_duplicate_scope_or_out_of_order_writes_cannot_be_compared(self):
        for main, saved_rows in (([FIRST], [ECHO, replace(ECHO, row=1)]),
                                 ([ECHO], []), ([FIRST], [FIRST]),
                                 ([FIRST, replace(SECOND, time_ms=99)], []),
                                 ([FIRST, replace(SECOND, packet=3)], []), ([FIRST, FIRST], [])):
            with self.assertRaises(WireError):
                saved.History(main, saved_rows)

    def test_each_checkpoint_requires_exact_opening_schema_and_integer(self):
        roster, _ = read([])
        good = dict(row(30, KILLS, -1), checkpoint_index=5, checkpoint_id="snapshot")
        self.assertEqual(saved._write(roster, 7, good, 5).value, -1)
        for changes in (dict(checkpoint_index=6), dict(checkpoint_id=""), dict(actor_net_guid=90),
                        dict(channel_index=7), dict(object_net_guid=92), dict(object_net_guid=30),
                        dict(handle=3), dict(field_name=None), dict(compatible_checksum=0),
                        dict(bit_count=31), dict(value_i64=0), dict(value_bool=True)):
            with self.subTest(case=next(iter(changes))), self.assertRaises(WireError):
                saved._write(roster, 7, dict(good, **changes), 5)

    def test_same_label_cannot_share_a_registry(self):
        good = dict(row(30, KILLS, 1), checkpoint_index=5, checkpoint_id="again")
        roster, _ = read([])
        other, _ = read([], registry={32: ("BasicCombatStatsComponent", 90)})
        self.assertEqual(saved._write(roster, 0, good, 5).value, 1)
        with self.assertRaises(WireError):
            saved._write(other, 1, dict(good, checkpoint_index=6), 6)
