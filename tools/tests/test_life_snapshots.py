"""A checkpoint has its own actor opens, object registry and declarations."""
from __future__ import annotations

import pyarrow as pa
import pyarrow.parquet as pq

import support
from life_fixtures import PREFIX
import life_history
import life_snapshots as snapshots
from test_life_history import inv, reset
from test_resource_respawns import CRC, INVENTORY, actor, respawn, setup
from wire_fixtures import CHECKPOINT_FIELD_SCHEMA


def checkpoint(out, calls, *, h=25, size=34):
    tables = {k: [] for k in ("fields", "actors", "net_guids", "export_groups", "export_fields")}
    for j, changes in enumerate(calls):
        def add(name, row):
            edits = changes.get(name, {})
            if edits is not None:
                tables[name].append(dict(row, checkpoint_id="repeated", checkpoint_index=j) | edits)

        add("fields", respawn(ms=200, packet=5, handle=h))
        add("actors", actor())
        add("net_guids", dict(net_guid=104, path="InventoryComponent", outer_net_guid=100))
        add("export_groups", dict(ordinal=3, group_path=INVENTORY, path_name_index=8, declared_slots=size))
        add("export_fields", dict(group_ordinal=3, path_name_index=8, handle=h, rendered_name="RespawnNumber",
                                  compatible_checksum=CRC))
    for name, rows in tables.items():
        table = pa.Table.from_pylist(rows, schema=CHECKPOINT_FIELD_SCHEMA if name == "fields" else None)
        pq.write_table(table, out / ("checkpoint_"+name+".parquet"))


def read(root, version="13.11"):
    r = setup(build=PREFIX+version)
    manifest = dict(replay_build=r.build, net_field_export_groups=[])
    index = life_history.Index([reset(10, 120, 8, 100)], [inv(16, 140, 9, 1, 100, 104)])
    return list(snapshots.read(root, manifest, r, index))


class Snapshots(support.TempDirTestCase):
    def test_layout_and_actor_ordinals(self):
        for v, h, count in (("11.08", 24, 32), ("12.04", 24, 33), ("13.11", 25, 34)):
            root = self.tmp()
            checkpoint(root, [{}, {}], h=h, size=count)
            items = read(root, v)
            self.assertEqual([r["checkpoint_index"] for r in items], [0, 1])
            self.assertEqual([r["actor_open_ordinal"] for r in items], [0, 1])
            for r in items:
                self.assertEqual(r["value"], 1)
                self.assertEqual(r["status"], "decoded")
                self.assertEqual(r["main"]["inventory_row"], 16)
                self.assertEqual(r["main"]["preceding_reset"], 10)
                self.assertTrue(r["main"]["reset_agrees"])
                self.assertTrue(r["main"]["inventory_agrees"])

    def test_repeated_id_never_repairs_a_broken_population(self):
        for changed in (dict(export_fields=None), dict(export_groups=None), dict(actors=None), dict(net_guids=None),
                        dict(export_groups=dict(declared_slots=33)), dict(export_fields=dict(path_name_index=2)),
                        dict(export_fields=dict(compatible_checksum=5)), dict(actors=dict(packet_id=99)),
                        dict(fields=dict(compatible_checksum=0, field_name="wrong")),
                        dict(fields=dict(group_path="wrong")), dict(fields=dict(value_i64=3)),
                        dict(actors=dict(class_path="other")), dict(net_guids=dict(outer_net_guid=80))):
            root = self.tmp()
            checkpoint(root, [{}, changed, {}])
            out = read(root)
            self.assertEqual([r["status"] == "decoded" for r in out], [True, False, True])
            self.assertIsNone(out[1]["main"])
            self.assertIsNone(out[1]["raw_bits_hex"])

    def test_class_change_and_tied_time_are_comparison_gaps(self):
        root = self.tmp()
        checkpoint(root, [dict(actors=dict(class_path="/Game/Characters/Clay/Clay_PC.Clay_PC_C")),
                          dict(fields=dict(time_ms=140)), dict(fields=dict(raw_bits=bytes(4), value_i64=0))])
        other, tied, mismatch = read(root)
        self.assertEqual(other["status"], "decoded")
        self.assertIsNone(other["main"])
        self.assertIsNone(tied["main"])
        self.assertFalse(mismatch["main"]["inventory_agrees"])
        self.assertFalse(mismatch["main"]["reset_agrees"])

    def test_main_open_close_boundaries_and_ambiguous_actor(self):
        r = setup()
        name = r.actors.opens[100]["class_path"]
        r.actors.closes[100] = actor(ms=300, p=80, event="close")
        self.assertTrue(snapshots._matches(r, 100, name, 100))
        self.assertFalse(snapshots._matches(r, 100, name, 20))
        self.assertFalse(snapshots._matches(r, 100, name, 300))
        r.actors.conflicts.add(100)
        self.assertFalse(snapshots._matches(r, 100, name, 100))
