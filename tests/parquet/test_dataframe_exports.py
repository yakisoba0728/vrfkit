"""Exercise DataFrame projections against physical Parquet exports."""
from __future__ import annotations

import json
import tempfile
import unittest
from importlib.util import find_spec
from pathlib import Path

import pyarrow as pa
import pyarrow.parquet as pq

from vrfkit_tools import dataframes as df


class ExportDirectories(unittest.TestCase):
    def test_projected_tables_allowlist_fields_and_fill_absent_columns(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            pq.write_table(pa.table({"time_ms": [10, 20], "x": [1., 2.], "label": ["PRIVATE"] * 2}),
                           root / "ticks.parquet")
            pq.write_table(pa.table({"killer": [1], "victim": [2], "subject": ["PRIVATE"]}),
                           root / "kills.parquet")
            columns = df.parse_ticks(root, ["x", "hp"])
            self.assertEqual(columns, {"x": [1., 2.], "hp": [None, None]})
            frames = df.parse_match(root)
            self.assertEqual(frames.kills["killer"], [1])
            self.assertNotIn("PRIVATE", repr(frames))
            self.assertEqual(frames.provenance, df.FrameProvenance("parquet", "parquet"))
            converted = frames.to_pyarrow().to_columns()
            self.assertEqual(converted, frames)
            self.assertEqual(converted.provenance, frames.provenance)

    def test_standalone_movement_table_uses_consistent_track_ids(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            data = dict(time_ms=[10, 10, 20], character_net_guid=[12, 8, 8],
                        pos_x=[1, 2, 3], pos_y=[3, 4, 5], pos_z=[6, 7, 8])
            pq.write_table(pa.table(data), root / "movement.parquet")
            frames = df.parse_match(root, 0)
            self.assertEqual(df.parse_events(root, "players"), frames.players)
            self.assertEqual(frames.players["player"], [1, 2])
            self.assertEqual(frames.ticks["player"], [1, 2, 2])
            self.assertEqual(frames.ticks["pitch"], [None] * 3)

    def test_raw_firing_damage_equipment_and_reciprocal_player_links(self):
        from tests.support.firing import firing_export

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            firing_export(root)
            frames = df.parse_match(root)
            self.assertEqual(frames.players["player"], [1, 2])
            self.assertEqual(frames.rounds["start_ms"], [60])
            self.assertEqual(frames.rounds["live_ms"], [160])
            self.assertEqual(frames.gameplay_events["phase"], [2, None, 3, 4])
            self.assertEqual(frames.shots["player"], [1])
            self.assertEqual(frames.shots["ammo"], [8])
            self.assertIs(type(frames.shots["ammo"][0]), int)
            self.assertEqual(frames.shots["weapon"], ["Vandal"])
            self.assertEqual(frames.damage["attacker"], [1])
            self.assertEqual(frames.damage["victim"], [2])
            self.assertEqual(frames.damage["amount"], [55.0])
            self.assertEqual(frames.damage["headshot"], [True])
            self.assertEqual(frames.ticks["weapon"][0], "Vandal")
            self.assertEqual(frames.ticks["hp"][-1], 0.)
            self.assertEqual(df.parse_ticks(root, ["alive"]), {"alive": frames.ticks["alive"]})
            self.assertEqual(df.parse_events(root, "shots"), frames.shots)
            self.assertEqual(frames.to_pyarrow().to_columns(), frames)
            for name in ("polars", "pandas"):
                if find_spec(name) is not None:
                    self.assertEqual(getattr(frames, "to_" + name)().to_columns(), frames)

    def test_raw_earlier_life_is_superseded_and_reset_pose_is_bounded(self):
        from tests.support.lives import lives_export

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            lives_export(root)
            self.assertEqual(df.parse_ticks(root, ["x", "pitch"]), {"x": [1.0], "pitch": [None]})
            self.assertEqual(df.parse_events(root, "kills")["victim"], [1])
            for t, expected in ((401, [400, 401]), (880, [400, 880]), (881, [881])):
                rows = [dict(time_ms=t, packet_id=t + 4, character_net_guid=8,
                             pos_x=10, pos_y=12, pos_z=13, yaw=45)]
                lives_export(root, movement=rows)
                frames = df.parse_match(root, sample_hz=0)
                self.assertEqual(frames.ticks["time_ms"], expected)
                self.assertEqual(df.parse_ticks(root, ["time_ms"], 0)["time_ms"], expected)
                if len(expected) == 2:
                    self.assertAlmostEqual(frames.ticks["yaw"][0], 60.0)

    def test_life_array_precedes_parent_and_checks_the_wire_values(self):
        from tests.support.armor import BASE, CACHE, RESET, SLOTS, loss
        from tests.support.evidence import field, packed, ref
        from tests.support.match import basic_export

        groups = {path: SLOTS[path] for path in (BASE + CACHE, BASE + ":" + RESET)}
        registry = [dict(net_guid=200, outer_net_guid=8, path="DamageHandlerComponent"),
                    dict(net_guid=210, outer_net_guid=8, path="HealthDamageSection")]
        parent = loss(300, 100., 0., attached=210, reset=True)
        children = []
        values = [(210, ref(210)), (100., packed("f", 100.)), (0., packed("f", 0.)), (True, (b"\1", 1))]
        for i, (value, bits) in enumerate(values, 1):
            name = SLOTS[BASE + ":" + RESET][i][0]
            children.append(field(f"{RESET}.LifeChangeEvents[0].{name}", 300, 8, value,
                                  group=BASE + CACHE, handle=8, object_net_guid=200, bits=bits))
        movement = [dict(time_ms=t, packet_id=t, character_net_guid=8, pos_x=1, pos_y=2, pos_z=3)
                    for t in (299, 300)]
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for reading in (100., 99.):
                children[1]["value_f64"] = reading
                basic_export(root, fields=[*children, *parent], groups=groups, registry=registry, movement=movement)
                expected = [None, 100.] if reading == 100. else [None, None]
                self.assertEqual(df.parse_ticks(root, ["hp"], 0)["hp"], expected)

    def test_armor_damage_regeneration_and_clear_owner(self):
        from tests.support.armor import BASIC, CACHE, armor_export, set_life
        from tests.support.evidence import field, write

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            clear = field("MulticastClearDamageOwner", 275, 20, group=BASIC + CACHE, object_net_guid=22)
            armor_export(root, extra=[clear, *set_life(290, 15.)])
            manifest = root / "manifest.json"
            info = json.loads(manifest.read_bytes())
            info["players"] = [dict(actor_net_guid=6, character_net_guid=8)]
            manifest.write_bytes(json.dumps(info).encode())
            write(root, "movement", [dict(time_ms=t, packet_id=t, character_net_guid=8,
                                          pos_x=0, pos_y=1, pos_z=2) for t in (112, 140, 190, 250, 275, 300)])
            expected = [None, 25., 0., 10., None, None]
            self.assertEqual(df.parse_ticks(root, ["armor"], 0)["armor"], expected)
            self.assertEqual(df.parse_match(root, 0).ticks["armor"], expected)

    def test_spike_interactions_and_clocks_are_distinct(self):
        from tests.support.spike import spike_export

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            spike_export(root)
            events = df.parse_events(root, "spike_events")
            self.assertEqual(events["kind"], ["planting", "fuse", "fuse", "fuse", "defusing"] + ["progress"] * 4)
            self.assertEqual(events["player"][:5], [1, None, None, None, 1])
            self.assertEqual(events["seconds"][1:4], [21., 20., 19.])
            self.assertEqual(events["section"][-4:], [None, 1, None, 2])
            self.assertEqual(df.parse_match(root).spike_events, events)

    def test_raw_event_and_credit_tables_without_movement(self):
        from tests.support.combat import combat_export
        from tests.support.economy import economy

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            combat_export(root)
            self.assertEqual(df.parse_match(root).kills["victim"], [2])
            self.assertEqual(df.parse_ticks(root, ["time_ms"]), {"time_ms": []})
            economy(root)
            credits = df.parse_events(root, "economy")
            self.assertEqual(credits["credits"], [800, 540, 5000, 3100])
            self.assertEqual(credits["kind"], ["credits"] * 4)


if __name__ == "__main__":
    unittest.main()
