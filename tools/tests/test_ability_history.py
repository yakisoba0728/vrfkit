"""Sparse ability state, changes of index and tied identities."""
from __future__ import annotations

import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
from ability_history import History, changes
from ability_updates import Array
from ability_views import Checks
from combat_reports import Write
from wire_bits import WireError

SOURCE = {"player_state_net_guid": 80, "identity_row_ordinal": 2}
TABLE = "/Game/UI/InGame/CombatReport/AbilityEffects_Strings.AbilityEffects_Strings"


def array(items, size=None, ordinal=None, trailer=False):
    return Array(max(items, default=-1) + 1 if size is None else size, items, ordinal, trailer)


def values(at, entries):
    return {h: Write(at + j, value) for j, (h, value) in enumerate(entries.items())}


def target(at, player=82, amount=2.5):
    return values(at, {19: player, 20: amount})


def effect(at, amount=2.5, key="HealingDone", stat=9, targets=None):
    item = values(at, {14: stat, 15: (TABLE, key), 16: amount, 17: 4.5})
    if targets is not None:
        item[18] = array(targets)
    return item


def cast(at, slot=3, rnd=2, tm=4.25, point=(1., 2., 3.), effects=None, source=SOURCE):
    item = values(at, {3: source, 4: slot, 5: rnd, 6: 4, 7: tm, 8: point, 12: 0})
    item[9] = array({0: values(at + 8, {10: (3., 2., 1.)})}, ordinal=at + 7)
    if effects is not None:
        item[13] = array(effects)
    return item


def signal(at=10):
    return cast(at, effects={0: effect(at + 9, targets={0: target(at + 13)})})


def parent(t=100, a=40, obj=46):
    return dict(actor_net_guid=a, object_net_guid=obj, time_ms=t, packet_id=t // 5, channel_index=4)


def step(history, items, *, at=50, t=100, a=40, obj=46, size=None):
    return history.apply(parent(t, a, obj), array(items, size, at))


class HistoryTests(unittest.TestCase):
    def test_rewritten_values_are_equal_even_when_their_sources_change(self):
        history = History()
        first, = step(history, {0: signal()})
        same, = step(history, {0: signal(80)}, at=100)
        retained, = step(history, {}, at=101, size=1)
        changed, = step(history, {0: {12: Write(110, 2)}}, at=111)
        self.assertEqual([first.changed, same.changed, retained.changed, changed.changed], [True, False, False, True])
        self.assertNotEqual(first.values["source_rows"], same.values["source_rows"])

    def test_effect_identity_changes_do_not_follow_target_only_updates(self):
        history, checks = History(), Checks()

        def observe(at, patch):
            frame, = step(history, {0: patch}, at=at)
            return checks.frame({"cast_index": frame.index, "parent_row_ordinal": at, "values": frame.values})

        self.assertEqual(observe(50, signal()), [])
        self.assertEqual(observe(60, {13: array({0: {18: array({0: {20: Write(59, 7.)}})}})}), [])
        changed = observe(70, {13: array({0: {17: Write(69, 0.)}})})
        self.assertEqual(changed, [dict(effect_index=0, first_parent_row_ordinal=50,
                                        first_statistic=9, first_time=4.5)])
        self.assertEqual(observe(80, {13: array({0: {14: Write(78, 3), 17: Write(79, 4.5)}})}), changed)
        self.assertEqual([checks.counts[k] for k in ("first_effect", "repeated_effect", "statistic_change",
                                                    "effect_time_change")], [1, 3, 1, 1])

    def test_only_changed_values_gain_new_sources(self):
        h = History()
        first, = step(h, {0: signal()})
        more = {16: Write(53, 7.), 18: array({0: {20: Write(54, 7.)}})}
        second, = step(h, {0: {13: array({0: more})}}, at=55, t=180)
        old = first.values
        new = second.values
        self.assertEqual(old["slot"], 3)
        self.assertEqual(old["source_rows"]["player"], 10)
        self.assertEqual(old["effect_locations"], [{"point": (3., 2., 1.), "row_ordinal": 18}])
        self.assertEqual(old["effects"][0]["affected_targets"][0]["value"], 2.5)
        self.assertEqual(new["effects"][0]["source_rows"]["value"], 53)
        self.assertEqual(new["effects"][0]["source_rows"]["time"], 22)
        self.assertEqual(new["effects"][0]["string_table"], TABLE)
        self.assertEqual(new["effects"][0]["affected_targets"][0]["source_rows"],
                         {"player_state_net_guid": 23, "value": 54})
        self.assertEqual(first.index, second.index)
        self.assertEqual(first.current, second.previous)
        self.assertIsNone(first.previous)
        one, = list(changes(first))
        self.assertIsNone(one["previous_value"])
        self.assertIsNone(one["difference"])
        one, = list(changes(second))
        self.assertEqual((2.5, 7., 4.5), (one["previous_value"], one["value"], one["difference"]))
        hit, = one["targets"]
        self.assertEqual((2.5, 4.5, 24, 54), (hit["previous_value"], hit["difference"],
                                           hit["previous_value_row_ordinal"], hit["value_row_ordinal"]))
        summary, = h.casts()
        self.assertEqual((100, 180), (summary["first_seen_ms"], summary["last_seen_ms"]))
        self.assertEqual((50, 55), (summary["first_parent_row_ordinal"], summary["last_parent_row_ordinal"]))
        self.assertEqual(new, summary["values"])

    def test_sparse_change_of_position_uses_the_cast_identity(self):
        h = History()
        first, = step(h, {0: signal()})
        next_cast = {4: Write(52, 5), 7: Write(53, 10.), 13: array({})}
        added, moved = step(h, {0: next_cast, 1: signal(60)}, at=90, t=200)
        self.assertEqual((1, 0), (added.index, moved.index))
        self.assertEqual((0, 1), (first.position, moved.position))
        self.assertEqual(moved.previous, first.current)
        self.assertIsNone(added.previous)
        self.assertEqual(list(changes(moved)), [])
        self.assertEqual(added.values["effect_locations"], first.values["effect_locations"])
        self.assertEqual(added.values["effects"], [])
        self.assertEqual(len(list(h.casts())), 2)

    def test_ties_rank_from_end_with_independent_locations(self):
        h = History()
        a, b, c = step(h, {0: signal(), 1: cast(27), 2: cast(40, point=(1., 2., 4.))}, at=58)
        self.assertEqual((1, 0, 0), (a.rank, b.rank, c.rank))
        self.assertEqual((0, 1, 2), (a.index, b.index, c.index))
        remaining, = step(h, {0: {13: array({})}}, at=100, t=500)
        self.assertEqual(remaining.index, b.index)
        self.assertEqual(remaining.previous, b.current)

    def test_fresh_singleton_and_empty_snapshot_do_not_revive_a_prior_cast(self):
        h = History()
        original, = step(h, {0: signal()})
        new, = step(h, {0: cast(60, rnd=3, slot=9)}, at=80, t=200)
        self.assertEqual(new.values["effects"], [])
        self.assertIsNone(new.previous)
        self.assertNotEqual(new.index, original.index)
        self.assertEqual(step(h, {}, at=100, t=250), [])
        again, = step(h, {0: signal(101)}, at=120, t=290)
        self.assertIsNone(again.previous)
        self.assertEqual(len(list(h.casts())), 3)
        self.assertEqual(original.values["effects"][0]["value"], 2.5)

    def test_shrink_each_array_and_reference_the_unwritten_entry(self):
        h = History()
        y = signal()
        y[9] = array({0: {10: Write(18, (3., 2., 1.))}, 1: {10: Write(19, (5., 4., 3.))}})
        y[13] = array({0: effect(20, targets={0: target(24), 1: target(26, 84)}),
                       1: effect(30, stat=7, key="EnemiesBlocked")})
        step(h, {0: y, 1: cast(37)})
        trim = array({}, size=1, trailer=True)
        now, = step(h, {0: {9: trim, 13: array({0: {18: trim}})}}, at=66, t=125)
        entry, = now.values["effects"]
        self.assertEqual(len(now.values["effect_locations"]), 1)
        t, = entry["affected_targets"]
        self.assertEqual(t["player_state_net_guid"], 82)
        newer, = step(h, {0: {9: array({}), 13: array({0: {18: array({})}})}}, at=77, t=135)
        self.assertEqual(newer.values["effect_locations"], [])
        self.assertEqual(newer.values["effects"][0]["affected_targets"], [])

    def test_round_reuses_nonzero_positions_in_a_smaller_array(self):
        h = History()
        old = step(h, {j: cast(10 + j * 20, slot=j, effects={0: effect(19 + j * 20)}) for j in range(4)}, at=99)
        keep, one, two = step(h, {0: {12: Write(100, 2)}, 1: cast(110, slot=1, rnd=3),
                                  2: cast(130, slot=2, rnd=3)}, at=145, t=160)
        self.assertEqual(keep.values["effects"], old[0].values["effects"])
        self.assertEqual(keep.values["destroyed_count"], 2)
        for updated in (one, two):
            self.assertIsNone(updated.previous)
            self.assertEqual(updated.values["effects"], [])
        self.assertEqual([f.values["effects"][0]["value"] for f in old], [2.5] * 4)

    def test_reused_cast_with_a_new_effect_cannot_inherit_its_predecessors_targets(self):
        h = History()
        old, = step(h, {0: signal()})
        new_cast = cast(60, rnd=3, effects={0: effect(70, stat=7, key="EnemiesBlocked")})
        new, = step(h, {0: new_cast}, at=90, t=200)
        self.assertEqual(new.values["effects"][0]["affected_targets"], [])
        self.assertEqual(old.values["effects"][0]["affected_targets"][0]["player_state_net_guid"], 82)

    def test_target_presence_changes_even_if_time_amount_and_target_values_are_equal(self):
        history = History()
        step(history, {0: cast(10, effects={0: effect(20)})})
        patch = {13: array({0: {18: array({})}})}
        second, = step(history, {0: patch}, at=60)
        repeated, = step(history, {0: patch}, at=70)
        reset, = step(history, {0: cast(80, effects={0: effect(90)})}, at=100)
        self.assertEqual(list(changes(repeated)), [])
        for frame, before in [(second, False), (reset, True)]:
            change, = changes(frame)
            self.assertEqual((change["previous_targets_present"], change["targets_present"]), (before, not before))
            self.assertEqual((change["targets"], change["difference"]), ([], 0.))
        replacement = cast(110, rnd=3)
        del replacement[9]
        fresh, = step(history, {0: replacement}, at=130)
        self.assertFalse(set(fresh.current) & {9, 13, 18})
        self.assertIsNone(fresh.previous)

    def test_partial_initializer_uses_prior_effects_at_each_position(self):
        for omit in (3, 4, 5, 6, 7, 8, 12):
            h = History()
            _, old = step(h, {0: cast(8), 1: signal(20)})
            sparse = cast(52, rnd=3)
            del sparse[omit]
            del sparse[9]
            _, new = step(h, {1: sparse}, at=70, t=140)
            self.assertEqual(new.values["effects"], old.values["effects"], omit)
            self.assertEqual(new.values["effect_locations"], old.values["effect_locations"], omit)

    def test_complete_initializer_without_locations_cannot_inherit_the_prior_round(self):
        h = History()
        old = signal(20)
        old[9] = array({0: {10: Write(28, (1., 2., 3.))}, 1: {10: Write(29, (3., 2., 1.))}})
        keep, previous = step(h, {0: cast(10), 1: old})
        update = cast(60, slot=5, rnd=3)
        del update[9]
        first, new = step(h, {1: update}, at=80, t=200)
        self.assertEqual(new.values["effects"], [])
        self.assertEqual(new.values["effect_locations"], [])
        self.assertEqual(len(previous.values["effect_locations"]), 2)
        self.assertEqual(first.values["effect_locations"], keep.values["effect_locations"])
        update[13] = array({0: effect(92, stat=7, key="EnemiesBlocked")})
        with_effects, _ = step(h, {0: update}, size=2, at=100, t=250)
        self.assertEqual(with_effects.values["effects"][0]["statistic"], 7)
        self.assertEqual(with_effects.values["effect_locations"], [])

    def test_account_is_required_for_continuity(self):
        h = History()
        first, = step(h, {0: cast(10, source=None)})
        again, = step(h, {0: {12: Write(60, 1)}}, at=61, t=120)
        self.assertIsNone(first.values["player"])
        self.assertIsNone(again.previous)
        self.assertNotEqual(first.index, again.index)

    def test_ambiguous_effect_and_target_do_not_get_a_baseline(self):
        h = History()
        seen, = step(h, {0: signal()})
        same = effect(60, targets={0: target(64, 82, 3.), 1: target(66, 82, 4.)})
        duplicate, = step(h, {0: {13: array({0: same})}}, at=69, t=180)
        result, = list(changes(duplicate))
        self.assertEqual([t["previous_value"] for t in result["targets"]], [None, None])
        self.assertTrue(all(t["ambiguous"] for t in result["targets"]))
        both, = step(h, {0: {13: array({0: effect(75, 7.), 1: effect(80, 1.)})}}, at=90, t=230)
        pairs = list(changes(both))
        self.assertEqual(len(pairs), 2)
        self.assertTrue(all(e["ambiguous"] and e["previous_value"] is None for e in pairs))
        after, = step(h, {0: {13: array({0: effect(95, 8.)})}}, at=110, t=250)
        entry, = list(changes(after))
        self.assertIsNone(entry["difference"])
        self.assertEqual(after.index, seen.index)

    def test_target_and_statistic_follow_values_across_reordering(self):
        h = History()
        x = cast(10, effects={0: effect(20, amount=3., key="EnemiesBlocked", stat=7),
                              1: effect(25, amount=4., targets={0: target(30), 1: target(33, 84, 1.5)})})
        step(h, {0: x})
        targets = {0: target(58, 84, 2.), 1: target(60, 82, 5.)}
        now, = step(h, {0: {13: array({0: effect(54, 7., targets=targets)})}}, at=70, t=140)
        entry, = list(changes(now))
        self.assertEqual((1, 0, 3.), (entry["previous_effect_index"], entry["effect_index"], entry["difference"]))
        self.assertEqual([t["difference"] for t in entry["targets"]], [.5, 2.5])
        self.assertEqual([t["previous_target_index"] for t in entry["targets"]], [1, 0])

    def test_invalid_or_empty_update_isolated_to_one_component(self):
        for patch in ({1: signal(60)}, {0: {4: Write(62, 5)}}, {0: cast(60, effects={0: {16: Write(66, 5.)}})},
                      {0: cast(60, effects={0: effect(70, targets={0: {20: Write(77, 4.)}})})},
                      {0: {**cast(60), 9: array({}, 1)}}):
            h = History()
            other, = step(h, {0: signal()}, a=100, obj=104)
            with self.assertRaises(WireError):
                step(h, patch, at=100, t=300)
            only, = h.casts()
            self.assertEqual(only["cast_index"], other.index)
            step(h, {0: signal(102)}, at=130, t=400)
            h.reject(parent())
            with self.assertRaises(WireError):
                step(h, {0: {12: Write(131, 1)}}, at=132, t=410)
            held, = step(h, {0: {12: Write(132, 1)}}, at=133, t=420, a=100, obj=104)
            self.assertEqual((0, other.current), (held.index, held.previous))

    def test_backward_parent_invalidates_sparse_continuity(self):
        for at, t in ((50, 101), (48, 120), (52, 95)):
            h = History()
            step(h, {0: signal()})
            with self.assertRaises(WireError):
                step(h, {0: {12: Write(51, 1)}}, at=at, t=t)
            with self.assertRaises(WireError):
                step(h, {0: {12: Write(61, 1)}}, at=65, t=190)

    def test_round_and_slot_isolate_otherwise_equal_casts(self):
        h = History()
        a, b, c, d, e = step(h, {0: cast(10), 1: cast(20, rnd=3), 2: cast(30, slot=4),
                                 3: cast(40, tm=4.5), 4: cast(50, source={**SOURCE, "player_state_net_guid": 98})},
                             at=65)
        self.assertEqual([x.rank for x in (a, b, c, d, e)], [0] * 5)
        moved, = step(h, {0: {5: Write(75, 3)}}, at=80, t=150)
        self.assertEqual(moved.index, b.index)

    def test_follow_a_change_only_to_time_amount_table_or_key(self):
        h = History()
        _, second = step(h, {0: cast(10, slot=4), 1: signal(24)})
        self.assertEqual(next(changes(second))["cast_index"], 1)
        for i, (field, val, linked) in enumerate(((17, 5., True), (16, 0., True),
                                                 (15, (TABLE, "DamageDealt"), False),
                                                 (15, ("different", "DamageDealt"), False),
                                                 (14, 1, False))):
            _, after = step(h, {1: {13: array({0: {field: Write(55 + i * 2, val)}})}},
                            at=56 + i * 2, t=110 + i * 5)
            item, = list(changes(after))
            self.assertEqual(item["previous_value"] is not None, linked)
            self.assertEqual(item["cast_index"], 1)
            self.assertEqual(item["time"], 5.)
            if linked:
                self.assertEqual(item["difference"], 0. if field == 17 else -2.5)

    def test_only_one_time_coordinate_steps_back(self):
        for ms, packet in ((99, 21), (110, 19)):
            h = History()
            step(h, {0: signal()})
            later = dict(parent(ms), packet_id=packet)
            with self.assertRaises(WireError):
                h.apply(later, array({0: {12: Write(53, 3)}}, ordinal=54))
