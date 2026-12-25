"""Mixed component commands, controller plays, snapshots and broken windows."""
from __future__ import annotations

import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

import pyarrow as pa

import test_continuous_effects as fx
import test_effect_snapshots as states
import test_effect_updates as updates
import test_location_effects as loc
from wire_fixtures import FIELD_SCHEMA, field_row
import charge_fields as charge
import effect_sources as source
import effect_stream as stream


def batches(chunks, build=fx.BUILD):
    flat = [r for rows in chunks for r in rows]
    return list(source.groups(enumerate(flat), build))


class SourceTests(unittest.TestCase):
    def test_every_leading_slot_separates_same_packet_duplicates(self):
        for build in (fx.BUILD, fx.FIRST, fx.MIDDLE):
            reader = SimpleNamespace(build=build, declared={}, items=(), characters=())
            table = [fx.rows(n, build) for n in (fx.PLAY, fx.CLIENT, fx.STOP)]
            table.extend([updates.rows("empty", build), updates.rows("location", build), updates.rows("defuse", build)])
            for chunk in table:
                with self.subTest(build=build, head=chunk[0]["field_name"]):
                    found = batches([chunk, chunk], build)
                    self.assertEqual([len(c) for c in found], [len(chunk), len(chunk)])
                    pairs = (pair for pair in enumerate(chunk + chunk))
                    with mock.patch.object(stream, "iter_selected", return_value=pairs):
                        self.assertEqual(list(stream.main(Path(), reader)), [("commands", c) for c in found])
            self.assertEqual([len(c) for c in batches(table, build)], list(map(len, table)))

    def test_parent_ends_snapshot_and_gaps_keep_broken_child_windows_visible(self):
        chunk = [r for i, r in states.group([states.item()])]
        table = [chunk, chunk[-1:], chunk[:-1], fx.rows(fx.STOP), chunk]
        found = batches(table)
        self.assertEqual([len(c) for c in found], list(map(len, table)))
        self.assertEqual([i for c in found for i, _ in c], list(range(sum(map(len, table)))))
        seq = list(enumerate(chunk))
        damaged = list(source.groups(seq[:3] + seq[4:], fx.BUILD))
        self.assertEqual(damaged, [seq[:3], seq[4:]])
        self.assertEqual(list(source.groups([], fx.BUILD)), [])

    def test_location_stop_and_play_split_on_inherited_order(self):
        for build in (fx.FIRST, fx.BUILD):
            for fn, name in [(loc.PLAY, "EffectContainer"),
                             (loc.STOP, "SourceID" if build == fx.FIRST else "EffectID")]:
                parts = [field_row(field_name=fn + "." + k) for k in (name, "bTransient")]
                self.assertEqual([len(c) for c in batches([parts, parts], build)], [2, 2])

    def test_checkpoint_and_main_masks_retain_malformed_target_rows(self):
        roots = [r for i, r in states.group([states.item()])]
        roots.append(field_row(group_path="/Other", field_name="ServerActiveEffects[0].EffectID"))
        parts = [field_row(group_path=group, handle=h)
                 for group, slots in ((fx.CNC, [0, 2, 3, 4]), (loc.CNC, [0, 2]), (updates.LOC, [8]))
                 for h in slots]
        parts.extend(field_row(group_path="/Other", field_name=fn + ".Anything") for fn in (
            fx.PLAY, fx.CLIENT, fx.STOP, loc.PLAY, loc.STOP, updates.UPDATE, updates.RECORD))
        others = [field_row(group_path=group, handle=h, field_name=name) for group, h, name in (
            (fx.CNC, 1, "MulticastPlayOneShotEffect.EffectContainer"), (fx.CNC, 5, "ReplayRecordOneShotEffect.249"),
            (loc.CNC, 1, "ReplayPlayOneShotEffectAtLocation.248"), (updates.LOC, 2, None),
            ("/Other", 2, "Owner"))]
        batch = pa.RecordBatch.from_pylist(roots + parts + others, schema=FIELD_SCHEMA)
        self.assertEqual(batch.filter(source.selected(batch, checkpoint=False)).to_pylist(), roots + parts)
        self.assertEqual(batch.filter(source.selected(batch, checkpoint=True)).to_pylist(), roots)

    def test_dictionary_masks_keep_declared_routes_nulls_and_charge_fields(self):
        rows = [
            field_row(group_path=fx.CNC, handle=7, field_name="unknown"),
            field_row(group_path=fx.CNC, handle=6, field_name="unknown"),
            field_row(group_path=fx.CNC, handle=7, field_name=None),
            field_row(group_path="/Other", field_name=stream.CALL_NAMES[0] + ".X"),
            field_row(group_path="/Other", field_name="Owner"),
            field_row(group_path=fx.CNC, handle=8, field_name="unknown", actor_net_guid=20),
            field_row(group_path=charge.CHARACTER, field_name=charge.TIME),
            field_row(group_path=charge.STATS, field_name="unknown", actor_net_guid=30),
            field_row(group_path=None, field_name=None),
            field_row(group_path=fx.BASE, field_name=None),
            field_row(group_path=fx.CNC, handle=0, field_name=None),
            field_row(group_path="/Other", field_name=source.FUNCTIONS[0] + ".Anything"),
        ]
        plain = pa.RecordBatch.from_pylist([rows[1], *rows], schema=FIELD_SCHEMA)
        encoded = pa.record_batch([c.dictionary_encode() if pa.types.is_string(c.type) else c
                                   for c in plain.columns], names=plain.schema.names)
        mask = stream._mask({(fx.CNC, 7): "commands"}, {20}, {30})
        for batch in (plain.slice(1), encoded.slice(1)):
            with self.subTest(dtype=batch.column("field_name").type):
                self.assertEqual(mask(batch).to_pylist(),
                                 [True, False, True, True, True, False, True, True, None, True, True, True])
                self.assertEqual(source.selected(batch, checkpoint=False).to_pylist()[-4:],
                                 [None, True, True, True])
                self.assertEqual(source.selected(batch, checkpoint=True).to_pylist()[-4:],
                                 [None, True, None, False])
