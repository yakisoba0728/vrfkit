"""Synthetic slot history, owner links and independent snapshot comparisons."""
from __future__ import annotations

import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
from connection_history import History, Track
from test_connection_scope import OWNER, PLAYER, TWO, context, identities, parent, row
from test_connection_windows import entry
from wire_bits import WireError
from wire_fixtures import packed


def change(idx=0, player=8, afk=False, status=4):
    return dict(index=idx, player=player, afk=afk, status=status)


def available(size, changes, stamp=20):
    return parent(size=size, changes=changes, time=stamp)


def ref(group, actor, owner=14):
    return row(group, actor, 11, packed(owner))


def read(history, fields, index=None):
    values = identities() + fields
    population = context(fields=values, index=index)
    if index is not None:
        values = [dict(r, checkpoint_index=index) for r in values]
    return history.read(population, list(enumerate(values)))


def owned(stamp=25, *, reverse=False, second=False):
    result = [ref(PLAYER, 8), ref(OWNER, 16)]
    if reverse:
        result.reverse()
    size = 2 if second else 1
    changes = [entry(47, 0, (1, 2, 3), afk=1, status=1)]
    if second:
        changes.append(entry(47, 1, (1, 2, 3), subject=TWO, afk=0, status=4))
    from test_connection_children import make_children
    update = parent(OWNER, 16, 47, changes=changes, size=size, time=stamp)
    return [*result, *(item for _, item in make_children(update, 40, changes)), update]


class SlotHistory(unittest.TestCase):
    def test_sparse_subject_change_compares_slot_and_clear_hypotheses(self):
        track = Track()
        track.write(20, 1, [change()])
        result, replaced = track.write(30, 2, [change(0, 12, None, None), change(1, 8, True, 1)])
        self.assertEqual(replaced, 1)
        self.assertEqual(result, ((12, False, 4), (8, True, 1)))
        self.assertEqual(track.at(19), ())
        self.assertEqual(track.at(20), ((8, False, 4),))
        self.assertEqual(track.at(30), result)
        self.assertEqual(track.at(30, reset=True), ((12, None, None), (8, True, 1)))
        track.write(30, 2, [change(0, None, None, 2)])
        self.assertEqual(track.at(31), ((12, False, 2), (8, True, 1)))
        self.assertEqual(track.at(30, reset=True)[0], (12, None, 2))
        self.assertEqual(track.at(29), ((8, False, 4),))
        track.write(32, 2, [change(1, None, False, None)])
        self.assertEqual(track.at(32, reset=True)[1], (8, False, 1))

    def test_invalid_state_does_not_partially_advance_history(self):
        track = Track()
        track.write(10, 2, [change(), change(1, 12)])
        for when, size, writes in (
                (9, 2, [change(1, 12)]), (11, 1, [change()]), (11, 1, [change(0, 12)]), (11, 2, [change(1, 8)]),
                (11, 3, [change()]), (11, 3, [change(2, None)]),
                (11, 3, [change(2, 14, None, 4)]), (11, 3, [change(2, 14, True, None)])):
            with self.assertRaises(WireError):
                track.write(when, size, writes)
        self.assertEqual(track.at(11), ((8, False, 4), (12, False, 4)))
        self.assertEqual(len(track.samples), 1)

    def test_distinct_account_and_replacement_at_first_full(self):
        history = History({8: 0, 12: 1})
        start = available(1, [entry(29, 0, (1, 2, 3), afk=0)])
        swap = [entry(29, 0, (1,), subject=TWO), entry(29, 1, (1, 2, 3), afk=1)]
        fields = [start, available(2, swap, 40), available(2, [entry(29, 0, (3,), status=2)], 80)]
        counts = read(history, fields)
        self.assertEqual(history.first_full_ms, 40)
        self.assertEqual(counts["parents"], 3)
        self.assertEqual(counts["changes"], 4)
        self.assertEqual(counts["leaves"], 8)
        self.assertEqual(counts["afk_true"], 1)
        self.assertEqual(counts["afk_writes"], 2)
        self.assertEqual(counts["status_2"], 1)
        self.assertEqual(counts["status_4"], 2)
        self.assertEqual(counts["replacements"], 1)
        self.assertEqual(counts["replaced_at_first_full"], 1)
        self.assertEqual(history.flags["base"], [(40, 8)])
        self.assertEqual(history.flags["owner"], [])
        full = [entry(29, 0, (1, 2, 3), afk=0, subject=TWO), entry(29, 1, (1, 2, 3), afk=1)]
        counts = read(history, [available(2, full, 50)], 0)
        self.assertEqual(counts["base_checked"], 2)
        self.assertEqual(counts["base_exact"], 2)
        self.assertEqual(counts["base_reset"], 1)
        self.assertEqual(counts["base_earlier"], 0)
        self.assertEqual(counts["base_later"], 1)
        self.assertEqual(counts["base_aligned"], 2)
        self.assertEqual(counts["base_future_roster"], 0)

    def test_future_alignment_uses_only_roster_within_600_ms(self):
        history = History({8: 0, 12: 1})
        full = [entry(29, 0, (1, 2, 3), status=1)]
        read(history, [available(1, full, 700), available(1, [entry(29, 0, (3,), status=4)], 810)])
        for t, expected in ((99, 0), (100, 1), (699, 1), (700, 0)):
            counts = read(history, [available(1, full, t)], 0)
            self.assertEqual(counts["base_future_roster"], expected)
            self.assertEqual(counts["base_exact"], int(t == 700))
            self.assertEqual(counts["base_aligned"], int(t >= 100))
        wrong = [entry(29, 0, (1, 2, 3), status=4)]
        counts = read(history, [available(1, wrong, 705)], 1)
        self.assertEqual(counts["base_aligned"], 0)
        self.assertEqual(counts["base_future_roster"], 0)

    def test_partial_checkpoints_and_other_actors_cannot_supply_a_player(self):
        history = History({8: 0, 12: 1})
        read(history, [parent()])
        sparse = [available(1, [entry(29, 0, (3,))])]
        with self.assertRaises(WireError):
            read(history, sparse, 0)
        with self.assertRaises(WireError):
            read(History({8: 0, 12: 1}), sparse)
        with self.assertRaises(WireError):
            read(history, [parent(), parent()], 0)
        with self.assertRaises(WireError):
            read(history, [*owned(), *owned()[2:]], 1)

    def test_owner_control_and_active_checkpoint_consensus(self):
        history = History({8: 0, 12: 0})
        full = [entry(29, 0, (1, 2, 3), afk=1, status=1),
                entry(29, 1, (1, 2, 3), afk=0, status=4, subject=TWO)]
        main = owned(second=True) + [available(2, full, 40)]
        counts = read(history, main)
        self.assertEqual(counts["with_owner"], 1)
        self.assertEqual(counts["owner_prior"], 1)
        self.assertEqual(counts["owner_complete"], 1)
        self.assertEqual(counts["expanded"], 6)
        self.assertEqual(history.flags, {"owner": [(25, 8)], "base": [(40, 8)]})
        later = owned(60, reverse=True, second=True) + [available(2, full, 60)]
        counts = read(history, later, 0)
        self.assertEqual(counts["owner_exact"], 2)
        self.assertEqual(counts["owner_checked"], 2)
        self.assertEqual(counts["base_owner_checked"], 2)
        self.assertEqual(counts["base_owner_agree"], 2)
        self.assertEqual(counts["base_owner_rotated"], 0)
        self.assertEqual(counts["nondefault_checked"], 1)
        self.assertEqual(counts["nondefault_agree"], 1)
        self.assertEqual(counts["nondefault_rotated"], 0)
        self.assertEqual(counts["owner_consensus"], 2)
        self.assertEqual(history.flags, {"owner": [(25, 8)], "base": [(40, 8)]})

    def test_later_owner_identity_is_a_witness_not_a_prior_write(self):
        history = History({8: 0, 12: 1})
        person, owner, *fields = owned()
        counts = read(history, [owner, *fields, person])
        self.assertEqual(counts["with_owner"], 1)
        self.assertEqual(counts["owner_prior"], 0)
        self.assertEqual(counts["owner_complete"], 1)

    def test_absent_and_null_owners_are_distinct(self):
        for controls, category in (([], "without_owner"), ([ref(OWNER, 16, 0)], "null_owner")):
            history = History({8: 0, 12: 0})
            counts = read(history, controls + owned()[2:])
            self.assertEqual(counts[category], 1)
            self.assertEqual(counts["with_owner"], 0)
            self.assertEqual(counts["owner_complete"], 0)
            self.assertFalse(history.flags["owner"])
            self.assertIsNone(history.first_full_ms)

    def test_mismatched_owners_or_teams_are_rejected(self):
        for fields in (owned()[1:], owned(second=True), [ref(PLAYER, 12), *owned()[1:]]):
            with self.assertRaises(WireError):
                read(History({8: 0, 12: 1}), fields)

    def test_stray_children_and_declared_candidates_cannot_disappear(self):
        for fields in (owned()[:-1], owned()[3:], [dict(parent(), field_name="Unexpected")],
                       [dict(parent(), field_name="Unexpected", compatible_checksum=2)]):
            with self.assertRaises(WireError):
                read(History({8: 0, 12: 0}), fields)

    def test_cross_view_disagreements_are_not_silently_counted_as_matches(self):
        history = History({8: 0, 12: 0})
        fields = owned(second=True) + [parent(changes=[entry(29, 0, (1, 2, 3), afk=0, status=4)])]
        counts = read(history, fields, 1)
        self.assertEqual(counts["base_owner_checked"], 1)
        self.assertEqual(counts["base_owner_agree"], 0)
        self.assertEqual(counts["base_owner_rotated"], 1)
        self.assertEqual(counts["owner_exact"], 0)
