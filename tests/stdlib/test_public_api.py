"""Exercise the public Python surfaces with immutable options and relative paths."""

from __future__ import annotations

import inspect
import json
import os
import unittest
from dataclasses import FrozenInstanceError, fields
from pathlib import Path
from tempfile import TemporaryDirectory
from typing import get_type_hints
from unittest.mock import patch

from tests.stdlib.test_aggregate import gameplay, report
from tests.stdlib.test_analytics import CANARY, game, put, viewer
from vrfkit_tools import analytics as api
from vrfkit_tools import ops, review
from vrfkit_tools.core.errors import ConflictError, InvalidInput, UsageError


class _Path:
    def __init__(self, path):
        self.path = path

    def __fspath__(self):
        return str(self.path)


class PublicAPI(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(TemporaryDirectory())).resolve()
        self.source = put(self.root / "evidence", game((1, 6, 400)))

    def test_all_exported_functions_have_named_result_types(self):
        for package in (api, ops, review):
            for name in package.__all__:
                obj = getattr(package, name)
                if inspect.isfunction(obj):
                    with self.subTest(name=name):
                        self.assertIn("return", get_type_hints(obj))
                        self.assertNotEqual(get_type_hints(obj)["return"], dict)

    def test_frozen_options_and_explicit_destinations(self):
        for instance in (
            api.SessionInput(self.source),
            api.SessionOptions(),
            api.AggregateOptions(),
            api.MapOptions(),
            api.TableDestination(format="csv", output_dir=self.root),
            api.load_match(self.source),
            api.load_spatial(viewer()),
            ops.BatchOptions(),
        ):
            self.assertFalse(hasattr(instance, "__dict__"))
            self.assertNotIn(str(self.root), repr(instance))
            with self.assertRaises(FrozenInstanceError):
                setattr(instance, fields(instance)[0].name, None)
        for kw in (
            {"format": "sqlite"},
            {"format": "csv", "output_file": self.root},
            {"format": "ndjson", "output_file": self.root, "output_dir": self.root},
            {"format": "other"},
        ):
            with self.assertRaises(UsageError):
                api.TableDestination(**kw)
        with self.assertRaises(UsageError):
            api.SessionOptions(baseline="text")
        with self.assertRaises(UsageError):
            api.SessionOptions(csv=1)
        with self.assertRaises(UsageError):
            api.AggregateOptions(metrics="win")

    def test_multiple_inputs_restart_anonymous_slots(self):
        first = api.load_match(_Path(self.source), kind=api.InputKind.GAMEPLAY)
        self.assertEqual(first.source_kind, api.InputKind.GAMEPLAY)
        self.assertEqual(first.schema_version, 1)
        with self.assertRaises(InvalidInput):
            api.load_match(self.source, kind=api.InputKind.REPORT)
        metrics = api.tactical_metrics((first, first))
        self.assertEqual([m["players"][0]["id"] for m in metrics["matches"]], ["P1", "P1"])
        card = api.summary_card(first, language=api.Language.KO)
        self.assertEqual(card["lang"], "ko")
        self.assertNotIn(CANARY, api.render_card(card, format=api.CardFormat.HTML))
        self.assertNotIn(CANARY, json.dumps(metrics))

    def test_aggregate_rechecks_file_and_report_receipt(self):
        raw = gameplay({})
        in_memory = api.load_match(raw)
        source = put(self.root / "complete", raw)
        loaded = api.load_match(source)
        options = api.AggregateOptions(role="attack", teams=("1=Blue", "2=Blue"), metrics=("win",))
        result = api.aggregate_matches([in_memory, loaded], options=options)
        self.assertEqual(result["totals"]["duplicates"], 1)
        put(source, gameplay({}, {}))
        with self.assertRaises(ConflictError):
            api.aggregate_matches([loaded])
        fixture = self.root / "report"
        fixture.mkdir()
        digest = report(fixture)
        loaded = api.load_match(fixture)
        with patch("vrfkit_tools.analytics.aggregate._source_digests", return_value={digest}):
            self.assertEqual(api.aggregate_matches([loaded])["totals"]["confirmed"], 1)
            receipt = fixture / "receipt.json"
            receipt.write_bytes(receipt.read_bytes() + b"\n")
            with self.assertRaises(ConflictError):
                api.aggregate_matches([loaded])

    def test_table_artifacts_include_counts_and_no_paths_in_value(self):
        for kind in api.TableFormat:
            target = _Path(self.root / kind.value)
            dest = (
                api.TableDestination(format=kind, output_file=target)
                if kind is api.TableFormat.SQLITE
                else api.TableDestination(format=kind, output_dir=target)
            )
            result = api.export_tables([api.load_match(self.source)], destination=dest)
            self.assertEqual(result.value["row_counts"]["players"], 10)
            self.assertEqual(result.value["row_counts"]["kills"], 1)
            self.assertEqual(len(result.paths), 1 if kind == "sqlite" else 8)
            self.assertTrue(all(p.is_file() for p in result.paths))
            self.assertNotIn(str(self.root), json.dumps(result.value))
            self.assertNotIn(str(self.root), repr(result))

    def test_session_manifest_is_separate_from_local_files(self):
        item = api.SessionInput(_Path(self.source), map_name="Ascent")
        options = api.SessionOptions(language=api.Language.KO, csv=True, ndjson=True)
        root = self.root / "session"
        result = api.publish_session([item, item], output_dir=_Path(root), options=options)
        self.assertEqual(result.value, json.loads((root / "manifest.json").read_bytes()))
        self.assertEqual(set(result.paths), {p for p in root.rglob("*") if p.is_file()})
        self.assertNotIn(os.fspath(root), repr(result))
        self.assertEqual(result.value["profiles"], ["gameplay"] * 2)
        self.assertTrue(result.value["comparison"])

    def test_units_and_map_options(self):
        doc = viewer()
        first = api.load_spatial(doc)
        self.assertEqual(first.level, "Ascent")
        result = api.map_analytics([first], options=api.MapOptions(bin_cm=100, top_k=1))
        self.assertEqual(result["bin_cm"], 100)
        self.assertEqual(len(result["layers"]["movement"]["hotspots"]), 1)
        second = viewer()
        second["tracks"][0]["samples"][1] -= 1
        self.assertTrue(api.replay_diff(doc, second, position_tolerance_cm=1)["equivalent"])
        for invalid in (-1, True, float("nan"), float("inf")):
            with self.assertRaises(InvalidInput):
                api.replay_diff(doc, second, time_tolerance_ms=invalid)
