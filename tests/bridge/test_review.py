"""Validate actual redacted vrfview bundles, including the independent main-stream control."""

import os
import unittest
from copy import deepcopy
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

import pyarrow.parquet as pq
from vrfview_bridge import review as consumer, review_receipts, views
from vrfview_bridge.cli import write_bundle
from vrfview_bridge.pack import pack
from vrfview_bridge.source import ExportError

from tests.bridge.support import TOOLS, paired_exports
from vrfkit_tools import review as rv

SPATIAL = ("deathSpots", "lastSeen", "forecasts", "projectileRuns")


def without_spatial(bundle, *, legacy):
    """Give both profiles exactly the same payload. Only coverage selects the vocabulary."""
    doc = deepcopy(bundle)
    provenance = doc["provenance"]
    for key in SPATIAL:
        doc["review"].pop(key, None)
        if legacy:
            del provenance["layers"][key]
        else:
            provenance["layers"][key] = "unavailable"
    for key in (*SPATIAL, "spottedTargets", "forecastPoints"):
        if legacy:
            del provenance["counts"][key]
        else:
            provenance["counts"][key] = 0
    return doc


class PackedReviewTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        # Keep the three expensive real packs shared. Every mutation below uses a detached copy.
        base = Path(cls.enterClassContext(TemporaryDirectory())).resolve()
        cls.main, cls.saved = paired_exports(base)
        docs = {}

        def capture(root, *, tools, review):
            bundle = pack(root, tools=tools, review=review)
            name = "control" if root != cls.saved else "live" if review else "core"
            path = base / (name + (".json.gz" if review else ".json"))
            write_bundle(bundle, path)
            docs[name] = rv.load_bundle(path)
            return bundle

        with patch.dict(os.environ):
            os.environ.pop("VRFKIT_TOOLS", None)
            os.environ.pop("PYTHONPATH", None)
            cls.result = rv.check_exports(cls.saved, cls.main, tools_dir=TOOLS, pack=capture, round_trip=True)
        cls.live, cls.core, cls.control = docs["live"], docs["core"], docs["control"]

    def test_consumer_reports_all_selected_producers(self):
        self.assertEqual(consumer.FAMILIES, rv.V1_20_BRIDGE.families)
        self.assertEqual(consumer.FAMILIES, rv.V1_16.families + SPATIAL)
        expected = set(views.REPORTS)
        review_tools = set(consumer.REPORT_FAMILIES) - {"last_seen"}
        self.assertEqual(len(expected | review_tools), 24)
        for doc in (self.core, self.live, self.control):
            provenance = doc["provenance"]
            statuses = provenance["extractors"]
            self.assertEqual(set(statuses), expected | review_tools if "review" in doc else expected)
            for name, report in statuses.items():
                with self.subTest(tool=name, review="review" in doc):
                    self.assertEqual(report["status"], "ok")
                    self.assertEqual(report.get("exit", 0), 0)
                    self.assertIs(type(report["rows"]), int)
            self.assertEqual(statuses["engagements"]["counts"]["enemy_kills"], 1)
            self.assertEqual(statuses["active_effects"]["motionRows"], 3)
            self.assertIs(provenance["redacted"], True)
            self.assertEqual([p["label"] for p in doc["players"]], ["Player 1", "Player 2"])
            self.assertNotIn("slot-", str(doc))
        self.assertEqual(self.live["provenance"]["layers"]["lastSeen"], "unavailable")
        self.assertNotIn("lastSeen", self.live["review"])
        self.assertEqual(self.live["review"]["deathSpots"], [
            {"t": 500, "caller": 2, "targets": [{"p": 1, "at": [250, -120, 30]}]},
        ])
        self.assertEqual(self.live["review"]["ultUses"], [{"t": 430, "p": 1}])

    def test_review_is_additive_and_main_stream_derived(self):
        self.assertEqual(self.result.profile, rv.V1_20_BRIDGE)
        self.assertFalse(self.result.warnings)
        self.assertEqual(self.result, rv.check_producer(self.live, self.core, self.control, profile=rv.V1_20_BRIDGE))
        self.assertEqual(self.result, rv.round_trip(self.live))
        self.assertNotIn("review", self.core)
        for key in ("map", "players", "rounds", "tracks", "states", "events"):
            self.assertEqual(self.core[key], self.live[key])
        self.assertEqual(self.live["review"], self.control["review"])
        self.assertIs(self.control["provenance"]["manifest"]["quality"]["checkpoints_enabled"], False)
        self.assertIs(self.live["provenance"]["manifest"]["quality"]["checkpoints_enabled"], True)
        for kwargs in ({"tools": TOOLS, "redact": False}, {"tools": None}):
            with self.assertRaises(ExportError):
                pack(self.saved, review=True, **kwargs)

    def test_structurally_valid_altered_controls_are_rejected(self):
        changed = deepcopy(self.core)
        changed["tracks"][0]["samples"][1] += 1
        rv.validate_review(changed)
        with self.assertRaisesRegex(rv.Invalid, "changed_core"):
            rv.check_producer(self.live, changed, self.control)
        altered = deepcopy(self.control)
        altered["review"]["projectileRuns"][0]["samples"][0][1] += 1
        rv.validate_review(altered, require_review=True)
        with self.assertRaisesRegex(rv.Invalid, "main"):
            rv.check_producer(self.live, self.core, altered)

    def test_saved_observations_are_absent_from_both_main_controls(self):
        name = "checkpoint_fields.parquet"
        self.assertEqual(pq.read_table(self.saved / name)["time_ms"].to_pylist(), [460])
        self.assertFalse(any(self.main.glob("checkpoint_*")))
        with rv.main_control(self.saved, self.main) as staged:
            self.assertEqual(pq.read_metadata(staged / name).num_rows, 0)
            for table in ("checkpoint_export_fields.parquet", "checkpoint_export_groups.parquet"):
                self.assertEqual((staged / table).read_bytes(), (self.saved / table).read_bytes())
        with TemporaryDirectory() as tmp:
            before = review_receipts.inputs(self.saved)
            spatial = review_receipts._main_only(self.saved, Path(tmp).resolve(), before)
            self.assertEqual({p.name for p in spatial.iterdir()}, set(review_receipts.INPUTS))
            self.assertEqual(review_receipts.inputs(spatial), before)
        runs = self.live["review"]["projectileRuns"]
        self.assertEqual([row["object"] for row in runs], [2, 3])
        self.assertEqual([[p[0] for p in row["samples"]] for row in runs], [[180], [240, 390]])
        samples = [
            obs for obs in rv.observations(self.live)
            if obs.family == "projectileRuns" and obs.child is not None
        ]
        self.assertEqual([(r.index, r.child, r.reveal) for r in samples], [(0, 0, 180), (1, 0, 240), (1, 1, 390)])

    def test_profile_comes_from_full_coverage_even_without_spatial_payloads(self):
        old = without_spatial(self.live, legacy=True)
        current = without_spatial(self.live, legacy=False)
        self.assertEqual(old["review"], current["review"])
        for doc, profile, other in ((old, rv.V1_16, rv.V1_20_BRIDGE), (current, rv.V1_20_BRIDGE, rv.V1_16)):
            with self.subTest(profile=profile):
                result = rv.validate_review(doc, profile=rv.AUTO, require_review=True)
                self.assertEqual(result.profile, profile)
                self.assertEqual(tuple(item.family for item in result.coverage), profile.families)
                self.assertEqual(rv.round_trip(doc, profile=profile), result)
                with self.assertRaisesRegex(rv.Invalid, "profile"):
                    rv.validate_review(doc, profile=other)
                for section in ("counts", "layers"):
                    mixed = deepcopy(doc)
                    fields = mixed["provenance"][section]
                    if profile == rv.V1_16:
                        fields["lastSeen"] = 0 if section == "counts" else "unavailable"
                    else:
                        del fields["lastSeen"]
                    with self.assertRaisesRegex(rv.Invalid, "coverage"):
                        rv.validate_review(mixed)

    def test_core_only_and_absent_review_coverage(self):
        self.assertEqual(rv.validate_review(self.core).profile, rv.AUTO)
        with self.assertRaisesRegex(rv.Invalid, "missing"):
            rv.validate_review(self.core, require_review=True)
        for profile in (rv.V1_16, rv.V1_20_BRIDGE):
            doc = deepcopy(self.core)
            p = doc["provenance"]
            p["layers"].update(dict.fromkeys(profile.families, "unavailable"))
            p["layers"]["wallPaths"] = "partial"
            p["counts"].update(dict.fromkeys(profile.families, 0))
            self.assertEqual(rv.validate_review(doc).profile, profile)
            with self.assertRaisesRegex(rv.Invalid, "missing"):
                rv.validate_review(doc, require_review=True)
            p["counts"]["wallPaths"] = 1
            with self.assertRaisesRegex(rv.Invalid, "coverage"):
                rv.validate_review(doc)
            p["counts"]["wallPaths"] = 0
            p["layers"]["wallPaths"] = "empty"
            with self.assertRaisesRegex(rv.Invalid, "coverage"):
                rv.validate_review(doc)

    def test_closed_profiles_reject_invalid_facts_and_diagnostics(self):
        for legacy in (True, False):
            source = without_spatial(self.live, legacy=True) if legacy else self.live
            for path, value in (
                (("review", "revision"), True),
                (("review", "revision"), 1.0),
                (("review", "unknown"), []),
                (("review", "lastSeen"), []),
                (("review", "matchEnd"), []),
                (("review", "ultUses", 0, "p"), 3),
                (("review", "transitions", 0, "extra"), 0),
                (("provenance", "diagnostics", "review_transitions_Rejected"), 1),
                (("provenance", "counts", "ultUses"), 0),
                (("provenance", "counts", "forecastPoints"), 3),
                (("provenance", "counts", "spottedTargets"), True),
                (("provenance", "layers", "transitions"), "empty"),
            ):
                with self.subTest(legacy=legacy, path=path, value=value):
                    doc = deepcopy(source)
                    target = doc
                    for key in path[:-1]:
                        target = target[key]
                    target[path[-1]] = value
                    with self.assertRaises(rv.Invalid):
                        rv.validate_review(doc)
            doc = deepcopy(source)
            del doc["review"]["ultUses"]
            with self.assertRaisesRegex(rv.Invalid, "coverage"):
                rv.validate_review(doc)

    def test_quarantine_releases_budgets_and_preserves_run_ordinals(self):
        doc = deepcopy(self.live)
        doc["review"]["forecasts"][0]["path"][1]["at"][0] = float("inf")
        with self.assertRaisesRegex(rv.Invalid, "forecasts"):
            rv.validate_review(doc)
        result = rv.read_review(doc)
        self.assertEqual(result.quarantined, ("forecasts",))
        self.assertNotIn("forecasts", result.review)
        self.assertEqual(result.review["projectileRuns"], self.live["review"]["projectileRuns"])
        self.assertEqual((result.records, result.samples), (self.result.records - 3, self.result.samples - 2))
        self.assertIn("forecasts", doc["review"])
        for key, value in (("object", 1), ("samples", [[240, 5, 2, -4], [391, 5, 16, -4]])):
            doc = deepcopy(self.live)
            doc["review"]["projectileRuns"][1][key] = value
            with self.assertRaisesRegex(rv.Invalid, "projectileRuns"):
                rv.validate_review(doc)
            recovered = rv.read_review(doc)
            self.assertEqual(recovered.quarantined, ("projectileRuns",))
            self.assertEqual(recovered.review["forecasts"], self.live["review"]["forecasts"])

    def test_legacy_quarantine_keeps_later_round_transitions(self):
        doc = without_spatial(self.live, legacy=True)
        doc["review"]["ultUses"][0]["p"] = 2**53
        with self.assertRaisesRegex(rv.Invalid, "ultUses"):
            rv.validate_review(doc, profile=rv.V1_16)
        result = rv.read_review(doc)
        self.assertEqual(result.profile, rv.V1_16)
        self.assertEqual(result.quarantined, ("ultUses",))
        self.assertNotIn("ultUses", result.review)
        self.assertEqual(result.review["transitions"], self.live["review"]["transitions"])
