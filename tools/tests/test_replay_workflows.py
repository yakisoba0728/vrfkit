"""Round-scoped replay views and incremental export safety."""
import json
from pathlib import Path
from unittest import mock

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase, run_cli
from atomic_io import export_inputs, sha256_file
import export_replays as batch
import replay_timeline as timeline


class TimelineTests(TempDirTestCase):
    def test_round_context_before_window_and_physical_indices(self):
        root = self.tmp()
        pq.write_table(pa.table({"time1": [25, 10, 20, 30], "word0": [1, 4, 2, 5],
                                 "word1": [3, None, None, None],
                                 "group": ["characterDeath", "roundStarted", "spikePlanted", "roundStarted"]}),
                       root / "events.parquet")
        values = {"time_ms": [24, 21, 22, 30], "packet_id": [1, 2, 3, 4],
                  "character_net_guid": [1, 1, 2, 1]}
        pq.write_table(pa.table({k: values.get(k, [0] * 4) for k in timeline.MOVEMENT}),
                       root / "movement.parquet")
        doc = timeline.build(root, 20, 30, pawn=1)
        self.assertEqual([(e["kind"], e["round_number"], e["source_index"]) for e in doc["timeline"]],
                         [("spikePlanted", 4, 2), ("characterDeath", 4, 0)])
        self.assertEqual([e["source_index"] for e in doc["movement"]], [1, 0])
        with self.assertRaises(ValueError):
            timeline.build(root, 20, 20)

    def test_rejects_source_overwrite(self):
        root = self.tmp()
        source = root / "events.parquet"
        source.write_bytes(b"unchanged")
        self.assertEqual(run_cli(timeline.main, "--export", root, "--out", source)[0], 1)
        self.assertEqual(source.read_bytes(), b"unchanged")


class BatchTests(TempDirTestCase):
    def setUp(self):
        self.root = self.tmp()
        self.corpus = self.root / "inputs"
        self.corpus.mkdir()
        self.replay = self.corpus / "match.vrf"
        self.replay.write_bytes(b"one")
        self.exe = self.root / "vrfkit"
        self.exe.write_bytes(b"exe")
        self.out = self.root / "result"
        self.args = ["--corpus", self.corpus, "--exe", self.exe, "--out", self.out,
                     "--low-resource", "--checkpoints"]

    def child(self, command, cancel):
        self.assertIn("--low-resource", command)
        self.assertIn("--checkpoints", command)
        self.assertIn(str(cancel), command)
        export = Path(command[command.index("--out") + 1])
        export.mkdir()
        for path in export_inputs(export):
            path.write_bytes(b"table")
        return 0

    def test_incremental_refresh_keeps_distinct_replays_and_detects_changed_outputs(self):
        with mock.patch.object(batch, "run_child", side_effect=self.child) as child:
            for _ in range(2):
                self.assertEqual(run_cli(batch.main, *self.args)[0], 0)
            self.assertEqual(child.call_count, 1)
            target, = self.out.iterdir()
            receipt = json.loads((target / "receipt.json").read_text(encoding="utf-8"))
            self.assertEqual(receipt["inputs"]["replay"], sha256_file(self.replay))
            self.replay.write_bytes(b"two")
            self.assertEqual(run_cli(batch.main, *self.args)[0], 0)
            self.assertEqual(len(list(self.out.iterdir())), 2)
            self.replay.write_bytes(b"one")
            modified = target / "export" / "events.parquet"
            modified.write_bytes(b"manual")
            self.assertEqual(run_cli(batch.main, *self.args)[0], 1)
            self.assertEqual(modified.read_bytes(), b"manual")
            self.assertEqual(child.call_count, 2)

    def test_interrupted_or_changed_input_never_publishes(self):
        def change(command, cancel):
            self.replay.write_bytes(b"changed")
            return self.child(command, cancel)
        for action, code in ((change, 1), (KeyboardInterrupt, 130)):
            with mock.patch.object(batch, "run_child", side_effect=action):
                self.assertEqual(run_cli(batch.main, *self.args)[0], code)
                self.assertEqual(list(self.out.iterdir()), [])
