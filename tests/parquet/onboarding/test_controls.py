"""Real Arrow files with a synthetic bridge. No native executable or recording required."""

from __future__ import annotations

import json
import unittest
from collections import Counter
from pathlib import Path
from tempfile import TemporaryDirectory

import pyarrow as pa
import pyarrow.parquet as pq

from tests.stdlib.review_fixture import complete, core, independent
from vrfkit_tools import review
from vrfkit_tools.core import domain_lifetimes as life
from vrfkit_tools.core.errors import InvalidInput
from vrfkit_tools.review import controls


class ControlsTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(TemporaryDirectory())).resolve()
        self.main = self.root / "main"
        self.full = self.root / "full"
        self.tools = self.root / "tools"
        self.work = self.root / "work"
        self.work.mkdir()
        self.tools.mkdir()
        self.calls = []
        self.bundle = complete()
        for folder in (self.main, self.full):
            folder.mkdir()
            manifest = {
                "replay_build": "sample",
                "quality": {"checkpoints_enabled": folder == self.full},
                "elapsed_ms": 2 if folder == self.main else 4,
                "duration_ms": 2000,
            }
            if folder == self.full:
                manifest["quality"]["checkpoints"] = {"saved": 1}
            (folder / "manifest.json").write_text(json.dumps(manifest), encoding="utf-8")
            for key in controls._MAIN_TABLES:
                pq.write_table(pa.table({"signal": [10, 20]}), folder / (key + ".parquet"))
        for key in controls._SAVED_TABLES:
            pq.write_table(pa.table({"saved": [101]}), self.full / ("checkpoint_" + key + ".parquet"))
        for key, names in controls._LAYOUTS.items():
            pq.write_table(
                pa.table({k: [1] for k in names.split()}), self.full / ("checkpoint_" + key + ".parquet")
            )

    def pack(self, folder, *, tools, review):
        self.calls.append((folder == self.full, review))
        self.assertEqual(tools, self.tools.resolve())
        if folder == self.full:
            return self.bundle if review else core()
        self.assertEqual(folder, folder.resolve())
        self.assertEqual(folder.parent, self.work)
        self.assertFalse(
            json.loads((folder / "manifest.json").read_bytes())["quality"]["checkpoints_enabled"]
        )
        for key in controls._MAIN_TABLES:
            path = folder / (key + ".parquet")
            self.assertFalse(path.samefile(self.main / path.name))
            self.assertEqual(path.read_bytes(), (self.main / path.name).read_bytes())
        for key in controls._SAVED_TABLES:
            path = folder / ("checkpoint_" + key + ".parquet")
            self.assertEqual(pq.read_table(path).num_rows, 0)
            self.assertEqual(pq.read_table(self.full / path.name).num_rows, 1)
        for key in controls._LAYOUTS:
            path = folder / ("checkpoint_" + key + ".parquet")
            self.assertEqual(path.read_bytes(), (self.full / path.name).read_bytes())
        doc = independent(self.bundle)
        doc["provenance"]["diagnostics"] = Counter()
        doc["tracks"][0]["samples"] = tuple(doc["tracks"][0]["samples"])
        return doc

    def check(self, pack=None):
        return review.check_exports(
            self.full,
            main_export_dir=self.main,
            tools_dir=self.tools,
            scratch=self.work,
            pack=pack or self.pack,
            round_trip=True,
            profile=review.V1_20_BRIDGE,
        )

    def test_control_is_private_and_retains_only_layout(self):
        result = self.check()
        self.assertEqual(result.review, self.bundle["review"])
        self.assertEqual(self.calls, [(True, True), (True, False), (False, True)])
        self.assertFalse(list(self.work.iterdir()))

    def test_refuse_changed_tables_manifests_or_layout_before_packing(self):
        for root, key, bad in (
            (self.main, "actors.parquet", b""),
            (self.full, "checkpoint_export_fields.parquet", b"oops"),
            (self.main, "manifest.json", b'{"quality":{},"quality":{}}'),
            (self.main, "checkpoint_blocks.parquet", b"extra"),
            (self.full, "checkpoint_actors.parquet", None),
        ):
            path = root / key
            original = path.read_bytes() if path.is_file() else None
            if bad is None:
                path.unlink()
            else:
                path.write_bytes(bad)
            with self.subTest(table=key), self.assertRaises(review.Invalid):
                self.check()
            self.assertFalse(self.calls)
            self.assertFalse(list(self.work.iterdir()))
            if original is None:
                path.unlink()
            else:
                path.write_bytes(original)

    def test_mutation_and_bridge_failure_always_remove_stage(self):
        def change(root, **kwargs):
            result = self.pack(root, **kwargs)
            if root != self.full:
                (self.main / "actors.parquet").write_bytes(b"changed")
            return result

        def fail(*args, **kwargs):
            raise RuntimeError("CANARY")

        with self.assertRaisesRegex(review.Invalid, "^bridge$"):
            self.check(fail)
        with self.assertRaisesRegex(review.Invalid, "^control$"):
            self.check(change)
        self.assertFalse(list(self.work.iterdir()))


class LifetimeTests(unittest.TestCase):
    def setUp(self):
        self.path = Path(self.enterContext(TemporaryDirectory())) / "actors.parquet"

    def write(self, *, classes=None, packets=None):
        pq.write_table(
            pa.table(
                {
                    "actor_net_guid": [1] * 5,
                    "channel_index": [1, 1, 1, 2, 2],
                    "event": pa.array(["open", "unused", "dormant", "open", "close"]).dictionary_encode(),
                    "class_path": classes or ["Object"] * 5,
                    "time_ms": [1, 2, 3, 4, 5],
                    "packet_id": packets or [1, 2, 3, 4, 5],
                }
            ),
            self.path,
            row_group_size=2,
        )

    def test_physical_order_survives_filters_and_dormancy(self):
        self.write()
        self.assertEqual([i for i, _ in life.actor_rows(self.path, batch_size=1)], [0, 2, 3, 4])
        channels = {}
        history = life.actor_boundaries(self.path, channels=channels)
        self.assertEqual([row[1] for row in history[1]], ["open", "close"])
        self.assertEqual([row[1] for row in channels[1]], ["open", "dormant", "open", "close"])
        self.assertTrue(life.channel_matches(channels[1], (4, 4, 1), 2))
        self.assertTrue(life.channel_matches(channels[1], (3, 3, 1), 1))
        self.assertFalse(life.channel_matches(channels[1], (3, 3, life.END_OF_PACKET), 1))

    def test_conflicting_actor_clocks_and_classes(self):
        self.write(packets=[3, 2, 1, 4, 5])
        with self.assertRaises(InvalidInput):
            life.actor_boundaries(self.path)
        self.write(classes=["Object", None, "Object", "Changed", "Changed"])
        with self.assertRaises(InvalidInput):
            life.actor_boundaries(self.path)
