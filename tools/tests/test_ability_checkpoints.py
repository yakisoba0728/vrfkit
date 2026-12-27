"""Frozen sparse cast histories and scope-local checkpoint evidence."""
from __future__ import annotations

import json
import unittest

from support import TempDirTestCase, run_cli
import test_ability_history as frames
import test_ability_updates as wire
import test_combat_actors as people
import test_extract_ability_outcomes as main
from test_extract_aim_targets import load, write
from wire_fixtures import CHECKPOINT_FIELD_SCHEMA

from ability_checkpoints import Snapshots
from ability_history import History
from combat_reports import Write
from domain_report import CHECKPOINTS
import extract_ability_outcomes as tool
from wire_bits import WireError


def snapshot(t=100, scope=3, **kw):
    return dict(frames.parent(t, **kw), checkpoint_index=scope, checkpoint_id="repeat")


def remember(tracker, history, items, i=50, t=100, *, size=None):
    frames.step(history, items, at=i, t=t, size=size)
    tracker.observe(dict(frames.parent(t), last_row_ordinal=i, status="decoded"), history)


class ComparisonTests(unittest.TestCase):
    def test_equal_keys_keep_reverse_rank_and_last_write_through_the_millisecond(self):
        history, tracker = History(), Snapshots()
        first, second = frames.cast(1), frames.cast(20)
        other = frames.array({0: {10: Write(111, (4., 5., 6.))}})
        remember(tracker, history, {0: first, 1: second})
        remember(tracker, history, {1: {9: other}}, i=120)
        remember(tracker, history, {1: {9: frames.array({}, 1)}}, i=140)
        remember(tracker, history, {}, i=160, t=101)
        changed = frames.array({0: first, 1: second}, ordinal=20)
        record = tracker.compare(snapshot(), changed)
        self.assertEqual(record["main_parent_row_ordinal"], 140)
        self.assertTrue(record["later_main_update"])
        a, b = record["slots"]
        self.assertEqual((a["rank_from_end"], b["rank_from_end"]), (1, 0))
        self.assertEqual((a["main_cast_index"], b["main_cast_index"]), (0, 1))
        self.assertEqual((a["changed_handles"], b["changed_handles"]), ([], [9]))
        self.assertEqual(b["saved_locations"], [(3., 2., 1.)])
        self.assertEqual(b["main_locations"], [(4., 5., 6.)])
        self.assertEqual(len(history.observed), 2)

    def test_absent_empty_and_changed_values_are_distinct(self):
        tracker = Snapshots()
        remember(tracker, History(), {0: frames.cast(1, effects={})})
        cast = frames.cast(60)
        def compare():
            return tracker.compare(snapshot(), frames.array({0: cast}, ordinal=90))["slots"][0]

        self.assertEqual(compare()["changed_handles"], [13])
        self.assertTrue(compare()["empty_presence_only"])
        cast[12] = Write(80, 1)
        item = compare()
        self.assertFalse(item["empty_presence_only"])
        self.assertEqual((item["saved_destroyed"], item["main_destroyed"]), (1, 0))
        cast[4] = Write(81, 5)
        item = compare()
        self.assertFalse(item["identity_agrees"])
        self.assertIsNone(item["main_cast_index"])
        self.assertIsNone(item["changed_handles"])

    def test_no_future_other_component_invalidated_or_sparse_baseline(self):
        tracker, history = Snapshots(), History()
        remember(tracker, history, {0: frames.cast(1)})
        tree = frames.array({0: frames.cast(20)}, ordinal=40)
        for row in (snapshot(t=99), snapshot(a=80), snapshot(obj=48)):
            with self.assertRaisesRegex(WireError, "missing_predecessor"):
                tracker.compare(row, tree)
        with self.assertRaisesRegex(WireError, "capacity"):
            tracker.compare(snapshot(), frames.array({}, ordinal=12))
        with self.assertRaisesRegex(WireError, "missing_index"):
            tracker.compare(snapshot(), frames.array({}, size=1, ordinal=12))
        tracker.observe(dict(frames.parent(), status="cast_layout", last_row_ordinal=80), history)
        with self.assertRaisesRegex(WireError, "rejected_predecessor"):
            tracker.compare(snapshot(), tree)
        tracker.observe(dict(frames.parent(90), status="cast_layout", last_row_ordinal=90), history)
        with self.assertRaisesRegex(WireError, "snapshot_order"):
            tracker.compare(snapshot(), tree)


def saved_export(root, *, copies=1, identities=(30,), scope=1, time=2100, label="same"):
    src = main.fixture(root, main.sequence())
    where = dict(checkpoint_index=scope, checkpoint_id=label)
    fields = main.cast() * copies + [people.row(a, "UniqueId", people.ONE) for a in identities]
    write(src, "checkpoint_fields", [dict(r, **where, time_ms=time, packet_id=2) for r in fields],
          CHECKPOINT_FIELD_SCHEMA)
    actors = [dict(people.PATHS[a], **where, time_ms=time, packet_id=1) for a in (20, 30, 90)]
    write(src, "checkpoint_actors", actors)
    write(src, "checkpoint_net_guids", [dict(where, net_guid=46, path=wire.COMPONENT, outer_net_guid=20)])
    groups, members = [], []
    for i, (path, declarations) in enumerate({**wire.declaration(), people.PS: people.declarations()[people.PS]}.items()):
        groups.append(dict(where, ordinal=i, group_path=path, path_name_index=i, declared_slots=25 if i == 0 else 201))
        members.extend(dict(where, group_ordinal=i, path_name_index=i, handle=h, rendered_name=name,
                            compatible_checksum=crc) for h, (name, crc) in declarations.items())
    write(src, "checkpoint_export_groups", groups)
    write(src, "checkpoint_export_fields", members)
    return src


class ReportTests(TempDirTestCase):
    def test_snapshot_cli_uses_local_forward_identity_and_never_copies_identity_or_array(self):
        src = saved_export(self.tmp())
        out = src.parent / "report"
        code, _, err = run_cli(tool.main, "--export-dir", src, "--out-dir", out, "--with-checkpoints")
        self.assertEqual((code, err), (0, ""))
        receipt = json.loads((out / "receipt.json").read_bytes())
        self.assertTrue(receipt["with_checkpoints"])
        self.assertEqual(set(receipt["input_sha256_before"]), set(tool.INPUTS + CHECKPOINTS))
        self.assertEqual(receipt["input_sha256_before"], receipt["input_sha256_after"])
        c = receipt["counts"]
        self.assertEqual([c[k] for k in ("cast_snapshots", "saved_casts", "saved_exact", "casts")], [1, 1, 1, 1])
        row, = load(out, "cast_snapshots")
        slot, = row["slots"]
        self.assertEqual((row["status"], row["main_time_ms"], row["later_main_update"]), ("decoded", 2100, True))
        self.assertGreater(slot["identity_row_ordinal"], row["last_row_ordinal"])
        self.assertTrue(slot["identity_agrees"])
        self.assertTrue(slot["round_agrees"])
        published = (out / "cast_snapshots.ndjson").read_bytes()
        self.assertNotIn(people.ONE.encode(), published)
        self.assertNotIn(people.ONE.encode().hex().encode(), published)

    def test_wrong_scope_duplicate_roots_ambiguous_and_missing_identity_never_confirm(self):
        for options, expected in (({"scope": 2}, "round"), ({"copies": 2}, "duplicate"),
                                  ({"identities": (30, 90)}, "ambiguous_player"),
                                  ({"identities": ()}, "missing_player"), ({"time": 2099}, "missing_predecessor")):
            with self.subTest(options=options):
                src = saved_export(self.tmp(), **options)
                out = src.parent / "report"
                result = tool.extract(src, out, with_checkpoints=True)
                if "scope" in options:
                    self.assertEqual(result["counts"]["saved_round_conflict"], 1)
                rows = load(out, "cast_snapshots")
                self.assertEqual(result["counts"]["saved_rejected"], options.get("copies", 1))
                self.assertEqual(result["counts"]["matched_heals"], 3)
                self.assertEqual({r["status"] for r in rows}, {"cast_snapshot_" + expected})
