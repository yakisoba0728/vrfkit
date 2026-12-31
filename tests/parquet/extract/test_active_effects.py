import math
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

import pyarrow as pa
import pyarrow.parquet as pq

from tests.support.evidence import actor, export, field
from vrfkit_tools.extract import active_effects, write_view
from vrfkit_tools.parquet import Export, _io
from vrfkit_tools.wire import InputError

SMOKE = "/Game/Characters/Wushu/S0/Ability_4/GameObject_Wushu_4_SmokeZone.GameObject_Wushu_4_SmokeZone_C"


class EffectsTests(unittest.TestCase):
    def setUp(self):
        temporary = TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        fields = [field("ReplicatedMovement", 5, 10, '{"location":{"x":-0,"y":5,"z":6}}')]
        actors = [actor(10, SMOKE, spawn_x=1, spawn_y=2, spawn_z=3), actor(10, None, 6, "close")]
        self.root = export(Path(temporary.name).resolve(), fields=fields, actors=actors)
        self.effects = self.root / "active_effects.parquet"
        self.tracks = self.root / "actor_tracks.parquet"

    def test_refresh_in_export_keeps_signed_zero(self):
        first = write_view(self.root, view="active_effects", out=self.effects, tracks=self.tracks)
        effect, = pq.read_table(self.effects).to_pylist()
        self.assertEqual(effect["duration_ms"], 5)
        record, = pq.read_table(self.tracks).to_pylist()
        self.assertEqual(math.copysign(1, record["x"]), -1)
        second = write_view(self.root, view="active_effects", out=self.effects, tracks=self.tracks)
        self.assertEqual(first.output_sha256, second.output_sha256)

    def test_paired_outputs_parse_an_unchanged_manifest_once(self):
        with patch.object(_io, "_document", wraps=_io._document) as parse:
            write_view(self.root, view="active_effects", out=self.effects, tracks=self.tracks)
            self.assertEqual(parse.call_count, 1)

    def test_class_metadata_never_reuses_spawn_values_or_skips_validation(self):
        actors = [actor(guid, SMOKE, spawn_x=guid, spawn_y=2, spawn_z=3) for guid in (10, 20)]
        source = Export.open(export(self.root, actors=actors))
        with patch.object(active_effects, "_class_info", wraps=active_effects._class_info) as classify:
            result = active_effects.build(source)
            self.assertEqual([r["spawn_x"] for r in result.records], [10., 20.])
            self.assertEqual(classify.call_count, 1)
        actors[-1]["spawn_z"] = None
        export(self.root, actors=actors)
        with self.assertRaisesRegex(InputError, "invalid effect spawn"):
            active_effects.build(source)

    def test_track_components_validate_unprojected_rotation_and_integer_precision(self):
        def measurement(roll):
            value = '{"location":{"x":-0,"y":1,"z":0},"rotation":{"pitch":2,"yaw":3,"roll":' + roll + '}}'
            return dict(active_effects._measurements(field("ReplicatedMovement", 5, 10, value)))

        measured = measurement("0")
        self.assertEqual(measured, {"x": -0.0, "y": 1.0, "z": 0.0, "yaw": 3.0})
        self.assertEqual(math.copysign(1, measured["x"]), -1)
        for roll in ("true", "null", '"1"', "1e512", str(2**53 + 1)):
            with self.subTest(roll=roll), self.assertRaises(InputError):
                measurement(roll)

    def test_track_cache_preserves_row_validation_and_distinct_records(self):
        value = '{"location":{"x":1,"y":2,"z":3}}'
        rows = [field("ReplicatedMovement", time, 10, value) for time in range(4)]
        rows[1]["value_bool"] = False
        rows[2]["object_net_guid"] = 12
        source = Export.open(export(self.root, fields=rows))
        with patch.object(active_effects, "_coordinates", wraps=active_effects._coordinates) as decode:
            result = active_effects.tracks(source)
        self.assertEqual(decode.call_count, 1)
        self.assertEqual([r["x"] for r in result.records], [1., None, None, 1.])
        result.records[0]["x"] = 9.
        self.assertEqual(result.records[-1]["x"], 1.)

    def test_wrong_projection_keeps_sample_without_coordinates(self):
        path = self.root / "fields.parquet"
        table = pq.read_table(path)
        index = table.schema.get_field_index("value_str")
        pq.write_table(table.set_column(index, "value_str", pa.array([1], type=pa.uint32())), path)
        tracks = active_effects.tracks(Export.open(self.root))
        record, = tracks.records
        self.assertEqual(record["time_ms"], 5)
        for key in ("x", "y", "z", "vx", "vy", "vz", "yaw"):
            self.assertIsNone(record[key])
        self.assertEqual(tracks.counts, {"/Test": 1})

    def test_refresh_never_replaces_inputs_or_duplicate_targets(self):
        for path in (self.effects, self.root / "actors.parquet", self.root / "checkpoint_fields.parquet"):
            prior = path.read_bytes() if path.exists() else None
            with self.subTest(name=path.name), self.assertRaises(InputError):
                write_view(self.root, view="active_effects", out=self.effects, tracks=path)
            self.assertFalse(self.effects.exists())
            if prior is not None:
                self.assertEqual(path.read_bytes(), prior)

    def test_replacing_a_distinct_hard_link_keeps_the_source(self):
        fields = self.root / "fields.parquet"
        original = fields.read_bytes()
        try:
            self.tracks.hardlink_to(fields)
        except OSError:
            # A filesystem without hard links still exercises name-based replacement.
            self.tracks.write_bytes(original)
        write_view(self.root, view="active_effects", out=self.effects, tracks=self.tracks)
        self.assertFalse(self.tracks.samefile(fields))
        self.assertEqual(fields.read_bytes(), original)
        self.assertEqual(pq.read_table(self.tracks).num_rows, 1)
