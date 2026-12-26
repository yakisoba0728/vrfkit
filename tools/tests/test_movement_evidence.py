"""Physical row provenance and exact coordinate types for movement tables."""
from __future__ import annotations

import unittest

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase, dictionary_columns
from movement_evidence import Actors, Movement, checkpoint_registries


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


class DormantActors(unittest.TestCase):
    ASLEEP = [lifecycle("open", 4, 1), lifecycle("dormant", 4, 2)]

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

    def test_a_close_must_use_the_last_channel(self):
        actors = Actors([*self.ASLEEP, lifecycle("open", 9, 5), lifecycle("close", 4, 8)])
        self.assertIsNone(actors.at(8, moment(6)))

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
