"""Physical row provenance in filtered main and checkpoint actor tables."""
from __future__ import annotations

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase
from movement_evidence import checkpoint_registries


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
