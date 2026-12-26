"""Failed staged reports close input handles before removing their stage."""
from __future__ import annotations

import contextlib
import json
from pathlib import Path
from unittest import mock

from support import TempDirTestCase
import atomic_io
import extract_ability_outcomes as outcomes
import extract_gameplay_effects as gas
import extract_patch_effects as patch_report
import extract_smoke_aim as smoke_report
import test_extract_smoke_aim as smoke_fixture
import test_patch_effects as patch_fixture
from wire_bits import WireError


@contextlib.contextmanager
def tracked_handles(root):
    # Retain the handles so interpreter cleanup cannot hide an ownership bug.
    handles, leaked, removed = [], [], []
    real_open, real_rmtree = Path.open, atomic_io.shutil.rmtree

    def tracked_open(path, *args, **kwargs):
        handle = real_open(path, *args, **kwargs)
        if path.is_relative_to(root):
            handles.append((path, handle))
        return handle

    def rmtree(path, *args, **kwargs):
        # A Windows directory removal fails if the reader is still open.
        removed.append(Path(path))
        leaked.extend(p for p, h in handles if not h.closed and p.is_relative_to(path))
        return real_rmtree(path, *args, **kwargs)

    try:
        with mock.patch.object(Path, "open", tracked_open), mock.patch.object(atomic_io.shutil, "rmtree", rmtree):
            yield handles, leaked, removed
            leaked.extend(p for p, h in handles if not h.closed)
    finally:
        for _, handle in handles:
            handle.close()


class StagedReaderTests(TempDirTestCase):
    def test_read_heals_closes_inputs_when_ordinals_disagree(self):
        root = self.tmp()
        calls = [dict(first_row_ordinal=i, function="MulticastNotifyHeal") for i in (1, 2)]
        (root / "calls.ndjson").write_text(
            "".join(json.dumps(r) + "\n" for r in calls), encoding="utf-8")
        (root / "links.ndjson").write_text(
            json.dumps(dict(first_row_ordinal=2, transform_time=1.)) + "\n", encoding="utf-8")
        with tracked_handles(root) as (handles, leaked, removed):
            try:
                list(outcomes._read_heals(root, None))
            except WireError as error:
                self.assertEqual(str(error), "ability_health_order")
            else:
                self.fail("expected ability_health_order")
        self.assertTrue({"calls.ndjson", "links.ndjson"} <= {p.name for p, _ in handles})
        self.assertEqual(leaked, [])

    def test_main_changes_keeps_update_order_and_closes_on_early_exit(self):
        root = self.tmp()
        first = dict(population="fields", physical_row_ordinal=4, identity={"time_ms": 12},
                     delta={"changed_items": [1, 2]})
        rows = [dict(first, population="checkpoint_fields", physical_row_ordinal=0),
                dict(first, delta=None, physical_row_ordinal=2), first, dict(first, physical_row_ordinal=5)]
        (root / "windows.ndjson").write_text(
            "".join(json.dumps(r) + "\n" for r in rows), encoding="utf-8")
        with tracked_handles(root) as (handles, leaked, _):
            with gas.main_changes(root) as changes:
                self.assertEqual([next(changes) for _ in range(3)],
                                 [(4, {"time_ms": 12}, 1), (4, {"time_ms": 12}, 2), (5, {"time_ms": 12}, 1)])
        self.assertEqual([path.name for path, _ in handles], ["windows.ndjson"])
        self.assertEqual(leaked, [])

    def test_patch_effects_closes_volume_inputs_when_consumer_raises(self):
        root = self.tmp()
        src = patch_fixture.synthetic_export(root)
        original = patch_report.Links.apply

        def fail(links, ordinal, kind, row, data):
            if kind == "volume":
                raise RuntimeError("consumer failure")
            return original(links, ordinal, kind, row, data)

        with tracked_handles(root.resolve()) as (handles, leaked, removed):
            with mock.patch.object(patch_report.Links, "apply", fail):
                with self.assertRaisesRegex(RuntimeError, "consumer failure"):
                    patch_report.extract(src, root / "report")
        self.assertTrue(any(p.is_relative_to(d) for d in removed for p, _ in handles))
        self.assertFalse(any(d.exists() for d in removed))
        opened = {(p.parent.name, p.name) for p, _ in handles}
        self.assertTrue({("ground", "windows.ndjson"), ("ground", "items.ndjson")} <= opened)
        self.assertEqual(leaked, [])

    def test_smoke_report_closes_owner_stream_when_machines_rejects_order(self):
        root = self.tmp()
        rows = smoke_fixture.sequence()
        owner = next(r for r in rows if r["field_name"] == "Owner" and r["actor_net_guid"] == 210)
        rows.append(dict(owner, time_ms=10, packet_id=1))
        src = smoke_fixture.fixture(root, rows)
        with tracked_handles(root.resolve()) as (handles, leaked, removed):
            with self.assertRaisesRegex(WireError, "smoke_order"):
                smoke_report.extract(src, root / "result")
        self.assertTrue(any(p.is_relative_to(d) for d in removed for p, _ in handles))
        self.assertFalse(any(d.exists() for d in removed))
        opened = {(p.parent.name, p.name) for p, _ in handles}
        self.assertIn(("resources", "owners.ndjson"), opened)
        self.assertEqual(leaked, [])
