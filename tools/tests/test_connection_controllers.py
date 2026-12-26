"""Independent owner histories for PlayerState assignment controls."""
from __future__ import annotations

import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
from connection_controllers import Assignments
from connection_history import History
from wire_bits import WireError
from wire_fixtures import packed


def assignment(time=100, player=8, controller=40, ordinal=10):
    raw = packed(controller)
    return dict(physical_row_ordinal=ordinal, time_ms=time, packet_id=ordinal,
                player_state_net_guid=player, controller_net_guid=controller,
                bit_count=len(raw) * 8, raw_bits_hex=raw.hex())


def example(*writes):
    history = History({8: 0, 12: 0})
    history.player_owners.extend(writes)
    return history


def add(history, actor, controller, player, *, ordinal=2, first=100, last=100,
        status=4, afk=False, source=None):
    history.timeline.owner(first, ordinal, actor, controller)
    history.timeline.array(last, ordinal + 1, actor, ((player, afk, status),))
    history.origins[ordinal + 1] = ((ordinal + 1, ordinal + 1, ordinal + 1 if source is None else source),)


def change(time, status=4, player=8, kind="consensus"):
    return dict(player_state_net_guid=player, time_ms=time, status=status, afk=False, kind=kind)


class TestAssignments(unittest.TestCase):
    def run_case(self, history, observations=()):
        view = Assignments((8, 12))
        for observation in observations:
            view.observe(observation)
        return list(view.records(history)), view.counts

    def test_before_both_after_both_and_straddling_are_distinct(self):
        for ordinal, before, after in ((1, 0, 1), (5, 1, 0), (10, 0, 0)):
            history = example(assignment(ordinal=ordinal))
            history.timeline.owner(100, 2, 20, 40)
            history.timeline.array(100, 12 if ordinal == 10 else 3, 20, ((8, False, 4),))
            history.origins = {3: ((3, 3, 3),), 12: ((12, 12, 12),)}
            (event,), counts = self.run_case(history)
            self.assertEqual(event["votes"][0]["controller_net_guid"], 40)
            c = counts["initial"]
            self.assertEqual((c["both_before"], c["both_after"]), (before, after))
            self.assertEqual((c["view"], c["same_time_view"], c["same_update_4"]), (1, 1, 1))
            self.assertEqual((c["prior_view"], c["consensus_4"], c["missing"]), (0, 1, 0))

    def test_equal_value_does_not_prove_a_fresh_write(self):
        for edits, same, four, explicit, prior in (
            (dict(first=99, last=99), 0, 0, 0, 1),
            (dict(first=99), 0, 0, 0, 0),
            (dict(source=0), 1, 1, 0, 0),
            (dict(status=3), 1, 0, 0, 0),
            (dict(first=101, last=101), 0, 0, 0, 0),
        ):
            history = example(assignment())
            add(history, 20, 40, 8, **edits)
            _, counts = self.run_case(history)
            c = counts["initial"]
            self.assertEqual((c["same_time_view"], c["same_time_4"], c["same_update_4"]), (same, four, explicit))
            self.assertEqual(c["prior_view"], prior)
            self.assertEqual(c["missing"], int(edits.get("first") == 101))

    def test_previous_owner_evidence_and_explicit_clears(self):
        history = example(assignment(), assignment(110, controller=0, ordinal=12),
                          assignment(120, controller=0, ordinal=14), assignment(130, controller=42, ordinal=16),
                          assignment(140, controller=44, ordinal=18))
        add(history, 20, 40, 8, status=1, afk=True)
        events, counts = self.run_case(history)
        self.assertEqual([e["kind"] for e in events], ["initial", "clear", "clear", "after_clear", "after_nonzero"])
        self.assertEqual([e["previous_controller_net_guid"] for e in events], [None, 40, 0, 0, 42])
        self.assertEqual([e["previous_row_ordinal"] for e in events], [None, 10, 12, 14, 16])
        c = counts["clear"]
        self.assertEqual((c["writes"], c["consensus_1"], c["consensus_afk"]), (2, 2, 2))
        self.assertEqual((c["repeated"], c["previous_view"], c["view"]), (1, 1, 0))
        self.assertEqual(counts["after_nonzero"]["consensus_1"], 1)

    def test_initial_null_and_repeated_positive_references_stay_distinct(self):
        history = example(assignment(controller=0), assignment(player=12, ordinal=12),
                          assignment(110, ordinal=14), assignment(110, ordinal=15))
        events, counts = self.run_case(history)
        self.assertEqual([e["kind"] for e in events], ["clear", "initial", "after_clear", "after_nonzero"])
        self.assertEqual([e["previous_row_ordinal"] for e in events], [None, None, 10, 14])
        self.assertEqual([e["previous_controller_net_guid"] for e in events], [None, None, 0, 40])
        for kind in ("initial", "clear", "after_clear", "after_nonzero"):
            self.assertEqual(counts[kind]["repeated"], int(kind == "after_nonzero"))

    def test_other_player_is_a_control_and_never_an_assignment(self):
        history = example(assignment(player=12, controller=48), assignment(110, ordinal=12))
        add(history, 20, 40, 12, status=1)
        add(history, 22, 46, 8, ordinal=4, status=3)
        add(history, 24, 48, 8, ordinal=6, status=2)
        events, counts = self.run_case(history)
        c = counts["initial"]
        self.assertEqual((c["writes"], c["view"], c["rotated_view"]), (2, 0, 2))
        self.assertEqual((c["consensus_1"], c["rotated_consensus_1"]), (1, 1))
        self.assertEqual((c["rotated_conflict"], c["conflict"], c["conflict_includes_4"]), (1, 1, 0))
        self.assertEqual(c["new_conflict"], 0)
        self.assertIsNone(events[1]["previous_row_ordinal"])

    def test_additional_view_introduces_conflict_and_keeps_both_votes(self):
        history = example(assignment())
        add(history, 20, 40, 8)
        add(history, 22, 46, 8, ordinal=4, first=99, last=99, status=3)
        (event,), counts = self.run_case(history)
        c = counts["initial"]
        self.assertEqual((c["view"], c["conflict"], c["conflict_includes_4"], c["new_conflict"]), (1, 1, 1, 1))
        self.assertEqual((c["consensus_3"], c["consensus_4"]), (0, 0))
        self.assertEqual([v["status"] for v in event["votes"]], [4, 3])
        self.assertEqual([v["status_row_ordinal"] for v in event["votes"]], [3, 5])

    def test_duplicate_controller_never_selects_an_arbitrary_vote(self):
        history = example(assignment())
        add(history, 20, 40, 8)
        add(history, 22, 40, 8, ordinal=4)
        (event,), counts = self.run_case(history)
        self.assertEqual(len(event["votes"]), 2)
        self.assertEqual(counts["initial"]["view"], 0)
        self.assertEqual(counts["initial"]["consensus_4"], 1)

    def test_first_strictly_later_consensus_for_this_player(self):
        for time, status, expected in ((1100, 4, 1), (1101, 4, 0), (101, 2, 0)):
            history = example(assignment())
            observations = [change(99), change(100), change(101, player=12),
                            change(101, kind="conflict"), change(time, status), change(time + 1)]
            (event,), counts = self.run_case(history, observations)
            self.assertEqual(event["next_consensus"], dict(time_ms=time, status=status, afk=False))
            self.assertEqual(counts["initial"]["next_4_1000"], expected)
        (event,), _ = self.run_case(history, [change(100)])
        self.assertIsNone(event["next_consensus"])

    def test_unknown_player_or_time_reversal_is_rejected(self):
        for writes in ((assignment(player=28),), (assignment(), assignment(99, ordinal=13))):
            with self.assertRaises(WireError):
                self.run_case(example(*writes))


if __name__ == "__main__":
    unittest.main()
