"""Producer and viewer policies for both closed revision-1 vocabularies."""

from __future__ import annotations

import gzip
import io
import json
import math
import unittest
from contextlib import redirect_stderr, redirect_stdout
from copy import deepcopy
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

from tests.stdlib.review_fixture import complete, core, enriched, independent
from vrfkit_tools import cli
from vrfkit_tools import review as rv
from vrfkit_tools.review import models


class ProfileTests(unittest.TestCase):
    def test_coverage_selects_profile_with_identical_payload(self):
        for profile in (rv.V1_16, rv.V1_20_BRIDGE):
            other = rv.V1_16 if profile == rv.V1_20_BRIDGE else rv.V1_20_BRIDGE
            with self.subTest(profile=profile):
                doc = enriched(profile, votes=[])
                resolved = rv.validate_review(doc)
                self.assertEqual(resolved.profile, profile)
                self.assertEqual(tuple(item.family for item in resolved.coverage), profile.families)
                self.assertEqual(resolved, rv.validate_review(doc, profile=profile.value))
                with self.assertRaisesRegex(rv.Invalid, "profile"):
                    rv.validate_review(doc, profile=other)
                del doc["review"]
                doc["provenance"]["layers"]["votes"] = "partial"
                self.assertIsNone(rv.validate_review(doc).review)
                with self.assertRaisesRegex(rv.Invalid, "missing"):
                    rv.validate_review(doc, require_review=True)
                doc["provenance"]["counts"]["votes"] = 1
                with self.assertRaisesRegex(rv.Invalid, "coverage"):
                    rv.validate_review(doc)
        self.assertIsNone(rv.validate_review(core()).review)

    def test_mixed_coverage_or_foreign_key_rejected(self):
        for target in ("layers", "counts"):
            for key in ("weaponDrops", "lastSeen", "forecasts", "projectileRuns"):
                doc = enriched()
                del doc["provenance"][target][key]
                with self.subTest(target=target, key=key), self.assertRaisesRegex(rv.Invalid, "coverage"):
                    rv.validate_review(doc)
            doc = enriched()
            doc["provenance"][target]["unknown"] = 0 if target == "counts" else "empty"
            with self.assertRaises(rv.Invalid):
                rv.validate_review(doc)
        doc = enriched(rv.V1_16)
        doc["review"]["lastSeen"] = []
        with self.assertRaisesRegex(rv.Invalid, "unsupported"):
            rv.validate_review(doc)
        for name in ("spottedTargets", "forecastPoints"):
            doc = enriched(rv.V1_16)
            doc["provenance"]["counts"][name] = 0
            with self.assertRaises(rv.Invalid):
                rv.validate_review(doc)

    def test_all_families_and_budgets(self):
        for profile, rows, points in ((rv.V1_16, 27, 3), (rv.V1_20_BRIDGE, 39, 13)):
            bundle = complete(profile)
            result = rv.round_trip(bundle)
            self.assertEqual((result.records, result.samples), (rows, points))
            self.assertEqual(tuple(result.review), ("revision", *profile.families))
            self.assertEqual(rv.check_producer(bundle, core(), independent(bundle)), result)
            self.assertEqual(result, rv.read_review(bundle))
            self.assertFalse(result.warnings)
            self.assertFalse(result.quarantined)

    def test_revision_and_nested_counters(self):
        for revision in (1.0, 1.5, None, True, "1", 2):
            doc = enriched()
            doc["review"]["revision"] = revision
            with self.subTest(revision=revision), self.assertRaisesRegex(rv.Invalid, "revision"):
                rv.validate_review(doc)
        for name in ("wallVertices", "spottedTargets", "forecastPoints"):
            for value in (-1, None, 2.0, True):
                doc = complete()
                doc["provenance"]["counts"][name] = value
                with self.subTest(key=name, value=value), self.assertRaises(rv.Invalid):
                    rv.validate_review(doc)
            del doc["provenance"]["counts"][name]
            with self.assertRaises(rv.Invalid):
                rv.validate_review(doc)
        doc = enriched()
        doc["review"]["revision"] = 3
        self.assertEqual(rv.read_review(doc).warnings, ((None, "revision"),))

    def test_diagnostics_must_match_coverage(self):
        doc = complete()
        p = doc["provenance"]
        for key, n in (
            ("review_lastSeen_NoLink", 4),
            ("review_lastSeen_Conflict", -1),
            ("review_forecasts_Unsupported", 0.0),
            ("review_bad_Rejected", 1),
            ("review_ultSteps_Unknown", 2),
            ("review_votes_Ambiguous", 2**53),
        ):
            p["diagnostics"] = {key: n}
            with self.subTest(tag=key), self.assertRaises(rv.Invalid):
                rv.validate_review(doc)
        p["diagnostics"] = {"review_lastSeen_NoLink": 4}
        p["layers"]["lastSeen"] = "partial"
        rv.validate_review(doc)
        doc["review"]["ultSteps"][1] = {"t": 400, "p": 1, "interrupted": True}
        with self.assertRaisesRegex(rv.Invalid, "ultSteps coverage"):
            rv.validate_review(doc)

    def test_fatal_core_checks_even_during_inspection(self):
        for section, key, value in (
            ("tracks", "cuts", [80]),
            ("players", "team", "other"),
            ("rounds", "end", 1300),
            ("events", "t", -3),
            ("states", "p", False),
            ("events", "motion", [140, 0, 1, math.inf]),
        ):
            doc = core()
            doc[section][0][key] = value
            with self.subTest(section=section, key=key), self.assertRaisesRegex(rv.Invalid, "core"):
                rv.read_review(doc)

    def test_reject_any_extra_review_row_field(self):
        for key in rv.V1_20_BRIDGE.families:
            doc = complete()
            family = doc["review"][key]
            target = family if key == "matchEnd" else family[-1]
            target["extra"] = True
            with self.subTest(key=key), self.assertRaisesRegex(rv.Invalid, key):
                rv.validate_review(doc)
            result = rv.read_review(doc)
            self.assertNotIn(key, result.review)
            self.assertIn(key, result.quarantined)


class FamilyTests(unittest.TestCase):
    def test_links_are_positional_and_unique(self):
        for family, index, edit in (
            ("weaponPickups", 0, {"drop": 1}),
            ("transfers", 0, {"pickup": False}),
            ("transfers", 0, {"request": 1}),
            ("ultUses", 1, {"repeatOf": 1}),
            ("gunRequests", 2, {"by": 3}),
            ("ultSteps", 1, {"held": 5}),
            ("skillLineage", 0, {"hops": 0}),
            ("activeEffects", 0, {"signal": "cloud"}),
            ("activeEffects", 0, {"end": 601}),
            ("wallPaths", 0, {"baseEvents": [0, 0]}),
            ("spikeClocks", 0, {"terminalAt": 819}),
            ("spikeClocks", 0, {"increases": 5}),
            ("transitions", 0, {"r": 2}),
            ("votes", 0, {"thresholdMet": False}),
            ("timerPauses", 0, {"paused": 0}),
            ("timeouts", 0, {"vote": 0}),
        ):
            doc = complete()
            doc["review"][family][index].update(edit)
            with self.subTest(family=family, edit=edit), self.assertRaisesRegex(rv.Invalid, family):
                rv.validate_review(doc)
        for key in ("weaponPickups", "transfers", "skillLineage", "spikeClocks", "timeouts"):
            doc = complete()
            doc["review"][key] *= 2
            doc["provenance"]["counts"][key] = 2
            with self.subTest(key=key), self.assertRaisesRegex(rv.Invalid, key):
                rv.validate_review(doc)

    def test_quarantine_and_broken_optional_links(self):
        doc = complete()
        doc["review"]["weaponDrops"][0]["gun"] = None
        before = deepcopy(doc)
        result = rv.validate_review(doc, mode=rv.Mode.INSPECT)
        self.assertEqual(result.quarantined, ("weaponDrops",))
        self.assertEqual(
            result.warnings, (("weaponDrops", "invalid"), ("weaponPickups", "link"), ("transfers", "link"))
        )
        self.assertNotIn("drop", result.review["weaponPickups"][0])
        self.assertNotIn("pickup", result.review["transfers"][0])
        self.assertEqual(result.review["transfers"][0]["request"], 2)
        self.assertEqual(doc, before)
        result.review["matchEnd"]["played"]["Red"] = 8
        result.review["wallPaths"][0]["pieces"][0][0][1] = 4
        result.review["forecasts"][0]["path"][0]["at"][1] = 0
        result.review["votes"][0]["states"].clear()
        self.assertEqual(doc, before)

    def test_spatial_timing_and_object_ordinals(self):
        for family, edit in (
            ("deathSpots", {"caller": "2"}),
            ("deathSpots", {"targets": []}),
            ("deathSpots", {"targets": [{"at": [0, 0, 0]}] * 6}),
            ("deathSpots", {"targets": [{"at": [0, 0, 0], "p": 4}]}),
            ("lastSeen", {"yaw": -1}),
            ("lastSeen", {"yaw": 360}),
            ("lastSeen", {"yaw": math.nan}),
            ("lastSeen", {"t": 1000}),
            ("lastSeen", {"p": True}),
            ("lastSeen", {"at": [2**53, 2, 0]}),
            ("forecasts", {"object": 2}),
            ("forecasts", {"path": [{"at": [1, 2, 3], "elapsedSeconds": 1}]}),
            ("forecasts", {"path": [{"at": [1, 2, 3], "elapsedSeconds": 0}] * 2}),
            ("forecasts", {"path": [{"at": [1, 2, 3], "elapsedSeconds": 0, "velocity": [0, 1, 2]}]}),
            ("projectileRuns", {"object": 1}),
            ("projectileRuns", {"object": 4}),
            ("projectileRuns", {"samples": [[1500, 1, 1, 2], [1651, 1, 1, 1]]}),
            ("projectileRuns", {"samples": [[1500, 1, 1, 2], [1500, 1, 1, 1]]}),
            ("projectileRuns", {"samples": [[1501, 1, 1, 2]]}),
            ("projectileRuns", {"t": 970, "samples": [[970, 0, 1, 1], [1100, 0, 1, 1]]}),
        ):
            doc = complete()
            doc["review"][family][0].update(edit)
            with self.subTest(family=family, edit=edit), self.assertRaisesRegex(rv.Invalid, family):
                rv.validate_review(doc)
            self.assertIn(family, rv.read_review(doc).quarantined)

    def test_budget_rollback_preserves_disjoint_run_ordinals(self):
        doc = complete()
        doc["review"]["forecasts"][1]["path"][1]["at"][2] = float("inf")
        result = rv.read_review(doc)
        self.assertEqual((result.records, result.samples), (33, 9))
        self.assertEqual(result.quarantined, ("forecasts",))
        self.assertEqual([row["object"] for row in result.review["projectileRuns"]], [3, 4])
        with patch.object(models, "MAX_RECORDS", 33), patch.object(models, "MAX_SAMPLES", 9):
            result = rv.read_review(doc)
            self.assertEqual(result.warnings, (("forecasts", "limit"),))
            self.assertIn("projectileRuns", result.review)
        for cap, expected in (("MAX_RECORDS", 65536), ("MAX_SAMPLES", 262144), ("MAX_PIECE", 8192)):
            self.assertEqual(getattr(models, cap), expected)
        wall = {"route": "anchor", "pieces": [[[150, 1, 2, 3]] * 8192]}
        doc = enriched(wallPaths=[wall])
        self.assertEqual(rv.validate_review(doc).samples, 8192)
        wall["pieces"][0].append([150, 0, 0, 0])
        self.assertEqual(rv.read_review(doc).warnings, (("wallPaths", "limit"),))

    def test_spoiler_revelation_and_gaps(self):
        doc = complete()
        times = {
            (o.family, o.index, o.child): (o.t, o.reveal, o.display_round, o.seekable)
            for o in rv.observations(doc)
        }
        self.assertEqual(times["votes", 0, 0], (1420, 1420, 2, True))
        self.assertEqual(times["votes", 0, 1], (1500, 1700, 2, True))
        self.assertEqual(times["matchEnd", 0, None], (1510, 1700, 2, True))
        self.assertEqual(times["spikeClocks", 0, None], (500, 870, 1, True))
        self.assertEqual(times["timerPauses", 0, None], (1060, 1060, None, False))
        self.assertEqual(times["transitions", 1, None], (840, 870, 1, True))
        self.assertEqual(times["projectileRuns", 0, 1], (1650, 1650, 2, True))
        del doc["rounds"][-1]["post"]
        self.assertIsNone(next(o.reveal for o in rv.observations(doc) if o.family == "matchEnd"))

    def test_singleton_and_award_suffix(self):
        end = {
            "t": 1750,
            "played": {"Blue": 1, "Red": 1},
            "basis": "surrenderAwards",
            "winner": "Red",
            "awards": [{"t": 1750, "index": 2, "team": "Red"}],
        }
        doc = enriched(matchEnd=end)
        self.assertEqual(rv.validate_review(doc).records, 2)
        end["awards"][0]["index"] = 1
        with self.assertRaisesRegex(rv.Invalid, "matchEnd"):
            rv.validate_review(doc)
        doc["review"]["matchEnd"] = [end]
        with self.assertRaisesRegex(rv.Invalid, "matchEnd"):
            rv.validate_review(doc)


class TransportTests(unittest.TestCase):
    def setUp(self):
        self.directory = Path(self.enterContext(TemporaryDirectory()))
        self.path = self.directory / "untrusted-file"

    def test_bounded_loader_and_number_spelling(self):
        for bad in (b'{"x":0,"x":1}', b'{"n":Infinity}', b'{"n":-1e999}', b'{"x":NaN}', b"\xff", b"\x1f\x8b"):
            self.path.write_bytes(bad)
            with self.subTest(payload=bad), self.assertRaises(rv.Invalid):
                rv.load_bundle(self.path)
        data = b'{"n":-0}'
        for encode in (bytes, gzip.compress):
            self.path.write_bytes(encode(data))
            with self.assertRaisesRegex(rv.Invalid, "limit"):
                rv.load_bundle(self.path, max_bytes=len(data) - 1)
            self.assertEqual(math.copysign(1, rv.load_bundle(self.path, max_bytes=len(data))["n"]), -1)
        imported = json.loads(json.dumps(complete()), parse_int=float)
        self.assertEqual(rv.read_review(imported), rv.read_review(complete()))
        with self.assertRaises(rv.Invalid):
            rv.validate_review(imported)

    def test_independent_origin_requires_exact_equal_facts(self):
        bundle = complete()
        main = independent(bundle)
        for item in (bundle, main):
            item["provenance"]["extractors"] = {"projectile_contacts": {"status": "ok"}}
        rv.check_producer(bundle, core(), main)
        main["review"]["lastSeen"][0]["at"][1] = 0.0
        with self.assertRaisesRegex(rv.Invalid, "main"):
            rv.check_producer(bundle, core(), main)
        for field, key in (("counts", "unexpected"), ("diagnostics", "review_other")):
            plain = core()
            plain["provenance"][field][key] = 1
            with self.subTest(field=field), self.assertRaisesRegex(rv.Invalid, "changed_core"):
                rv.check_producer(bundle, plain, independent(bundle))
        plain = core()
        plain["events"][0]["t"] += 1
        with self.assertRaisesRegex(rv.Invalid, "changed_core"):
            rv.check_producer(bundle, plain, independent(bundle))
        for doc in (plain := core(), bundle):
            doc["players"][1]["label"] = "CANARY"
        with self.assertRaisesRegex(rv.Invalid, "redaction"):
            rv.check_producer(bundle, plain, independent(bundle))

    def run_cli(self, *options, expected=0):
        with redirect_stderr(io.StringIO()) as err, redirect_stdout(io.StringIO()) as out:
            status = cli.main(["review", str(self.path), *options])
        self.assertEqual(status, expected, err.getvalue())
        for marker in ("CANARY", str(self.directory), self.path.name, "Phantom"):
            self.assertNotIn(marker, err.getvalue() + out.getvalue())
        return json.loads(out.getvalue()) if not status else None

    def test_cli_reveals_only_counts_and_allowlisted_labels(self):
        self.run_cli(expected=1)
        doc = complete()
        self.path.write_bytes(gzip.compress(json.dumps(doc).encode()))
        self.assertEqual(self.run_cli("--round-trip")["records"], 39)
        self.run_cli("--profile", "V1_16", expected=1)
        self.run_cli("--round-trip", "--inspect", expected=2)
        doc["review"]["timerPauses"][0]["paused"] = "CANARY"
        self.path.write_text(json.dumps(doc), encoding="utf-8")
        self.run_cli(expected=1)
        self.assertEqual(
            self.run_cli("--inspect")["warnings"], [{"family": "timerPauses", "reason": "invalid"}]
        )
        text = {
            "rounds": [{"ceremony": "AceCeremony_C"}, {"ceremony": "CANARY"}],
            "rewards": [{"reward_name": name} for name in ("Kill", "kill", "Kill ", "SP1-K3 Inititated")],
        }
        self.path.write_text(json.dumps(text), encoding="utf-8")
        self.assertEqual(
            self.run_cli("--gameplay-text"),
            {
                "ceremonies": ["AceCeremony_C", None],
                "reward_names": ["Kill", None, None, "SP1-K3 Inititated"],
            },
        )
        self.assertIsNone(rv.project_gameplay_text({"rounds": []})["reward_names"])

    def test_cli_export_controls_accept_explicit_trusted_tools(self):
        result = rv.validate_review(complete())
        for flag in ("--tools", "--tools-dir"):
            with self.subTest(flag=flag), patch.object(rv, "check_exports", return_value=result) as verify:
                summary = self.run_cli(
                    "--check-exports", "main", flag, "adapters", "--round-trip", "--profile", "V1_20_BRIDGE"
                )
                verify.assert_called_once_with(
                    self.path,
                    Path("main"),
                    check_round_trip=True,
                    tools_dir=Path("adapters"),
                    profile="V1_20_BRIDGE",
                )
                self.assertEqual(summary["records"], result.records)
            self.run_cli(flag, "adapters", expected=2)
