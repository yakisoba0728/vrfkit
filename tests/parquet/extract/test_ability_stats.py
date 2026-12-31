"""Incomplete statistics remain independent of the fully witnessed cast service."""
from __future__ import annotations

import json
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory

from tests.support.abilities import DECLARED, GROUP, cast, synthetic_token
from tests.support.evidence import BUILD, delta, export, packed
from tests.support.match import declarations
from vrfkit_tools.extract import ability_stats, write_view
from vrfkit_tools.parquet import Export
from vrfkit_tools.parquet.cast_statistics import Cast, DISAGREE, SHORT
from vrfkit_tools.wire import InputError


class Statistics(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.base = Path(temp.name).resolve()

    def read(self, rows, fields=DECLARED, build=BUILD, observations=False):
        manifest = dict(replay_build=build, players=[dict(actor_net_guid=6, subject=synthetic_token())])
        if fields:
            manifest.update(declarations({GROUP: fields}))
        self.root = export(self.base / "data", fields=rows, manifest=manifest)
        return ability_stats.build(Export.open(self.root), observations=observations)

    def test_nested_and_attributes(self):
        doc = self.read(cast() + cast(620, initial=False, location=False, amount=1.0), observations=True)
        item, = doc["casts"]
        self.assertEqual((item["cast_x"], item["cast_y"], item["cast_z"]), (1, 2, 3))
        self.assertEqual(item["location_sources"], [item["first_source"]])
        self.assertEqual(item["location_history"][0]["position"], dict(x=4, y=5, z=6))
        self.assertEqual(item["effects"][0]["affected_targets"],
                         [dict(subject=synthetic_token(), player_state_net_guid=6, value=1.0)])
        out = self.base / "stats.json"
        write_view(self.root, view="ability_stats", out=out)
        self.assertEqual(json.loads(out.read_bytes())["summary"], doc["summary"])

    def test_replacement_drops_untouched_arrays(self):
        doc = self.read(cast() + cast(620, location=False, effect=False))
        self.assertEqual((doc["summary"]["effects"], doc["summary"]["effect_locations"]), (0, 0))
        self.assertEqual(doc["casts"][0]["last_seen_ms"], 620)

    def test_snapshot_survives_a_later_sparse_write_and_shrink(self):
        live = Cast({"slot": 1}, [{"stat": 2, "targets": [{"value": 3}]}], [(4, 5, 6)], {0: (7, 8)})
        stored = live.snapshot()
        live.header.clear()
        live.effects[0]["stat"] = 0
        live.effects[0]["targets"][0]["value"] = 0
        live.effects[0]["targets"].clear()
        live.effects.clear()
        live.locations.clear()
        live.writers.clear()
        self.assertEqual(stored, Cast({"slot": 1}, [{"stat": 2, "targets": [{"value": 3}]}],
                                      [(4, 5, 6)], {0: (7, 8)}))

    def test_bad_parent_invalidates_future_sparse_updates(self):
        bad = dict(cast(620)[-1], raw_bits=b"\0", bit_count=8)
        doc = self.read(cast() + [bad] + cast(710, initial=False))
        self.assertEqual(doc["counts"]["array windows that did not parse"], 1)
        self.assertEqual(doc["counts"]["elements without an identity"], 1)
        self.assertEqual(doc["casts"][0]["last_seen_ms"], 410)

    def test_target_truncation_with_extra_byte(self):
        raw, n = delta((0, [(13, delta((0, [(18, (bytes(3), 24))])))]))
        doc = self.read(cast() + [dict(cast(620)[-1], raw_bits=raw, bit_count=n)])
        self.assertEqual(doc["counts"]["AffectedTargetsArray windows with a zero trailer"], 1)
        self.assertEqual(doc["casts"][0]["effects"][0]["affected_targets"], [])

    def test_rank_from_array_tail(self):
        initial = cast()[:-1]
        duplicate = [dict(r, field_name=r["field_name"].replace("[0]", "[1]", 1)) for r in initial]
        raw, n = delta((1, [(4, packed("B", 4))]))
        doc = self.read(initial + duplicate + [dict(cast()[-1], raw_bits=raw, bit_count=n)] + cast(710))
        self.assertEqual([c["last_seen_ms"] for c in doc["casts"]], [710, 410])
        self.assertEqual(doc["counts"]["casts that share an identity with an older cast"], 1)

    def test_vector_projection_and_parent(self):
        rows = cast()
        rows[7]["value_str"] = "(4, 5, 7)"
        self.assertEqual(self.read(rows)["counts"][DISAGREE], 1)
        rows[6].update(raw_bits=b"\0\0", bit_count=16)
        self.assertEqual(self.read(rows)["casts"], [])

    def test_short_layouts(self):
        for h in (12, 17):
            with self.subTest(h=h):
                fields = {k: v for k, v in DECLARED.items() if k <= h}
                doc = self.read(cast(effect=False), fields, SHORT)
                self.assertEqual(len(doc["undeclared_arrays"]), 2 if h == 12 else 1)
                with self.assertRaises(InputError):
                    self.read(cast(), fields, SHORT)
                with self.assertRaises(InputError):
                    self.read([cast()[-1]], fields, SHORT)
                with self.assertRaises(InputError):
                    self.read(cast(effect=False), fields)

    def test_component_absence_and_invalid_rows(self):
        self.assertEqual(self.read([], {})["casts"], [])
        for rows, fields in ((cast(), {}), ([dict(cast()[0], value_bool=True)], DECLARED),
                             (cast() + cast(210), DECLARED), (cast() + [dict(cast()[-1], object_net_guid=26)], DECLARED),
                             ([dict(cast()[0], field_name=cast()[0]["field_name"].replace("[0]", "[4096]"))], DECLARED)):
            with self.assertRaises(InputError):
                self.read(rows, fields)
        with self.assertRaises(InputError):
            self.read(cast()[:-1], observations=True)
