"""Synthetic vrfview/model.rs and gameplay_cli.rs projections only."""
import gzip
import json
import math
import unittest
import xml.etree.ElementTree as ET
from unittest import mock

from support import TempDirTestCase, run_cli

import map_analytics as ma

PRIVATE = "PRIVATE_REPLAY_NAME.vrf"
UUID = "caa97e9c-b9c4-4cda-80aa-430219f3f93e"
NAME = "SecretPlayer#0000"
PUUID = "private_account_1234567890"
SVG = "{http://www.w3.org/2000/svg}"


def track(p, *rows, **extra):
    return dict(p=p, samples=[v for t, x, y in rows for v in (t, x, y, 0, 90, 0)], **extra)


def bundle():
    return dict(format="vrfview", version=1,
                map=dict(name="Ascent", url="/Game/Maps/Ascent/Ascent"),
                players=[dict(id=1, team="Blue", label=NAME), dict(id=2, team="Red", puuid=PUUID),
                         dict(id=3, team="Red", uuid=UUID)],
                rounds=[dict(number=1, start=0, live=100, post=900, end=1000, attack="Blue")],
                events=[dict(t=220, kind="kill", p=1, target=2, at=[401, 600, 0]),
                        dict(t=400, kind="plant", p=1, site="A", at=[50, -30, 1]),
                        dict(t=550, kind="kill", p=3, target=1)],
                tracks=[track(1, (180, -1, 200), (540, 120, 190)),
                        track(2, (200, 980, 500)), track(3, (530, 120, 190))],
                provenance=dict(path="/private/" + PRIVATE))


def gameplay():
    return dict(schema_version=1,
                players=[dict(actor_net_guid=5, team="Red"), dict(actor_net_guid=6, team="Blue")],
                rounds=[dict(round_number=1, open_ms=0, next_open_ms=None, buy_end_ms=50,
                             post_round_ms=700, attacker_team="Red", plant_ms=350,
                             plant_site=1, plant_x=401, plant_y=-500, plant_z=0)],
                deaths=[dict(time_ms=150, round_status="resolved", round_number=1,
                             killer=dict(player_state_ref=5, status="resolved"),
                             victim=dict(player_state_ref=6, status="resolved"))],
                kill_data=[dict(time_ms=150, actor_net_guid=5)])


def layers(doc, **kwargs):
    return ma.analyze([doc], **kwargs)["layers"]


def counts(layer):
    return layer["located"], layer["unlocated"], layer["excluded"]


class SpatialTests(unittest.TestCase):
    def setUp(self):
        self.doc = bundle()

    def test_signed_floor_and_half_open_edges(self):
        cells = layers(self.doc)["kills"]["cells"]
        self.assertEqual(cells, [dict(x=-1, y=1, count=1, attack=1, defense=0, unknown=0),
                                 dict(x=0, y=0, count=1, attack=0, defense=1, unknown=0)])

    def test_fractional_bin(self):
        cell = layers(self.doc, bin_cm=2.5)["plants"]["cells"][0]
        self.assertEqual((cell["x"], cell["y"]), (20, -12))

    def test_origin_and_impact_are_distinct(self):
        data = layers(self.doc)
        self.assertEqual(data["first_blood"]["centroid_cm"], [-1, 200])
        self.assertEqual(data["first_death"]["centroid_cm"], [401, 600])
        self.assertEqual(data["deaths"]["centroid_cm"], [(401 + 120) / 2, 395])

    def test_attack_uses_actor_of_each_layer(self):
        data = layers(self.doc, side="attack")
        self.assertEqual(counts(data["kills"]), (1, 0, 1))
        self.assertEqual(counts(data["deaths"]), (1, 0, 1))
        self.assertEqual(data["deaths"]["centroid_cm"], [120, 190])
        self.assertEqual(counts(data["first_death"]), (0, 0, 1))
        self.assertEqual(counts(data["plants"]), (1, 0, 0))

    def test_defense_does_not_promote_later_kill(self):
        data = layers(self.doc, side="defense")
        self.assertEqual(counts(data["first_blood"]), (0, 0, 1))
        self.assertEqual(counts(data["first_death"]), (1, 0, 0))
        self.assertEqual(counts(data["plants"]), (0, 0, 1))
        self.assertEqual(counts(data["movement"]), (2, 0, 2))

    def test_unresolved_sides(self):
        self.doc["rounds"][0].pop("attack")
        self.assertEqual(sum(c["unknown"] for c in layers(self.doc)["kills"]["cells"]), 2)
        self.assertEqual(counts(layers(self.doc, side="defense")["kills"]), (0, 0, 2))

    def test_opening_sorted_before_phase_filter(self):
        self.doc["events"].reverse()
        data = layers(self.doc, round_phase="post-plant")
        self.assertEqual(counts(data["kills"]), (1, 0, 1))
        self.assertEqual(counts(data["first_blood"]), (0, 0, 1))
        self.assertEqual(counts(data["plants"]), (1, 0, 0))
        self.assertEqual(counts(layers(self.doc, round_phase="pre-plant")["plants"]), (0, 0, 1))

    def test_equal_times_plant_and_sample_boundaries(self):
        self.doc["tracks"] = [track(1, *[(t, 1, 1) for t in (99, 100, 399, 400, 899, 900, 1000)])]
        self.doc["events"] = self.doc["events"][1:2]
        for phase, expected in (("buy", 1), ("live", 4), ("post", 1),
                                ("pre-plant", 2), ("post-plant", 2)):
            with self.subTest(phase=phase):
                self.assertEqual(counts(layers(self.doc, round_phase=phase)["movement"]),
                                 (expected, 0, 7 - expected))

    def test_tied_kills_source_order(self):
        self.doc["events"].insert(0, dict(t=220, kind="kill", p=3, target=1, at=[77, 82, 3]))
        data = layers(self.doc)
        self.assertEqual(data["first_death"]["centroid_cm"], [77, 82])
        self.assertEqual(counts(data["first_blood"]), (0, 1, 0))

    def test_suicide_not_opening_duel(self):
        self.doc["events"].insert(0, dict(t=110, kind="kill", p=3, target=3))
        self.assertEqual(layers(self.doc)["first_blood"]["centroid_cm"], [-1, 200])

    def test_multiple_rounds_side_switch_and_death_reset(self):
        self.doc["rounds"].append(dict(start=1000, live=1000, end=2000, attack="Red"))
        self.doc["tracks"][0]["samples"].extend([1000, -1, 200, 0, 0, 0])
        self.doc["events"].append(dict(t=1000, kind="kill", p=1, target=3))
        data = layers(self.doc)
        self.assertEqual(data["first_blood"]["cells"],
                         [dict(x=-1, y=1, count=2, attack=1, defense=1, unknown=0)])
        self.assertEqual(data["movement"]["hotspots"][0]["count"], 2)

    def test_movement_counts_round_once_even_across_sides(self):
        self.doc["tracks"].append(track(4, (100, 10, 10), (101, 11, 11)))
        data = ma.analyze([self.doc, self.doc])["layers"]["movement"]
        cell = next(c for c in data["cells"] if (c["x"], c["y"]) == (0, 0))
        self.assertEqual(cell, dict(x=0, y=0, count=2, attack=2, defense=2, unknown=2))
        self.assertEqual(counts(data), (12, 0, 0))

    def test_gap_or_cut_invalidates_position_no_interpolation(self):
        for kind in ("cuts", "gaps"):
            self.doc["tracks"][0] = track(1, (180, -4000, 0), (250, 4000, 0), **{kind: [200]})
            data = layers(self.doc)
            self.assertEqual(counts(data["first_blood"]), (0, 1, 0))
            self.assertEqual(data["movement"]["occupied"], 4)

    def test_trailing_gap(self):
        self.doc["tracks"][0] = track(1, (200, 1, 1), gaps=[215])
        self.assertEqual(counts(layers(self.doc)["first_blood"]), (0, 1, 0))

    def test_future_or_stale_samples_never_backfill(self):
        self.doc["events"] = [dict(kind="kill", t=500, p=1, target=2)]
        self.doc["tracks"] = [track(1, (249, 1, 2), (501, 3, 4)), track(2, (250, 5, 6))]
        data = layers(self.doc)
        self.assertEqual(counts(data["kills"]), (0, 1, 0))
        self.assertEqual(data["deaths"]["centroid_cm"], [5, 6])

    def test_after_death_excluded_until_revive_even_when_kill_filtered(self):
        self.doc["tracks"][1] = track(2, (200, 1, 1), (450, 700, 1), (500, 920, 1))
        self.doc["events"].append(dict(kind="revive", p=2, t=500))
        data = layers(self.doc, round_phase="post-plant")["movement"]
        self.assertEqual(counts(data), (3, 0, 3))
        self.assertEqual([c["x"] for c in data["cells"]], [0, 4])

    def test_plant_missing_never_uses_planter_pose(self):
        self.doc["events"][1].pop("at")
        result = ma.analyze([self.doc])
        self.assertEqual(counts(result["layers"]["plants"]), (0, 1, 0))
        self.assertEqual(result["layers"]["plants"]["cells"], [])
        self.assertIsNone(result["sites"]["A"]["centroid_cm"])
        self.assertEqual(result["sites"]["A"]["unlocated"], 1)

    def test_sites_are_fixed_and_centroids_weight_events(self):
        other = bundle()
        other["events"][1]["at"] = [1000, 10]
        third = bundle()
        third["events"][1]["site"] = NAME
        result = ma.analyze([self.doc, other, third], top_k=1)
        self.assertEqual(result["sites"]["A"]["centroid_cm"], [525, -10])
        self.assertEqual(result["sites"]["unknown"]["located"], 1)
        self.assertEqual([c["count"] for c in result["layers"]["plants"]["hotspots"]], [2])

    def test_tied_hotspots_are_lexicographic(self):
        hot = layers(self.doc, top_k=1)["kills"]["hotspots"]
        self.assertEqual([c["x"] for c in hot], [-1])

    def test_invalid_numbers_quarantined(self):
        for bad in (True, "12", None, math.inf, -math.inf, math.nan, 10**400):
            with self.subTest(bad=bad):
                self.doc["events"][0]["at"][2] = bad
                self.doc["events"][1]["at"][0] = bad
                self.doc["tracks"][0]["samples"][2] = bad
                data = layers(self.doc)
                for name in ("first_death", "first_blood", "plants", "movement"):
                    self.assertEqual(data[name]["unlocated"], 1)
                json.dumps(data, allow_nan=False)

    def test_limits(self):
        for size in (0, -1, math.nan, math.inf, 1e-300, 1e308):
            with self.assertRaises(ValueError):
                layers(self.doc, bin_cm=size)
        with mock.patch.object(ma, "MAX_CELLS", 1), self.assertRaises(ValueError):
            layers(self.doc)
        self.doc["events"][0]["at"] = [1e12, 1]
        with self.assertRaises(ValueError):
            layers(self.doc)

    def test_gameplay_death_count_not_kill_data(self):
        result = ma.analyze([gameplay()])
        self.assertIsNone(result["map"])
        self.assertEqual(result["sites"]["B"]["centroid_cm"], [401, -500])
        for name in ("kills", "deaths", "first_blood", "first_death"):
            self.assertEqual(counts(result["layers"][name]), (0, 1, 0))
        self.assertEqual(counts(layers(gameplay(), side="attack")["deaths"]), (0, 0, 1))

    def test_enriched_report_preserves_impact_and_damage_origin(self):
        doc = dict(players=[dict(player_state_net_guid=1, team="Blue"),
                            dict(player_state_net_guid=2, team="Red")],
                   rounds=[dict(start_ms=10, buy_end_ms=50, post_round_ms=300, attacker_team="Blue")],
                   contacts=[dict(round_number=0, fatal=True, death_ms=100, killer=1, damager=1, victim=2,
                                  damage_origin=[100, 20, 0], impact_location=[-100, 40, 0])])
        data = layers(ma.spatial_input(doc, True))
        self.assertEqual(data["first_blood"]["centroid_cm"], [100, 20])
        self.assertEqual(data["first_death"]["centroid_cm"], [-100, 40])
        doc["contacts"][0]["damager"] = 3
        self.assertEqual(counts(layers(ma.spatial_input(doc, True))["kills"]), (0, 1, 0))

    def test_no_spatial_evidence_does_not_require_clocks(self):
        doc = dict(players=[], rounds=[dict(plant_ms=100, plant_site=1)])
        self.assertIsNone(ma.spatial_input(doc, True))

    def test_gameplay_unlocated_and_excluded(self):
        doc = gameplay()
        doc["rounds"][0]["plant_x"] = None
        doc["deaths"][0]["round_status"] = "ambiguous_round"
        data = layers(doc)
        self.assertEqual(counts(data["plants"]), (0, 1, 0))
        self.assertEqual(counts(data["deaths"]), (0, 0, 1))

    def test_pool_requires_common_map(self):
        for docs in ([gameplay(), self.doc], [self.doc, gameplay()], [gameplay(), gameplay()]):
            with self.assertRaises(ma.MapError):
                ma.analyze(docs)
            self.assertEqual(ma.analyze(docs, map_name="Ascent")["rounds"], 2)
        with self.assertRaises(ma.MapError):
            ma.analyze([self.doc, gameplay()], map_name="Pitt")

    def test_invalid_rounds_and_samples(self):
        self.doc["rounds"].append(dict(start=999, end=1100))
        with self.assertRaises(ValueError):
            layers(self.doc)
        self.doc["rounds"].pop()
        self.doc["tracks"][0]["samples"].pop()
        with self.assertRaises(ValueError):
            layers(self.doc)


class CliTests(TempDirTestCase):
    def setUp(self):
        self.root = self.tmp()
        self.source = self.root / (PRIVATE + ".json")
        self.source.write_text(json.dumps(bundle()), encoding="utf-8")

    def assert_private(self, text):
        for token in (str(self.root), PRIVATE, NAME, PUUID, UUID, "/Game/", "/private/", "Traceback"):
            self.assertNotIn(token, text)

    def test_gzip_and_plain_identical(self):
        zipped = self.root / "test.json.gz"
        zipped.write_bytes(gzip.compress(self.source.read_bytes()))
        original = run_cli(ma.main, self.source)
        self.assertEqual(original[0], 0, original[2])
        self.assertEqual(run_cli(ma.main, zipped), original)
        code, output, errors = run_cli(ma.main, zipped, self.source)
        self.assertEqual((code, errors), (0, ""))
        self.assertEqual(json.loads(output)["layers"]["kills"]["located"], 4)

    def test_json_contract(self):
        code, output, errors = run_cli(ma.main, self.source, "--side", "attack", "--bin-cm", "10",
                                       "--round-phase", "live", "--top-k", "1")
        self.assertEqual((code, errors), (0, ""))
        result = json.loads(output)
        self.assert_fields(result, format="vrfkit.map_analytics", version=1, inputs=1,
                           map="Ascent", bin_cm=10, side="attack", round_phase="live")
        self.assertEqual(result["layers"]["plants"]["cells"][0]["x"], 5)
        self.assert_private(output)

    def test_anonymous_xml_no_active_content(self):
        code, output, errors = run_cli(ma.main, self.source, "--format", "svg")
        self.assertEqual((code, errors), (0, ""))
        root = ET.fromstring(output)
        self.assertEqual(root.tag, SVG + "svg")
        self.assertEqual(len(root.findall(SVG + "g")), 6)
        self.assertTrue(root.findall(".//" + SVG + "circle"))
        self.assertIn("Panel peak", output)
        self.assert_private(output)
        self.assertEqual(len(root.findall(f"{SVG}g/{SVG}path")), 2)
        self.assertTrue(all(node.tag in {SVG + name for name in ("svg", "title", "rect", "path", "circle", "text", "g")}
                            for node in root.iter()))
        for token in ("href", "url(", "script", "DOCTYPE", "https:"):
            self.assertNotIn(token, output)

    def test_no_data_svg(self):
        doc = bundle()
        doc.update(tracks=[], events=[])
        report = ma.analyze([doc])
        svg = ma.render_svg(report)
        self.assertEqual(len(ET.fromstring(svg).findall(SVG + "g")), 6)
        self.assertEqual(svg.count("No located observations"), 6)

    def test_canary_in_free_form_labels(self):
        doc = bundle()
        doc["map"] = dict(name=UUID)
        doc["events"][1]["site"] = NAME + "<script>"
        doc["players"][1]["team"] = PRIVATE
        self.source.write_text(json.dumps(doc), encoding="utf-8")
        for fmt in ("json", "svg"):
            code, output, errors = run_cli(ma.main, self.source, "--format", fmt)
            self.assertEqual((code, errors), (0, ""))
            self.assert_private(output)
            self.assertNotIn("script", output)

    def test_nonfinite_json_points_preserve_other_events(self):
        doc = bundle()
        doc["events"][0]["at"] = [math.nan, 30, 0]
        doc["events"][1]["at"] = [math.inf, 0, -math.inf]
        self.source.write_text(json.dumps(doc).replace("Infinity", "1e999"), encoding="utf-8")
        code, output, errors = run_cli(ma.main, self.source)
        self.assertEqual((code, errors), (0, ""))
        data = json.loads(output)
        self.assertEqual(counts(data["layers"]["deaths"]), (1, 1, 0))
        self.assertEqual(counts(data["layers"]["plants"]), (0, 1, 0))
        self.assertNotIn("NaN", output)
        self.assertNotIn("Infinity", output)

    def test_mixed_maps_private_no_publish(self):
        other = self.root / (NAME + ".json")
        other.write_text(json.dumps(dict(bundle(), map=dict(name="Port"))), encoding="utf-8")
        out = self.root / "report.json"
        out.write_bytes(b"old")
        code, output, errors = run_cli(ma.main, self.source, other, "--output", out, "--format", "both")
        self.assertEqual((code, output), (1, ""))
        self.assertIn("Map", errors)
        self.assert_private(errors)
        self.assertEqual(out.read_bytes(), b"old")
        self.assertFalse(out.with_suffix(".svg").exists())

    def test_gameplay_and_bundle_cli(self):
        game = self.root / "game.json.gz"
        game.write_bytes(gzip.compress(json.dumps(gameplay()).encode()))
        code, stdout, stderr = run_cli(ma.main, game, self.source, "--map", "Ascent")
        self.assertEqual((code, stderr), (0, ""))
        report = json.loads(stdout)
        self.assertEqual(counts(report["layers"]["kills"]), (2, 1, 0))
        self.assertEqual(counts(report["layers"]["plants"]), (2, 0, 0))
        self.assert_private(stdout)

    def test_wrong_container_types_fail_closed(self):
        for field in ("tracks", "rounds", "players", "events"):
            with self.subTest(field=field), self.assertRaises(ValueError):
                ma.analyze([dict(bundle(), **{field: {}})])

    def test_conflicting_url(self):
        doc = bundle()
        doc["map"]["url"] = "/Game/Maps/Pitt/Pitt"
        with self.assertRaises(ma.MapError):
            ma.analyze([doc])

    def test_argument_errors_private(self):
        for args in (("--side", NAME), ("--bin-cm", PRIVATE), ("--" + PUUID,), ("--format", "both")):
            with self.assert_cli_rejected() as errors:
                ma.main([str(self.source), *args])
            self.assert_private(errors.getvalue())

    def test_malformed_or_missing_private(self):
        for filename, content in (("missing", None), ("broken.gz", b"not gzip"),
                                  ("bad", b'{"format":'), ("root", b"[]"),
                                  ("duplicate", b'{"x":0,"x":1}'),
                                  ("schema", json.dumps(dict(bundle(), version=2)).encode())):
            path = self.root / (PRIVATE + filename)
            if content is not None:
                path.write_bytes(content)
            code, output, errors = run_cli(ma.main, path)
            self.assertEqual((code, output), (1, ""))
            self.assert_private(errors)

    def test_decompressed_size_limit(self):
        path = self.root / "large.gz"
        path.write_bytes(gzip.compress(self.source.read_bytes()))
        with mock.patch.object(ma, "MAX_BYTES", len(self.source.read_bytes()) - 1):
            self.assertEqual(run_cli(ma.main, path)[0], 1)

    def test_atomic_single_outputs(self):
        for fmt in ("json", "svg"):
            target = self.root / "sub" / ("out." + fmt)
            result = run_cli(ma.main, self.source, "--format", fmt, "--output", target)
            self.assertEqual(result, (0, "", ""))
            payload = target.read_text(encoding="utf-8")
            self.assert_private(payload)
            self.assertTrue(payload.endswith("\n"))
            if fmt == "json":
                self.assertEqual(json.loads(payload), ma.analyze([bundle()]))
            else:
                ET.fromstring(payload)

    def test_both_outputs(self):
        out = self.root / "out.v1"
        self.assertEqual(run_cli(ma.main, self.source, "--output", out, "--format", "both"), (0, "", ""))
        report = json.loads((self.root / "out.v1.json").read_bytes())
        self.assertEqual((self.root / "out.v1.svg").read_text(encoding="utf-8"), ma.render_svg(report))

    def test_second_replace_failure_restores_pair(self):
        first, second = self.root / "out.json", self.root / "out.svg"
        first.write_bytes(b"previous JSON")
        second.write_bytes(b"previous SVG")
        replace = ma.atomic_io.os.replace

        def fail_second(src, dst):
            if dst == second:
                raise OSError(str(second) + PRIVATE)
            return replace(src, dst)

        with mock.patch.object(ma.atomic_io.os, "replace", fail_second):
            code, output, errors = run_cli(ma.main, self.source, "--output", first, "--format", "both")
        self.assertEqual((code, output), (1, ""))
        self.assert_private(errors)
        self.assertEqual(first.read_bytes(), b"previous JSON")
        self.assertEqual(second.read_bytes(), b"previous SVG")
        self.assertFalse(list(self.root.glob(".vrfkit-*")))

    def test_input_alias_refused(self):
        original = self.source.read_bytes()
        for fmt, out in (("json", self.source), ("both", self.source.with_suffix(""))):
            code, output, errors = run_cli(ma.main, self.source, "--format", fmt, "--output", out)
            self.assertEqual((code, output), (1, ""))
            self.assert_private(errors)
            self.assertEqual(self.source.read_bytes(), original)

    def test_replay_output_refused(self):
        output = self.root / PRIVATE
        code, stdout, errors = run_cli(ma.main, self.source, "--output", output)
        self.assertEqual((code, stdout), (1, ""))
        self.assertFalse(output.exists())
        self.assert_private(errors)


if __name__ == "__main__":
    unittest.main()
