"""Physical row provenance and exact coordinate types for movement tables."""
from __future__ import annotations

import unittest

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase, dictionary_columns
from movement_evidence import Movement, checkpoint_registries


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
