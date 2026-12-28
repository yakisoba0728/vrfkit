"""Frozen sparse cast histories and scope-local checkpoint evidence."""
from __future__ import annotations

from collections import Counter
from contextlib import closing
import json
import unittest
from unittest import mock

from support import TempDirTestCase, read_parquet, run_cli
import test_ability_history as frames
import test_ability_updates as wire
import test_combat_actors as people
import test_extract_ability_outcomes as main
from test_extract_aim_targets import load, write
from wire_fixtures import CHECKPOINT_FIELD_SCHEMA

from ability_checkpoints import Snapshots
from ability_history import History
from atomic_io import load_manifest
from combat_reports import Write
from domain_report import CHECKPOINTS
import extract_ability_outcomes as tool
import movement_evidence
from wire_bits import InputError, WireError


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
        shrunk = tracker.compare(snapshot(), frames.array({}, ordinal=12))
        self.assertEqual((shrunk["saved_capacity"], shrunk["main_capacity"], shrunk["capacity_agrees"]), (0, 1, False))
        self.assertEqual(shrunk["slots"][0]["comparison"], "missing_saved")
        larger = tracker.compare(snapshot(), frames.array({0: frames.cast(1), 1: frames.cast(9)}, ordinal=23))
        self.assertEqual([s["comparison"] for s in larger["slots"]], ["equal", "missing_main"])
        self.assertFalse(larger["capacity_agrees"])
        with self.assertRaisesRegex(WireError, "missing_index"):
            tracker.compare(snapshot(), frames.array({}, size=1, ordinal=12))
        tracker.observe(dict(frames.parent(), status="cast_layout", last_row_ordinal=80), history)
        with self.assertRaisesRegex(WireError, "rejected_predecessor"):
            tracker.compare(snapshot(), tree)
        tracker.observe(dict(frames.parent(90), status="cast_layout", last_row_ordinal=90), history)
        with self.assertRaisesRegex(WireError, "snapshot_order"):
            tracker.compare(snapshot(), tree)

    def test_positions_match_independently_of_reverse_rank(self):
        tracker = Snapshots()
        remember(tracker, History(), {0: frames.cast(1), 1: frames.cast(20)})
        tree = frames.array({0: frames.cast(1), 1: frames.cast(20, slot=4)}, ordinal=50)
        first, second = tracker.compare(snapshot(), tree)["slots"]
        self.assertEqual((first["identity_agrees"], first["rank_agrees"], first["comparison"]), (True, False, "equal"))
        self.assertEqual((first["rank_from_end"], first["main_rank_from_end"]), (0, 1))
        self.assertIsNone(first["main_cast_index"])
        self.assertEqual((second["identity_agrees"], second["comparison"]), (False, "different_cast"))

    def test_only_a_confirmed_event_and_phase_can_contradict_the_transmitted_round(self):
        from unittest.mock import Mock

        for event, phase, result in [(None, 2, None), (2, 3, None), (2, 2, True), (3, 3, False)]:
            with self.subTest(event=event, phase=phase):
                rounds, timeline = Mock(), Mock()
                rounds.at.return_value = {"round": event} if event is not None else None
                timeline.at.return_value = {"round": phase}
                tracker, history = Snapshots(rounds, timeline), History()
                frames.step(history, {0: frames.cast(1)}, at=50, t=100)
                tracker.observe(dict(frames.parent(100), first_row_ordinal=12, last_row_ordinal=50,
                                     status="decoded"), history)
                timeline.at.return_value = {"round": 5}
                remember(tracker, history, {}, size=1, t=200, i=100)
                slot, = tracker.compare(snapshot(t=210), frames.array({0: frames.cast(1)}, ordinal=70))["slots"]
                rounds.at.assert_called_once_with(100)
                timeline.at.assert_called_once_with(12, 100, 20)
                self.assertIs(slot["round_agrees"], result)
                self.assertEqual((slot["event_round"], slot["phase_round"]), (event, phase))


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
    ENVELOPE = {"time_ms", "packet_id", "actor_net_guid", "channel_index", "object_net_guid", "checkpoint_index",
                "first_row_ordinal", "last_row_ordinal", "redacted", "status", "declaration_members"}

    def assert_equal_snapshot_shape(self, row):
        self.assertIs(row["redacted"], True)
        self.assertEqual(set(row), self.ENVELOPE | {"main_time_ms", "main_parent_row_ordinal", "main_capacity",
                                                    "saved_capacity", "capacity_agrees", "later_main_update", "slots"})
        slot, = row["slots"]
        self.assertEqual(set(slot), {
            "position", "rank_from_end", "main_rank_from_end", "identity_row_ordinal", "comparison",
            "identity_agrees", "rank_agrees", "ordinal_round_agrees", "saved_round", "main_round",
            "event_round", "phase_round", "round_agrees", "main_cast_index", "changed_handles", "empty_presence_only",
        })
        return slot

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
        slot = self.assert_equal_snapshot_shape(row)
        self.assertEqual((row["status"], row["main_time_ms"], row["later_main_update"]), ("decoded", 2100, True))
        self.assertGreater(slot["identity_row_ordinal"], row["last_row_ordinal"])
        self.assertTrue(slot["identity_agrees"])
        self.assertTrue(slot["round_agrees"])
        published = (out / "cast_snapshots.ndjson").read_bytes()
        self.assertNotIn(people.ONE.encode(), published)
        self.assertNotIn(people.ONE.encode().hex().encode(), published)

    def test_gaps_and_extra_checkpoints_cannot_renumber_a_cast(self):
        for scope in (0, 1, 2, 8):
            with self.subTest(scope=scope):
                src = saved_export(self.tmp(), scope=scope)
                out = src.parent / "report"
                result = tool.extract(src, out, with_checkpoints=True)
                c = result["counts"]
                self.assertEqual((c["saved_exact"], c["saved_rejected"], c["saved_round_conflict"]), (1, 0, 0))
                self.assertEqual(c["saved_ordinal_round_differs"], int(scope != 1))
                slot, = load(out, "cast_snapshots")[0]["slots"]
                self.assertIs(slot["ordinal_round_agrees"], scope == 1)
                self.assertIs(slot["round_agrees"], True)

    def test_same_frame_and_same_label_in_distinct_checkpoint_scopes(self):
        for bad, identities, reason in ((None, (30,), None), (0, (), "missing_player"), (4, (), "missing_player"),
                                        (0, (30, 90), "ambiguous_player"), (4, (30, 90), "ambiguous_player")):
            with self.subTest(bad_scope=bad, reason=reason):
                src, neighbor = [saved_export(self.tmp(), scope=i, identities=identities if i == bad else (30,))
                                 for i in (0, 4)]
                for file in CHECKPOINTS:
                    table = read_parquet(src / file)
                    rows = [*table.to_pylist(), *read_parquet(neighbor / file).to_pylist()]
                    write(src, file.removesuffix(".parquet"), rows, table.schema)
                out = src.parent / "report"
                result = tool.extract(src, out, with_checkpoints=True)
                rejected = int(bad is not None)
                self.assert_fields(result["counts"], saved_exact=2-rejected, saved_rejected=rejected,
                                   cast_snapshots=2, casts=1, matched_heals=3)
                for i, row in zip((0, 4), load(out, "cast_snapshots"), strict=True):
                    self.assertEqual(row["checkpoint_index"], i)
                    if i == bad:
                        self.assertEqual(row["status"], "cast_snapshot_" + reason)
                        self.assertIs(row["redacted"], True)
                        self.assertEqual(set(row), self.ENVELOPE)
                    else:
                        self.assertEqual(row["status"], "decoded")
                        self.assertEqual(self.assert_equal_snapshot_shape(row)["comparison"], "equal")

    def test_duplicate_roots_ambiguous_and_missing_identity_never_confirm(self):
        for options, expected in (({"copies": 2}, "duplicate"),
                                  ({"identities": (30, 90)}, "ambiguous_player"),
                                  ({"identities": ()}, "missing_player"), ({"time": 2099}, "missing_predecessor")):
            with self.subTest(options=options):
                src = saved_export(self.tmp(), **options)
                out = src.parent / "report"
                result = tool.extract(src, out, with_checkpoints=True)
                rows = load(out, "cast_snapshots")
                self.assertEqual(result["counts"]["saved_rejected"], options.get("copies", 1))
                self.assertEqual(result["counts"]["matched_heals"], 3)
                self.assertEqual({r["status"] for r in rows}, {"cast_snapshot_" + expected})

    def test_spilled_windows_keep_late_identities_duplicates_and_physical_gaps(self):
        for identities, reason in (((30,), "duplicate"), ((), "missing_player"), ((30, 90), "ambiguous_player")):
            with self.subTest(identities=identities):
                src = saved_export(self.tmp(), copies=2, identities=identities)
                path = src / "checkpoint_fields.parquet"
                rows = read_parquet(path).to_pylist()
                width = (len(rows) - len(identities)) // 2
                rows.insert(width, dict(rows[0], group_path="other", field_name="other"))
                write(src, "checkpoint_fields", rows, CHECKPOINT_FIELD_SCHEMA)
                manifest = load_manifest(src)
                counts = Counter()
                expected = list(Snapshots().records(src, manifest, counts))
                self.assertEqual([r["first_row_ordinal"] for r in expected], [0, width + 1])
                self.assertEqual([r["status"] for r in expected], ["cast_snapshot_" + reason] * 2)
                with mock.patch.multiple(movement_evidence, SNAPSHOT_BATCH_ROWS=3, SNAPSHOT_MEMORY_ROWS=4):
                    actual = Counter()
                    self.assertEqual(list(Snapshots().records(src, manifest, actual)), expected)
                    self.assertEqual(actual, counts)

    def test_a_second_write_or_tombstone_on_the_same_state_invalidates_the_identity(self):
        for damage in (False, True):
            src = saved_export(self.tmp(), identities=(30, 30))
            path = src / "checkpoint_fields.parquet"
            rows = read_parquet(path).to_pylist()
            if damage:
                rows[-1]["field_name"] = "damaged"
                write(src, "checkpoint_fields", rows, CHECKPOINT_FIELD_SCHEMA)
            with self.subTest(damage=damage):
                result, = Snapshots().records(src, load_manifest(src), Counter())
                self.assertEqual(result["status"], "cast_snapshot_ambiguous_player")

    def test_spill_closes_on_consumer_stop_and_checks_labels_before_registries(self):
        src = saved_export(self.tmp(), copies=2)
        manifest = load_manifest(src)
        handles = []
        create = movement_evidence.TemporaryFile

        def track():
            handles.append(create())
            return handles[-1]

        with mock.patch.multiple(movement_evidence, SNAPSHOT_BATCH_ROWS=2, SNAPSHOT_MEMORY_BYTES=1,
                                 TemporaryFile=track):
            with closing(Snapshots().records(src, manifest, Counter())) as stream:
                self.assertEqual(next(stream)["status"], "cast_snapshot_duplicate")
                self.assertFalse(handles[-1].closed)
            self.assertTrue(handles[-1].closed)
            rows = read_parquet(src / "checkpoint_fields.parquet").to_pylist()
            rows[-1]["checkpoint_id"] = "changed"
            write(src, "checkpoint_fields", rows, CHECKPOINT_FIELD_SCHEMA)
            (src / "checkpoint_actors.parquet").unlink()
            with self.assertRaisesRegex(InputError, "conflicting checkpoint_id"):
                list(Snapshots().records(src, manifest, Counter()))
            self.assertEqual(len(handles), 2)
            self.assertTrue(all(handle.closed for handle in handles))
