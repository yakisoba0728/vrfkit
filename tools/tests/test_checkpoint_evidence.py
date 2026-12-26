"""Cross-table evidence needs one label per index, even in reduced fixtures."""
from __future__ import annotations

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase, read_parquet, replace_column_value
import test_extract_aim_targets as aim
import test_extract_blinds as blinds
import test_extract_effect_states as effects
import test_extract_force_modules as force
import test_extract_respawn_counts as respawn
import test_extract_round_participants as participants
import test_gameplay_effects as gas
import test_levitation as levitation
import test_life_snapshots as lives
import test_slot_modifiers as slots


def add_label(path, label):
    table = read_parquet(path)
    if "checkpoint_id" in table.column_names:
        replace_column_value(path, "checkpoint_id", label)
    else:
        pq.write_table(table.append_column("checkpoint_id", pa.array([label] * len(table))), path)


class SnapshotEvidenceTests(TempDirTestCase):
    def check(self, module, src, *tables, optional=False):
        # A missing column in a reduced auxiliary table is permitted. Once
        # present it must corroborate the selected field before publication.
        for name in tables:
            out = src.parent / name
            path = src / f"checkpoint_{name}.parquet"
            original = path.read_bytes()
            with self.subTest(table=name):
                add_label(path, "different")
                with self.assertRaisesRegex(ValueError, "checkpoint"):
                    module.extract(src, out, **({"with_checkpoints": True} if optional else {}))
                self.assertFalse(out.exists())
            path.write_bytes(original)

    def test_effect_snapshot(self):
        src = effects.normal(self.tmp(), effects.history())
        effects.checkpoints(src)
        self.check(effects.tool, src, "actors", "export_groups", optional=True)

    def test_aim_snapshot(self):
        src = aim.fixture(self.tmp())
        aim.checkpoints(src)
        self.check(aim.tool, src, "fields", "actors", optional=True)

    def test_blind_snapshot(self):
        src = blinds.fixture(self.tmp())
        blinds.checkpoint(src)
        self.check(blinds.tool, src, "fields", "net_guids", optional=True)

    def test_predicted_force_snapshot(self):
        src = force.fixture(self.tmp(), force.rope())
        self.check(force.tool, src, "export_groups", "net_guids")

    def test_inventory_snapshot(self):
        for table in ("fields", "actors", "export_groups"):
            root = self.tmp()
            lives.checkpoint(root, [{}])
            add_label(root / f"checkpoint_{table}.parquet", "different")
            with self.subTest(table=table), self.assertRaisesRegex(ValueError, "checkpoint"):
                lives.read(root)

    def test_counter_and_inventory_share_a_label(self):
        src = respawn.checkpoint(respawn.life_fixture(self.tmp()), {"row": {"checkpoint_id": "other"}})
        out = src.parent / "out"
        with self.assertRaisesRegex(ValueError, "checkpoint"):
            respawn.tool.extract(src, out)
        self.assertFalse(out.exists())

    def test_round_snapshot(self):
        src = participants.fixture(self.tmp())
        participants.checkpoints(src)
        self.check(participants.tool, src, "actors", "export_fields", optional=True)

    def test_gameplay_effect_snapshot(self):
        row = dict(gas.chained(gas.body()), checkpoint_index=0, checkpoint_id="first")
        src = gas.generate(self.tmp(), [], [row])
        self.check(gas.extract, src, "actors", "net_guids", "export_groups")

    def test_slot_bindings(self):
        self.check(slots.tool, slots.source(self.tmp(), slots.OLD), "export_fields")

    def test_levitation_snapshot(self):
        src = levitation.export(self.tmp(), *levitation.source(), snapshots=(levitation.pool(),))
        self.check(levitation.tool, src, "actors", "export_fields")
