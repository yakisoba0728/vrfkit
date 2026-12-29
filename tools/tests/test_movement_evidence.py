"""Physical row provenance and exact coordinate types for movement tables."""
from __future__ import annotations

import unittest
from unittest import mock
import weakref

import numpy as np
import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase, dictionary_columns
from export_scan import read_actor_rows
from extract_ground_volumes import owner_classes
import patch_effects
from movement_evidence import Actors, Movement, _point_positions, checkpoint_registries
import movement_timeline as timeline
from wire_bits import InputError, WireError


class MovementCoordinateTypes(unittest.TestCase):
    def test_rejects_coercions_and_dictionary_nulls(self):
        columns = {name: [8, 12] for name in Movement.INTS}
        columns.update({name: [1.5, 0.] for name in Movement.FLOATS})
        nullable = pa.array([8, None])
        cases = [
            pa.array([8.5, 12.5], type=pa.float32()), pa.array([8., 12.]),
            pa.array([True, False]), pa.array(["8", "12"]), pa.array([-1, 8]),
            pa.array([1 << 32, 8]), pa.array([1 << 32, 8], type=pa.uint64()),
        ]
        encoded = pa.DictionaryArray.from_arrays(pa.array([0, 1], type=pa.int8()), nullable)
        for name in Movement.INTS:
            for values in (*cases, nullable, encoded):
                with self.subTest(column=name, dtype=values.type, values=values.to_pylist()):
                    message = "missing movement coordinates" if None in values.to_pylist() else name
                    with self.assertRaisesRegex(ValueError, message):
                        Movement(pa.table(columns | {name: values}))

    def test_flags_and_strings_cannot_be_movement_measurements(self):
        columns = {name: [8, 12] for name in Movement.INTS}
        columns.update({name: [1.5, 0.] for name in Movement.FLOATS})
        for name in Movement.FLOATS:
            for bad in ([True, False], ["0", "0"], pa.array([True, None]).dictionary_encode()):
                with self.subTest(name=name, bad=bad), self.assertRaisesRegex(ValueError, name):
                    Movement(pa.table(columns | {name: bad}))

    def test_oversized_packet_and_coercive_clocks_cannot_form_a_bracket(self):
        columns = {"character_net_guid": [3, 3], "packet_id": [8, 12],
                   "time_ms": [98, 106], "timestamp": [98, 99]}
        index = Movement(pa.table(columns | {name: [1.5, 0.] for name in Movement.FLOATS}))
        for actor, packet, time in ((3, 2**32 + 10, 100), (3, 10, 100.), (3., 10, 100), (3, 10., 100)):
            with self.subTest(key=(actor, packet, time)):
                self.assertIsNone(index.bracket(actor, {"packet_id": packet, "time_ms": time}))

    def test_alternate_integer_widths_preserve_clocks_and_float_samples(self):
        columns = {"character_net_guid": [20, 20], "packet_id": [8, 12],
                   "time_ms": [98, 106], "timestamp": [98, 99]}
        floats = {name: [1.5, 0.] for name in Movement.FLOATS}
        for kind in (pa.int8(), pa.int16(), pa.int32(), pa.int64(),
                     pa.uint8(), pa.uint16(), pa.uint32(), pa.uint64()):
            with self.subTest(kind=kind):
                ints = {k: pa.array(v, type=kind) for k, v in columns.items()}
                table = pa.table(ints | floats)
                for data in (table, dictionary_columns(table, *Movement.INTS)):
                    before, after = Movement(data).bracket(20, {"packet_id": 10, "time_ms": 100})
                    self.assertEqual((before["packet_id"], after["packet_id"]), (8, 12))
                    self.assertEqual((before["pos_x"], after["yaw"]), (1.5, 0.))


def lifecycle(event, channel, packet, path="/A"):
    return dict(actor_net_guid=8, class_path=path, channel_index=channel, packet_id=packet, time_ms=packet,
                event=event)


def moment(packet):
    return dict(packet_id=packet, time_ms=packet)


class PointQueries(TempDirTestCase):
    NATIVE = pa.schema([pa.field(k, pa.uint32(), False) for k in Movement.INTS] +
                       [pa.field(k, pa.float32(), False) for k in Movement.FLOATS])

    def write(self, rows):
        root = self.tmp()
        table = pa.Table.from_pylist([
            dict.fromkeys(Movement.FLOATS, 1.25)
            | dict(zip(Movement.INTS, row, strict=True)) for row in rows])
        pq.write_table(table, root / "movement.parquet", row_group_size=2)
        return root

    def test_native_writer_schema_spanning_batches_preserves_u32_clocks_and_ambiguous_ties(self):
        root = self.tmp()
        limit = 2**32 - 1
        for packet in (8, 7):
            rows = [(limit, 2, 6, 7), (6, packet, 11, 4), (limit, 8, 12, 8),
                    (6, 8, 12, 5), (limit, 12, 17, 9), (6, 12, 17, 6)]
            table = pa.Table.from_pylist([dict.fromkeys(Movement.FLOATS, i + .125)
                                          | dict(zip(Movement.INTS, row, strict=True))
                                          for i, row in enumerate(rows)], schema=self.NATIVE)
            pq.write_table(table, root / "movement.parquet", row_group_size=2)
            with self.subTest(last_packet=packet), mock.patch.object(Movement, "BATCH_SIZE", 3):
                index = Movement.read(root)
                reference = Movement(table)
                self.assertEqual([index._sample(i) for i in range(6)],
                                 [reference._sample(i) for i in range(6)])
                row = {"packet_id": 10, "time_ms": 15}
                self.assertEqual([x["yaw"] for x in index.bracket(limit, row)], [2.125, 4.125])
                self.assertEqual(index.bracket(6, row) is None, packet == 8)

    def test_partial_or_excess_batches_cannot_return_a_track_or_sparse_bracket(self):
        root = self.tmp()
        path = root / "movement.parquet"
        table = pa.Table.from_pydict(dict.fromkeys(self.NATIVE.names, [1, 2, 3]), schema=self.NATIVE)
        pq.write_table(table, path)
        first, last = table.to_batches(max_chunksize=2)
        for batches in ([first], [first, last, last]):
            with (self.subTest(count=len(batches)), mock.patch.object(timeline, "_BATCH_ROWS", 2),
                  mock.patch.object(pq.ParquetFile, "iter_batches", return_value=batches)):
                for queries in (None, [(1, 1)]):
                    with self.assertRaisesRegex(InputError, "row count"):
                        Movement.read(root, queries=queries)
                with self.assertRaisesRegex(WireError, "timeline_length"):
                    timeline._read_columns(path, timeline.XYZ)

    def test_full_reader_rejects_signed_and_oversized_coordinates_before_cast(self):
        for bad in (-1, 2**32):
            for k in Movement.INTS:
                row = dict.fromkeys(Movement.INTS, 10)
                row[k] = bad
                with self.subTest(field=k, bad=bad), self.assertRaisesRegex(ValueError, k):
                    Movement.read(self.write([row.values()]))

    def test_point_brackets_preserve_ordinals_across_batches_and_ignore_other_actors(self):
        root = self.write([(4, 1, 1, 1), (2, 5, 88, 55), (4, 6, 100, 2),
                           (2, 9, 113, 56), (4, 10, 115, 3), (2, 11, 117, 57)])
        row = {"packet_id": 7, "time_ms": 100}
        all_rows = Movement.read(root)
        with mock.patch.object(Movement, "BATCH_SIZE", 2):
            sample = Movement.read(root, queries=iter([(2, 100), (2, 100)]))
        self.assertNotIn(4, sample.data["character_net_guid"])
        self.assertEqual(sample.bracket(2, row), all_rows.bracket(2, row))
        self.assertEqual([s["physical_row_ordinal"] for s in sample.bracket(2, row)], [1, 3])
        self.assertIsNone(Movement.read(root, queries=[]).bracket(2, row))

    def test_duplicate_outside_window_and_unordered_packets_do_not_invent_a_bracket(self):
        for rows in ([(2, 5, 15, 1), (2, 5, 100, 55), (2, 9, 113, 56)],
                     [(2, 5, 100, 55), (2, 9, 113, 56), (2, 9, 160, 57)],
                     [(2, 5, 100, 55), (2, 9, 113, 56), (2, 6, 180, 57)]):
            with self.subTest(rows=rows):
                root = self.write(rows)
                row = {"packet_id": 7, "time_ms": 100}
                self.assertIsNone(Movement.read(root).bracket(2, row))
                self.assertIsNone(Movement.read(root, queries=[(2, 100)]).bracket(2, row))

    def test_bad_unselected_coordinates_still_fail(self):
        for t in (None, -1, 2**32):
            with self.subTest(t=t):
                root = self.write([(4, 1, 1, t), (2, 5, 100, 55), (2, 9, 113, 56)])
                with self.assertRaisesRegex(ValueError, "timestamp"):
                    Movement.read(root, queries=[(2, 100)])

    def test_many_target_groups_pick_the_same_physical_positions_as_individual_queries(self):
        physical = np.arange(65536, dtype=np.uint32)
        actors, times = physical % 71, physical // 8
        queries = {a: np.array([0, 13, a + 1000, 8200], np.int64) for a in range(100)}
        queries[2**32 - 1] = np.array([0], np.int64)
        expected = np.unique(np.concatenate([_point_positions(actors, times, {a: q})
                                             for a, q in queries.items()]))
        np.testing.assert_array_equal(_point_positions(actors, times, queries), expected)

    def test_late_unordered_batch_releases_selections_before_full_read(self):
        root = self.write([(2, p, p, p) for p in (5, 6, 7, 8, 9, 4)])
        selected = []
        iterate, read = pq.ParquetFile.iter_batches, pq.ParquetFile.read

        class Batch:
            def __init__(self, data):
                self.data = data

            def __len__(self):
                return len(self.data)

            def __getitem__(self, key):
                return self.data[key]

            def take(self, positions):
                result = self.data.take(positions)
                selected.append(weakref.ref(result))
                return result

        def batches(source, **options):
            for batch in iterate(source, **options):
                yield Batch(batch)

        def check(source, **options):
            self.assertEqual(len(selected), 2)
            self.assertTrue(all(ref() is None for ref in selected))
            return read(source, **options)

        with (mock.patch.object(Movement, "BATCH_SIZE", 2),
              mock.patch.object(pq.ParquetFile, "iter_batches", batches),
              mock.patch.object(pq.ParquetFile, "read", check)):
            result = Movement.read(root, queries=[(2, 8)])
        self.assertEqual(result.order.tolist(), [5, 0, 1, 2, 3, 4])


class ActorBatches(TempDirTestCase):
    def test_dormancy_and_physical_wake_cross_a_batch_and_a_row_group(self):
        rows = [lifecycle("ignored", 4, 0)] * 8190
        rows.extend([lifecycle("open", 4, 1), lifecycle("dormant", 4, 2),
                     lifecycle("open", 9, 5), lifecycle("close", 9, 8)])
        root = self.tmp()
        table = dictionary_columns(pa.Table.from_pylist(rows), "event", "class_path")
        pq.write_table(table, root / "actors.parquet", row_group_size=8191)
        with mock.patch.object(pq.ParquetFile, "read", side_effect=AssertionError("full read")):
            actors = Actors.read(root)
        self.assertEqual(actors.wake_ordinals, {8192})
        self.assertEqual(actors.opens[8]["physical_row_ordinal"], 8190)
        self.assertEqual(actors.closes[8]["physical_row_ordinal"], 8193)
        self.assertEqual(actors.at(8, moment(5))["channel_index"], 9)
        self.assertIsNone(actors.at(8, moment(9)))

    def test_patch_wake_and_owner_history_span_record_batches(self):
        name = min(patch_effects.CLASSES)
        ignore = dict(lifecycle("open", 1, 1), actor_net_guid=10)
        rows = [ignore] * 8190 + [lifecycle("open", 4, 2, name), lifecycle("dormant", 4, 3, name),
                                  lifecycle("open", 8, 5, name), lifecycle("close", 8, 6, name),
                                  dict(ignore, class_path=None)]
        root = self.tmp()
        table = dictionary_columns(pa.Table.from_pylist(rows), "event", "class_path")
        pq.write_table(table, root / "actors.parquet", row_group_size=8191)
        with mock.patch.object(pq.ParquetFile, "read", side_effect=AssertionError("full read")):
            self.assertEqual(owner_classes(root), {8: {name}, 10: {"/A", None}})
            patches = read_actor_rows(root, table.column_names, patch_effects.actors)
        self.assertEqual(patches[8].woken, (rows[8192],))
        self.assertEqual(patches[8].close_packet, 6)

    def test_owner_errors_follow_complete_read_even_on_bad_column_types(self):
        root = self.tmp()
        path = root / "actors.parquet"
        iterate = pq.ParquetFile.iter_batches

        def broken(source, **options):
            yield from iterate(source, **options)
            raise OSError("late actor read")

        for rows, message in (([dict(lifecycle("open", 2, 1), actor_net_guid=-1)], "row 0"),
                              ([lifecycle("open", 2, 1, b"invalid")], "string column for class_path")):
            pq.write_table(pa.Table.from_pylist(rows), path)
            with (mock.patch.object(pq.ParquetFile, "iter_batches", broken),
                  self.assertRaisesRegex(OSError, "late actor read")):
                owner_classes(root)
            with self.assertRaisesRegex(InputError, message):
                owner_classes(root)
            path.unlink()

    def test_read_failure_in_later_batch_precedes_invalid_coordinates(self):
        root = self.tmp()
        path = root / "actors.parquet"
        pq.write_table(pa.Table.from_pylist([lifecycle("open", -1, 1)]), path)
        iterate = pq.ParquetFile.iter_batches

        def broken(source, **options):
            yield from iterate(source, **options)
            raise OSError("late actor read")

        with (mock.patch.object(pq.ParquetFile, "iter_batches", broken),
              self.assertRaisesRegex(OSError, "late actor read")):
            Actors.read(root)
        with self.assertRaisesRegex(InputError, "channel_index"):
            Actors.read(root)
        path.unlink()


class DormantActors(unittest.TestCase):
    ASLEEP = [lifecycle("open", 4, 1), lifecycle("dormant", 4, 2)]

    def test_lifetime_joins_refuse_numeric_aliases(self):
        row = self.ASLEEP[0]
        for k in ("actor_net_guid", "channel_index", "packet_id", "time_ms"):
            for bad in (float(row[k]), True, 2**32, -1):
                with self.subTest(key=k, bad=bad), self.assertRaisesRegex(ValueError, k):
                    Actors([dict(row, **{k: bad})])
        actors = Actors([row])
        for key, at in ((8., moment(2)), (8, moment(2.)), (8, moment(2**32))):
            with self.subTest(key=key, at=at):
                self.assertIsNone(actors.at(key, at))

    def test_a_wake_continues_the_lifetime_on_its_new_channel(self):
        actors = Actors([*self.ASLEEP, lifecycle("open", 9, 5), lifecycle("close", 9, 8)])
        for packet, channel in ((1, 4), (4, 4), (5, 9), (8, 9)):
            with self.subTest(packet=packet):
                found = actors.at(8, moment(packet))
                self.assertIsNotNone(found)
                self.assertEqual((found["channel_index"], found["packet_id"], found["physical_row_ordinal"]),
                                 (channel, 1, 0))
        self.assertIsNone(actors.at(8, moment(9)))
        self.assertEqual((actors.conflicts, actors.wakes), (set(), 1))

    def test_live_dormant_actors_cannot_write_until_they_wake(self):
        lifecycle_rows = [*self.ASLEEP, lifecycle("open", 9, 5), lifecycle("dormant", 9, 7),
                          lifecycle("open", 4, 10), lifecycle("close", 4, 11)]
        for optional in (False, True):
            rows = [dict(row) for row in lifecycle_rows]
            if optional:
                for row in rows:
                    del row["channel_index"]
            actors = Actors(rows, optional_channel=optional)
            for packet, channel, allowed in ((1, 4, True), (2, 4, True), (3, 4, False), (5, 9, True),
                                             (7, 9, True), (8, 9, False), (10, 4, True), (11, 4, True)):
                with self.subTest(packet=packet, optional=optional):
                    write = dict(moment(packet), channel_index=channel, actor_net_guid=8)
                    self.assertIsNotNone(actors.at(8, write))
                    self.assertEqual(actors.on_channel(write) is not None, allowed)
            for packet, time in ((2, 3), (3, 2), (4, 5), (5, 4)):
                with self.subTest(packet=packet, time=time, optional=optional):
                    write = dict(actor_net_guid=8, channel_index=4, time_ms=time, packet_id=packet)
                    self.assertIsNone(actors.on_channel(write))

    def test_a_close_must_use_the_last_channel(self):
        actors = Actors([*self.ASLEEP, lifecycle("open", 9, 5), lifecycle("close", 4, 8)])
        self.assertIsNone(actors.at(8, moment(6)))

    def test_a_named_close_or_dormant_event_cannot_change_the_class(self):
        from domain_lifetimes import channel_opening, replay_openings

        write = dict(moment(2), channel_index=4, actor_net_guid=8)
        for event in ("close", "dormant"):
            for name, valid in (("/B", False), ("", False), (None, True), ("/A", True)):
                with self.subTest(event=event, name=name):
                    rows = [lifecycle("open", 4, 1), lifecycle(event, 4, 3, name)]
                    actors = Actors(rows)
                    self.assertEqual(actors.at(8, write) is not None, valid)
                    self.assertEqual(actors.on_channel(write) is not None, valid)
                    self.assertEqual(replay_openings(rows)[2] is None, valid)
                    self.assertEqual(channel_opening(enumerate(rows), write, allow_close=True) is not None, valid)

    def test_a_reopen_without_dormancy_or_with_another_class_is_a_conflict(self):
        for rows in ([lifecycle("open", 4, 1), lifecycle("open", 9, 5)],
                     [*self.ASLEEP, lifecycle("open", 9, 5, "/B")],
                     [*self.ASLEEP, lifecycle("close", 4, 3), lifecycle("open", 9, 5)],
                     [*self.ASLEEP, lifecycle("open", 9, 5), lifecycle("open", 4, 7)]):
            with self.subTest(rows=rows):
                actors = Actors(rows)
                self.assertIsNone(actors.at(8, moment(6)))
                self.assertEqual(actors.conflicts, {8})


class CheckpointActors(TempDirTestCase):
    def test_snapshot_registry_keys_cannot_alias_an_integer_identity(self):
        for key in ("checkpoint_index", "net_guid", "outer_net_guid"):
            for value in (2., -1, 2**32):
                root = self.tmp()
                row = dict(checkpoint_index=2, net_guid=2, path="p", outer_net_guid=2)
                row[key] = value
                pq.write_table(pa.Table.from_pylist([row]), root / "checkpoint_net_guids.parquet")
                pq.write_table(pa.Table.from_pylist([dict(lifecycle("open", 4, 1), checkpoint_index=2)]),
                               root / "checkpoint_actors.parquet")
                with self.subTest(key=key, value=value), self.assertRaisesRegex(ValueError, key):
                    checkpoint_registries(root, {2})

    def test_only_requested_labels_are_checked_even_in_a_shared_row_group(self):
        for size in (1, 2):
            root = self.tmp()
            states = [{"checkpoint_index": 0, "checkpoint_id": None}, {"checkpoint_index": 1, "checkpoint_id": "a"}]
            pq.write_table(pa.Table.from_pylist([dict(row, net_guid=8, path="p", outer_net_guid=2) for row in states]),
                           root / "checkpoint_net_guids.parquet", row_group_size=size)
            pq.write_table(pa.Table.from_pylist([dict(lifecycle("open", 4, 1), **row) for row in states]),
                           root / "checkpoint_actors.parquet", row_group_size=size)
            with self.subTest(size=size):
                labels = {}
                guids, _ = checkpoint_registries(root, {1}, labels=labels)
                self.assertEqual(labels, {1: "a"})
                self.assertEqual(guids, {1: {8: ("p", 2)}})
                with self.assertRaisesRegex(ValueError, "checkpoint_id"):
                    checkpoint_registries(root, {1}, labels={1: "b"})

    def test_invalid_requested_scope_is_refused_before_opening_either_table(self):
        for scope in (-1, False, 2., 2**32):
            with self.subTest(scope=scope), self.assertRaisesRegex(ValueError, "checkpoint_index"):
                checkpoint_registries(self.tmp(), {scope})

    def test_global_ordinals_survive_filtering_and_conflicts(self):
        root = self.tmp()
        pq.write_table(pa.table({
            "checkpoint_index": [0, 1, 2, 1, 1],
            "actor_net_guid": [8, 8, 8, 8, 8],
            "event": ["open", "open", "open", "close", "close"],
            "class_path": ["/A", "/B", "/C", None, None],
            "channel_index": [4] * 5, "time_ms": range(5), "packet_id": range(5),
        }), root / "checkpoint_actors.parquet", row_group_size=2)
        pq.write_table(pa.table({
            "checkpoint_index": [0, 1, 2], "net_guid": [8, 8, 8],
            "path": ["a", "b", "c"], "outer_net_guid": [0, 0, 0],
        }), root / "checkpoint_net_guids.parquet", row_group_size=1)
        guids, actors = checkpoint_registries(root, {1, 2, 3})
        self.assertEqual(guids, {1: {8: ("b", 0)}, 2: {8: ("c", 0)}, 3: {}})
        self.assertEqual(actors[1].opens[8]["physical_row_ordinal"], 1)
        self.assertEqual(actors[1].closes[8]["physical_row_ordinal"], 4)
        self.assertEqual(actors[1].conflicts, {8})
        self.assertEqual(actors[2].opens[8]["physical_row_ordinal"], 2)
        self.assertFalse(actors[3].opens)
