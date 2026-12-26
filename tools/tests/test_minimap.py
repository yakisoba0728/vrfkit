"""`minimap.py`: crossed axes, a park slot judged on x and z, and a check
that fails for a map without constants or a projection that does not fit."""
from __future__ import annotations

import json

import pyarrow as pa
import pyarrow.parquet as pq

from support import DEEP_JSON, TempDirTestCase, run_cli
import minimap

MAP = "/Game/Maps/Test/Test"
CONSTANTS = {"xMultiplier": 2.0, "yMultiplier": 3.0, "xScalarToAdd": 10.0, "yScalarToAdd": 20.0}
FITTING = {"xMultiplier": 0.001, "yMultiplier": -0.0001, "xScalarToAdd": 0.5, "yScalarToAdd": 0.5}


class MinimapTests(TempDirTestCase):
    def setUp(self):
        self.root = self.tmp()

    def write_export(self, positions=((4000, 400, 0),), constants=FITTING, name=MAP):
        export = self.root / "export"
        export.mkdir(exist_ok=True)
        (export / "manifest.json").write_text(json.dumps(
            {"level_names_and_times": [{"name": name, "time_ms": 0}]}), encoding="utf-8")
        pq.write_table(pa.table({axis: pa.array([p[i] for p in positions], pa.float32())
                                 for i, axis in enumerate(("pos_x", "pos_y", "pos_z"))}),
                       export / "movement.parquet")
        maps = self.root / "maps.json"
        maps.write_text(json.dumps({"data": [{"mapUrl": name, **constants}]}), encoding="utf-8")
        return export, maps

    def cli(self, export, maps, encoding=None):
        return run_cli(minimap.main, "--export", export, "--maps", maps, encoding=encoding)

    def assert_refused(self, export, maps):
        code, out, err = self.cli(export, maps)
        self.assertEqual((code, out), (1, ""), err)
        self.assertTrue(err.startswith("FAILED: "), err)
        self.assertNotIn("Traceback", err)

    def test_pos_y_drives_u_and_pos_x_drives_v(self):
        self.assertEqual(minimap.project(1.0, 100.0, CONSTANTS), (210.0, 23.0))

    def test_invalid_movement_coordinates_are_refused(self):
        export, maps = self.write_export()
        pq.write_table(pa.table({"pos_x": [{"x": 1}], "pos_y": [1], "pos_z": [1]}),
                       export / "movement.parquet")
        self.assert_refused(export, maps)

    def test_a_parked_or_rare_bad_coordinate_cannot_pass_the_fit_threshold(self):
        for point in ((None, 2, 3), (1, float("inf"), 3), (1, 2, float("nan")),
                      (-50000, float("nan"), -49900)):
            with self.subTest(point=point):
                self.assert_refused(*self.write_export([(1, 2, 3)] * 99 + [point]))

    def test_scan_retains_the_diagnostic_nan_but_a_check_refuses_coercion(self):
        export, maps = self.write_export([(1, None, 2)])
        path = export / "movement.parquet"
        first, _ = minimap.scan(path, FITTING)[-1]
        self.assertNotEqual(first[0], first[0])
        for value in (True, "12.5"):
            with self.subTest(value=value):
                pq.write_table(pa.table({"pos_x": [1], "pos_y": [value], "pos_z": [3]}), path)
                self.assert_refused(export, maps)

    def test_duplicate_constants_must_agree_even_if_one_projection_fits(self):
        export, maps = self.write_export()
        target = {"mapUrl": MAP, **FITTING}
        maps.write_text(json.dumps([target, dict(target, xMultiplier="0.001")]), encoding="utf-8")
        self.assertEqual(self.cli(export, maps)[0], 0)
        maps.write_text(json.dumps([target, dict(target, yMultiplier=-0.00009)]), encoding="utf-8")
        self.assert_refused(export, maps)

    def test_batched_scan_equals_the_whole_column_computation(self):
        import random
        import numpy as np
        rng = random.Random(5)
        constants = {"xMultiplier": 1e-4, "yMultiplier": -1e-4, "xScalarToAdd": 0.5, "yScalarToAdd": 0.5}
        rows = [(rng.uniform(-6000, 6000), rng.uniform(-6000, 6000), rng.uniform(-300, 300))
                for _ in range(1003)]
        rows[17] = (-50000.0, 1.0, -49900.0)   # parked
        rows[500] = (0.0, 90000.0, 0.0)        # live but off the map
        path = self.root / "movement.parquet"
        pq.write_table(pa.table({axis: pa.array([r[i] for r in rows], pa.float32())
                                 for i, axis in enumerate(("pos_x", "pos_y", "pos_z"))}), path)
        x, y, z = (np.array([r[i] for r in rows], np.float32).astype(np.float64) for i in range(3))
        keep = ~minimap.parked(x, z)
        u, v = minimap.project(x[keep], y[keep], constants)
        inside = int(((u >= 0) & (u <= 1) & (v >= 0) & (v <= 1)).sum())
        for batch_rows in (7, 64, 5000):
            with self.subTest(batch_rows=batch_rows):
                total, live, got_inside, bounds = minimap.scan(path, constants, batch_rows)
                self.assertEqual((total, live, got_inside), (1003, 1002, inside))
                self.assertEqual(bounds, ((u.min(), u.max()), (v.min(), v.max())))
        self.assertLess(inside, 1002)

    def test_the_park_slot_needs_both_x_and_z(self):
        self.assertTrue(minimap.parked(-50000.0, -49900.0))
        self.assertFalse(minimap.parked(500.0, -49900.0))  # a fall through the slot's height
        self.assertFalse(minimap.parked(-50000.0, 100.0))

    def test_a_map_without_constants_is_refused(self):
        maps = self.root / "maps.json"
        maps.write_text(json.dumps([{"mapUrl": MAP, **dict.fromkeys(CONSTANTS, 0)}]), encoding="utf-8")
        with self.assertRaises(KeyError):
            minimap.load_constants(maps, MAP)
        with self.assertRaises(KeyError):
            minimap.load_constants(maps, "/Game/Maps/Other/Other")
        self.assert_refused(*self.write_export([(0, 0, 0)], dict.fromkeys(CONSTANTS, 0)))

    def test_the_check_passes_a_fitting_projection_and_ignores_parked_rows(self):
        # Asymmetric: |pos_y| <= 500 and |pos_x| <= 5000 fit, so only the crossed order passes.
        positions = [(4000, 400, 0), (-300, -450, 50), (-50000, 0, -49900)]
        self.assertEqual(self.cli(*self.write_export(positions))[0], 0)
        self.assertEqual(self.cli(*self.write_export(positions + [(100, 5000, 0)]))[0], 1)

    def test_no_live_rows_is_reported_without_an_invented_percentage(self):
        for positions in ((), ((-50000, 0, -49900),)):
            with self.subTest(positions=positions):
                code, out, err = self.cli(*self.write_export(positions))
                self.assertEqual((code, err), (1, "FAILED: no live movement rows\n"), out)
                self.assertIn("  live rows inside [0,1]^2: 0 (?)\n", out)

    def test_malformed_maps_and_manifest_fail_cleanly(self):
        export, maps = self.write_export()
        deep = DEEP_JSON
        for path, key, invalid in (
                (export / "manifest.json", "level_names_and_times", (None, {}, [None], [MAP], [{"name": 5}])),
                (maps, "data", (None, {}, [None], [1], [{"mapUrl": MAP}]))):
            valid = path.read_text(encoding="utf-8")
            values = [json.dumps({key: value}) for value in invalid]
            for text in ("null", "42", '"abc"', "[]", "[null]", deep, *values,
                         valid[:-1] + "," + valid[1:], valid[:-1] + ', "n": NaN}',
                         valid[:-1] + ', "n": 1e309}'):
                with self.subTest(file=path.name, text=text[:80]):
                    path.write_text(text, encoding="utf-8")
                    self.assert_refused(export, maps)
            path.write_text(valid, encoding="utf-8")

    def test_invalid_minimap_constants_do_not_produce_coordinates(self):
        export, maps = self.write_export()
        for key, value in (("xMultiplier", "0"), ("yMultiplier", "0"), ("xMultiplier", "abc"),
                           ("xMultiplier", "nan"), ("yMultiplier", True), ("xScalarToAdd", None),
                           ("yScalarToAdd", []), ("xScalarToAdd", 10**500), ("yMultiplier", "1e309")):
            with self.subTest(key=key, value=value):
                entry = {"mapUrl": MAP, **FITTING, key: value}
                maps.write_text(json.dumps([entry]), encoding="utf-8")
                with self.assertRaises(KeyError if value == "0" else ValueError):
                    minimap.load_constants(maps, MAP)
                self.assert_refused(export, maps)
        self.assert_refused(*self.write_export(constants=dict(FITTING, xMultiplier=1e308)))

    def test_map_names_are_nonempty_strings_and_print_on_restricted_consoles(self):
        for name in (None, 5, ""):
            with self.subTest(name=name):
                self.assert_refused(*self.write_export(name=name))
        export, maps = self.write_export(name="\uacb0\uacfc")
        code, out, _ = self.cli(export, maps, "cp1252")
        self.assertEqual(code, 0)
        self.assertIn(r"\uacb0\uacfc", out)
        code, _, err = self.cli(export, self.root / "\uacb0\uacfc", "cp1252")
        self.assertEqual(code, 1)
        self.assertIn(r"\uacb0\uacfc", err)

    def test_legacy_list_optional_fields_and_known_coordinate_still_pass(self):
        export, maps = self.write_export()
        maps.write_text(json.dumps([
            {"mapUrl": "/Game/Maps/Other/Other", "xMultiplier": 0},
            {"mapUrl": MAP, "xMultiplier": 0},
            {"mapUrl": MAP, "xMultiplier": None, "yMultiplier": None},
            {"mapUrl": MAP, **FITTING, "unused": None},
        ]), encoding="utf-8")
        code, out, err = self.cli(export, maps)
        self.assertEqual((code, err), (0, ""))
        self.assertIn("u 0.900..0.900, v 0.100..0.100", out)

    def test_maps_argument_is_required_without_fallback(self):
        export, _ = self.write_export()
        with self.assertRaises(SystemExit) as raised:
            run_cli(minimap.main, "--export", export)
        self.assertEqual(raised.exception.code, 2)
