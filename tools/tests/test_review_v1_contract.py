"""Synthetic v1 documents. No viewer installation or replay is required."""
from __future__ import annotations

from collections import Counter
from copy import deepcopy
import gzip
import json
import math
from types import SimpleNamespace
import unittest
from unittest.mock import patch

from support import TempDirTestCase, read_parquet, run_cli

import review_v1_contract as rv


def core():
    return {
        "format": "vrfview", "version": 1, "map": {"name": "Arena"},
        "players": [{"id": i, "label": f"Player {i}", "team": "Blue" if i == 3 else "Red", "agent": None}
                    for i in (1, 2, 3)],
        "rounds": [
            {"number": 1, "start": 0, "end": 100, "live": 10, "post": 80, "winner": "Red",
             "sourceNumber": 0, "sourceBase": 0},
            {"number": 2, "start": 110, "end": 200, "live": 120, "post": 180, "winner": "Blue"},
        ],
        "tracks": [{"p": 1, "samples": [0, 1, 2, 3, 4, 5, 110, 6, 7, 8, 9, 10], "cuts": [110], "gaps": [100]}],
        "events": [{"t": 5, "kind": "wall", "p": 1, "end": 75},
                   {"t": 30, "kind": "plant"}, {"t": 70, "kind": "defuse"},
                   {"t": 110, "kind": "smoke", "end": 150, "motion": [110, 1, 2, 3]}],
        "states": [{"t": 5, "p": 1, "ult": 1}, {"t": 16, "p": 1, "ult": 2}],
        "provenance": {"source": "vrfkit", "projection": "enriched", "redacted": True,
                       "vrfkitVersion": "test", "sampleHz": 0, "build": "sample", "notes": [],
                       "layers": {}, "counts": {}, "diagnostics": {},
                       "manifest": {"replay_build": "sample", "quality": {"checkpoints_enabled": True}}},
    }


def enriched(**members):
    b = core()
    b["review"] = dict(revision=1, **members)
    p = b["provenance"]
    for family in rv.FAMILIES:
        n = int(family in members) if family == "matchEnd" else len(members.get(family, []))
        p["layers"][family] = ("present" if n else "empty") if family in members else "unavailable"
        p["counts"][family] = n
    if "wallPaths" in members:
        p["counts"]["wallVertices"] = sum(len(v) for row in members["wallPaths"] for v in row["pieces"])
    if any("interrupted" in row for row in members.get("ultSteps", [])):
        p["layers"]["ultSteps"] = "partial"
    return b


def full():
    return enriched(
        wallPaths=[{"route": "screen", "p": 1, "pieces": [[[5, -0.0, 2, 3]], [[5, 1, 2, 3], [9, 2, 3, 4]]],
                    "active": [{"t": 6, "end": 10}, {"t": 10}], "baseEvents": [0]}],
        gunRequests=[{"t": 0, "p": 2, "op": "make", "gun": "Vandal"},
                     {"t": 2, "p": 2, "op": "cancel", "make": 0},
                     {"t": 2, "p": 2, "op": "fulfill", "make": 0, "cancel": 1, "gun": "Vandal",
                      "by": 1, "purchase": "exact", "registry": "verified"}],
        weaponDrops=[{"t": 3, "p": 1, "gun": "Vandal", "at": [1, 2, 3]}],
        weaponPickups=[{"t": 4, "p": 2, "gun": "Vandal", "drop": 0}],
        transfers=[{"t": 4, "from": 1, "to": 2, "gun": "Vandal", "pickup": 0, "request": 2}],
        ultSteps=[{"t": 5, "p": 1, "held": 1, "acquired": 2}, {"t": 16, "p": 1, "held": 2, "acquired": 3},
                  {"t": 20, "p": 1, "interrupted": True}, {"t": 25, "p": 1, "acquired": 1}],
        ultUses=[{"t": 20, "p": 1}, {"t": 20, "p": 1, "repeatOf": 0}, {"t": 200}],
        orbPickups=[{"t": 0, "p": 3, "at": [0, 0, -0.0]}],
        skillLineage=[{"t": 5, "event": 0, "owner": 1, "instigator": 2, "hops": 2}],
        activeEffects=[{"t": 10, "end": 70, "event": 0, "p": 1, "signal": "screen"},
                       {"t": 120, "event": 3, "signal": "cloud"}],
        transitions=[{"t": 0, "r": 1, "phase": "buy"}, {"t": 10, "r": 1, "phase": "live"},
                     {"t": 72, "r": 1, "phase": "result"}, {"t": 80, "r": 1, "phase": "post"},
                     {"t": 110, "r": 2, "phase": "switch"}, {"t": 180, "r": 2, "phase": "switch"}],
        votes=[{"t": 40, "kind": "timeout", "states": [{"t": 40, "code": 1}, {"t": 45, "code": 3}],
                "team": "Blue", "yes": 3, "no": 1, "needed": 2, "thresholdMet": True},
               {"t": 150, "kind": "draw", "stage": 1, "yes": 5, "needed": 5, "thresholdMet": True,
                "states": [{"t": 150, "code": 1}, {"t": 160, "code": 3}, {"t": 160, "code": 4}]}],
        timeouts=[{"t": 45, "end": 55, "vote": 0}], timerPauses=[{"t": 45, "paused": False}],
        matchEnd={"t": 175, "basis": "tiedWithoutWinner", "played": {"Red": 1, "Blue": 1},
                  "awards": [], "vote": 1},
        spikeClocks=[{"t": 30, "event": 1, "samples": 3, "unreadable": 1, "increases": 1,
                      "terminal": "defused", "terminalAt": 70}],
    )


def control(bundle):
    result = deepcopy(bundle)
    result["provenance"]["manifest"]["quality"]["checkpoints_enabled"] = False
    return result


class ContractTests(unittest.TestCase):
    def test_all_sixteen_exact_order_and_budget(self):
        b = full()
        result = rv.validate(b)
        self.assertEqual(tuple(result.review)[1:], rv.FAMILIES)
        self.assertEqual(len(rv.FAMILIES), 16)
        self.assertEqual(result.warnings, ())
        count = sum(b["provenance"]["counts"][k] for k in rv.FAMILIES)
        self.assertEqual(result.records, count + 2 + 2 + 1 + 5)  # pieces, spans, links, states
        self.assertEqual(result.samples, 5)
        self.assertEqual(rv.round_trip(b), result)
        self.assertEqual(rv.check_producer(b, core(), control(b)), result)

    def test_projection_is_detached_and_preserves_positions(self):
        b = full()
        original = deepcopy(b)
        result = rv.read_review(b)
        wall = result.review["wallPaths"][0]
        self.assertEqual(math.copysign(1, wall["pieces"][0][0][1]), -1)
        wall["pieces"][0][0][1] = 2
        wall["baseEvents"].clear()
        wall["active"][0]["t"] = 42
        result.review["matchEnd"]["played"]["Blue"] = 4
        result.review["votes"][0]["states"].clear()
        result.review["orbPickups"][0]["at"][1] = 2
        self.assertEqual(b, original)

    def test_legacy_absent_and_no_usable_review(self):
        self.assertIsNone(rv.validate(core()).review)
        with self.assertRaises(rv.Invalid):
            rv.validate(core(), require_review=True)
        b = enriched()
        del b["review"]
        self.assertIsNone(rv.validate(b).review)
        b["provenance"]["layers"]["votes"] = "present"
        with self.assertRaises(rv.Invalid):
            rv.validate(b)
        self.assertIsNone(rv.read_review(b).review)

    def test_unsupported_extensions_and_local_reader_diagnostics(self):
        for name in (*rv.RESERVED, "futureFamily"):
            b = full()
            b["review"][name] = [{"t": 0}]
            with self.assertRaises(rv.Invalid):
                rv.validate(b)
            self.assertNotIn(name, rv.read_review(b).review)
        b = full()
        b["reviewWarnings"] = ["private"]
        self.assertFalse(rv.read_review(b).warnings)
        with self.assertRaises(rv.Invalid):
            rv.validate(b)

    def test_future_and_non_integer_revisions(self):
        for revision in (None, "1", 2, True, 1.5):
            b = full()
            b["review"]["revision"] = revision
            with self.assertRaises(rv.Invalid):
                rv.validate(b)
            self.assertEqual(rv.read_review(b), rv.Result(None, ((None, "revision"),)))

    def test_viewer_import_numbers_do_not_relax_producer_or_leak_after_an_error(self):
        b = full()
        # The same numeric values can be spelled 1, 1.0 or 1e0 in viewer JSON.
        imported = json.loads(json.dumps(b), parse_int=float)
        self.assertEqual(rv.read_review(imported), rv.read_review(b))
        self.assertEqual(rv.observations(imported), rv.observations(b))
        self.assertIs(type(rv.read_review(imported).review["transfers"][0]["pickup"]), int)
        self.assertIs(type(imported["review"]["transfers"][0]["pickup"]), float)
        with self.assertRaises(rv.Invalid):
            rv.validate(imported)
        b["review"]["revision"] = 1.0
        with self.assertRaisesRegex(rv.Invalid, "revision"):
            rv.validate(b)
        imported["version"] = 1.5
        with self.assertRaisesRegex(rv.Invalid, "core"):
            rv.read_review(imported)
        b = full()
        b["review"]["transfers"][0]["pickup"] = 0.0
        with self.assertRaisesRegex(rv.Invalid, "transfers"):
            rv.validate(b)

    def test_coverage_distinguishes_omitted_empty_loss_and_partial(self):
        b = enriched(votes=[], timeouts=[], ultSteps=[], activeEffects=[{"t": 5, "event": 0}])
        layers = b["provenance"]["layers"]
        layers.update(ultSteps="partial", activeEffects="partial", matchEnd="empty", weaponDrops="partial")
        self.assertEqual(rv.validate(b).review, b["review"])
        for key, bad in (("votes", "present"), ("timeouts", "unavailable"), ("activeEffects", "empty"),
                         ("weaponPickups", "empty"), ("matchEnd", "present")):
            broken = deepcopy(b)
            broken["provenance"]["layers"][key] = bad
            with self.subTest(key=key), self.assertRaises(rv.Invalid):
                rv.validate(broken)

    def test_missing_counts_are_legacy_only(self):
        for k in ("wallPaths", "wallVertices", "spikeClocks"):
            b = full()
            del b["provenance"]["counts"][k]
            self.assertFalse(rv.read_review(b).warnings)
            with self.assertRaises(rv.Invalid):
                rv.validate(b)
        for k in rv.FAMILIES + ("wallVertices",):
            b = full()
            b["provenance"]["counts"][k] += 1
            self.assertEqual(rv.read_review(b).warnings, (("wallPaths" if k == "wallVertices" else k, "coverage"),))
            with self.assertRaises(rv.Invalid):
                rv.validate(b)

    def test_invalid_core_is_fatal_even_without_review(self):
        edits = [
            lambda b: b.update(version=True),
            lambda b: b["players"][0].update(id=2),
            lambda b: b["rounds"][1].update(number=0),
            lambda b: b["rounds"][1].update(start=99),
            lambda b: b["tracks"][0]["samples"].pop(),
            lambda b: b["tracks"][0].update(cuts=[1]),
            lambda b: b["tracks"][0].update(gaps=[0]),
            lambda b: b["events"][3]["motion"].pop(),
            lambda b: b["events"][2].update(t=25),
            lambda b: b["events"][1].update(kind="unknown"),
            lambda b: b["states"][0].update(p=99),
            lambda b: b["states"][1].update(ult=math.nan),
            lambda b: b["provenance"].update(sampleHz=-1),
        ]
        for f in edits:
            b = core()
            f(b)
            with self.subTest(f=f), self.assertRaisesRegex(rv.Invalid, "core"):
                rv.read_review(b)

    def test_every_family_is_atomic_and_drops_unknown_fields(self):
        for family in rv.FAMILIES:
            for key, value in (("stream", "checkpoint"), ("checkpoint_index", 0), ("note", "opaque")):
                b = full()
                rows = b["review"][family]
                (rows if family == "matchEnd" else rows[-1])[key] = value
                with self.subTest(family=family, key=key), self.assertRaises(rv.Invalid):
                    rv.validate(b)
                imported = rv.read_review(b)
                self.assertIn((family, "invalid"), imported.warnings)
                self.assertEqual(set(imported.review), set(b["review"]) - {family})
                self.assertNotIn("opaque", json.dumps(imported.review))

    def test_unknown_or_null_nested_fields_are_quarantined(self):
        for keys in [("votes", 0, "states", 0), ("wallPaths", 0, "active", 0), ("matchEnd", "played")]:
            b = full()
            target = b["review"]
            for key in keys:
                target = target[key]
            target["extra"] = None
            self.assertNotIn(keys[0], rv.read_review(b).review)

    def test_missing_dependencies_strip_only_incoming_links(self):
        for missing, changes in (
            ("gunRequests", [("transfers", "request")]),
            ("weaponDrops", [("weaponPickups", "drop"), ("transfers", "pickup")]),
            ("weaponPickups", [("transfers", "pickup")]),
            ("votes", [("timeouts", "vote"), ("matchEnd", "vote")]),
        ):
            b = full()
            b["review"][missing] = [None]
            result = rv.read_review(b)
            for family, key in changes:
                rows = result.review[family]
                self.assertNotIn(key, rows if family == "matchEnd" else rows[0])
                self.assertIn((family, "link"), result.warnings)
            self.assertEqual(b["review"]["transfers"][0]["pickup"], 0)

    def test_zero_is_a_link_and_prior_indices_must_not_be_compacted(self):
        for name, index, field in (("gunRequests", 1, "make"), ("gunRequests", 2, "cancel"),
                                   ("transfers", 0, "request"), ("transfers", 0, "pickup"),
                                   ("weaponPickups", 0, "drop"), ("ultUses", 1, "repeatOf"),
                                   ("timeouts", 0, "vote"), ("skillLineage", 0, "event")):
            for bad in (-1, False, 0.0, 99, None):
                b = full()
                b["review"][name][index][field] = bad
                with self.subTest(name=name, field=field, bad=bad), self.assertRaises(rv.Invalid):
                    rv.validate(b)

    def test_bad_calls_and_invalid_cross_links(self):
        for family, index, updates in [
            ("gunRequests", 0, {"gun": "Melee"}), ("gunRequests", 1, {"t": 1}),
            ("gunRequests", 2, {"purchase": "ambiguous"}), ("gunRequests", 2, {"by": 2}),
            ("gunRequests", 2, {"by": 3}), ("gunRequests", 2, {"gun": "Ghost"}),
            ("gunRequests", 2, {"purchase": "paid"}),
            ("weaponDrops", 0, {"gun": "Spike"}), ("weaponPickups", 0, {"t": 2}),
            ("weaponPickups", 0, {"gun": "Ghost"}), ("weaponPickups", 0, {"t": 110}),
            ("transfers", 0, {"from": 2}), ("transfers", 0, {"from": 3}),
            ("transfers", 0, {"t": 5}), ("transfers", 0, {"to": 3}),
        ]:
            b = full()
            b["review"][family][index].update(updates)
            with self.subTest(family=family, updates=updates), self.assertRaises(rv.Invalid):
                rv.validate(b)
        b = full()
        del b["review"]["weaponPickups"][0]["drop"]
        with self.assertRaisesRegex(rv.Invalid, "transfers"):
            rv.validate(b)
        b["review"]["transfers"][0].pop("pickup")
        rv.validate(b)

    def test_unresolved_calls_and_unlinked_enemy_handoffs_stay_valid(self):
        rv.validate(enriched(gunRequests=[{"t": 0, "p": 2, "op": "fulfill", "purchase": "unresolved"}],
                             transfers=[{"t": 5, "from": 1, "to": 3, "gun": "Bandit"}]))
        b = full()
        b["review"]["gunRequests"][2].pop("cancel")
        with self.assertRaises(rv.Invalid):
            rv.validate(b)

    def test_unique_link_claims(self):
        for family, index in (("gunRequests", 2), ("weaponPickups", 0), ("transfers", 0),
                              ("skillLineage", 0), ("spikeClocks", 0), ("wallPaths", 0)):
            b = full()
            rows = b["review"][family]
            rows.append(rows[index])
            b["provenance"]["counts"][family] += 1
            self.assertIn((family, "invalid"), rv.read_review(b).warnings)

    def test_ult_operand_carry_interruption_and_duplicate_payload(self):
        for i, change in ((0, {"held": 2}), (1, {"acquired": 2}), (1, {"acquired": 1}),
                          (1, {"held": 10}), (1, {"t": 5}), (2, {"held": 0}),
                          (2, {"interrupted": 1}), (3, {"acquired": 0})):
            b = full()
            b["review"]["ultSteps"][i].update(change)
            with self.subTest(i=i, change=change), self.assertRaisesRegex(rv.Invalid, "ultSteps"):
                rv.validate(b)
        b = full()
        b["states"].append(dict(t=16, p=1, ult=3))
        self.assertIn(("ultSteps", "invalid"), rv.read_review(b).warnings)
        b = full()
        b["review"]["ultUses"][2].update(t=20, p=1, repeatOf=1)
        self.assertIn(("ultUses", "invalid"), rv.read_review(b).warnings)
        b = enriched(ultSteps=[{"t": 5, "p": 1, "held": 1}, {"t": 6, "p": 1, "acquired": 2},
                               {"t": 7, "p": 1, "acquired": 3}, {"t": 20, "p": 1, "interrupted": True}])
        self.assertNotIn("held", rv.validate(b).review["ultSteps"][1])

    def test_interrupted_operands_and_reported_losses_need_partial_coverage(self):
        b = full()
        b["provenance"]["layers"]["ultSteps"] = "present"
        self.assertFalse(rv.read_review(b).warnings)
        with self.assertRaisesRegex(rv.Invalid, "ultSteps coverage"):
            rv.validate(b)
        for n in (-1, 1.5, 1, 2**53):
            b = full()
            b["provenance"]["diagnostics"]["review_weaponPickups_NoLink"] = n
            with self.subTest(value=n), self.assertRaisesRegex(rv.Invalid, "weaponPickups coverage"):
                rv.validate(b)
        b = enriched(weaponPickups=[])
        b["provenance"]["diagnostics"]["review_weaponPickups_Rejected"] = 1
        with self.assertRaisesRegex(rv.Invalid, "weaponPickups coverage"):
            rv.validate(b)
        b["provenance"]["layers"]["weaponPickups"] = "partial"
        self.assertEqual(rv.validate(b).review["weaponPickups"], [])
        b["provenance"]["counts"]["wallVertices"] = 0.0
        with self.assertRaisesRegex(rv.Invalid, "wallPaths coverage"):
            rv.validate(b)

    def test_paths_owner_signals_and_monotone_pieces(self):
        for update in ({"p": 2}, {"baseEvents": [1]}, {"baseEvents": [0, 0]}, {"pieces": [[]]},
                       {"pieces": []}, {"pieces": [[[9, 1, 2, 3]], [[8, 1, 2, 3]]]},
                       {"pieces": [[[9, 1, 2, 3], [110, 1, 2, 3]]]}, {"route": "other"},
                       {"active": [{"t": 5}, {"t": 6}]}, {"active": [{"t": 6, "end": 6}]},
                       {"active": [{"t": 6, "end": 101}]}):
            b = full()
            b["review"]["wallPaths"][0].update(update)
            self.assertIn(("wallPaths", "invalid"), rv.read_review(b).warnings)

    def test_lineage_and_active_intervals(self):
        for family, change in (
            ("skillLineage", {"hops": True}), ("skillLineage", {"event": 1}),
            ("skillLineage", {"owner": 0}), ("skillLineage", {"t": 75}),
            ("activeEffects", {"t": 4}), ("activeEffects", {"signal": "cloud"}),
            ("activeEffects", {"end": 76}), ("activeEffects", {"p": None}),
        ):
            b = full()
            b["review"][family][0].update(change)
            self.assertIn((family, "invalid"), rv.read_review(b).warnings)
        good = [{"t": 20, "event": 0, "end": 21}, {"t": 21, "event": 0}]
        rv.validate(enriched(activeEffects=good))
        good[0]["end"] = 22
        with self.assertRaises(rv.Invalid):
            rv.validate(enriched(activeEffects=good))

    def test_gaps_and_last_endpoint(self):
        for t in (0, 99, 110, 200):
            rv.validate(enriched(ultUses=[{"t": t}]))
        for t in (100, 109, 201):
            with self.assertRaises(rv.Invalid):
                rv.validate(enriched(ultUses=[{"t": t}]))
        # Literal pause writes need not be seekable. A gap supplies no display round.
        item, = rv.observations(enriched(timerPauses=[{"t": 100, "paused": True}]))
        self.assertEqual((item.display_round, item.seekable), (None, False))

    def test_limits_are_inclusive_and_quarantine_releases_whole_budget(self):
        cap = rv.MAX_RECORDS
        at = [{"t": 0, "paused": False}] * cap
        self.assertEqual(rv.validate(enriched(timerPauses=at)).records, cap)
        b = enriched(timerPauses=at + [at[0]], spikeClocks=full()["review"]["spikeClocks"])
        result = rv.read_review(b)
        self.assertEqual(result.warnings, (("timerPauses", "limit"),))
        self.assertEqual(result.records, 1)
        self.assertIn("spikeClocks", result.review)
        with self.assertRaisesRegex(rv.Invalid, "limit"):
            rv.validate(b)

    def test_spatial_budget_includes_all_point_families_and_wall_vertices(self):
        piece = [[5, 1, 2, 3]] * rv.MAX_VERTICES
        wall = {"route": "anchor", "pieces": [piece] * (rv.MAX_SAMPLES // rv.MAX_VERTICES)}
        result = rv.validate(enriched(wallPaths=[wall]))
        self.assertEqual(result.samples, rv.MAX_SAMPLES)
        for name in ("weaponDrops", "weaponPickups", "orbPickups"):
            row = {"t": 5, "p": 1, "at": [0, 0, 0]}
            if name != "orbPickups":
                row["gun"] = "Warden"
            with self.subTest(name=name), self.assertRaisesRegex(rv.Invalid, name + " limit"):
                rv.validate(enriched(wallPaths=[wall], **{name: [row]}))
        over = {"route": "flame", "pieces": [piece + [piece[0]]]}
        b = enriched(wallPaths=[over], orbPickups=[{"t": 4, "p": 3, "at": [0, 0, 0]}])
        result = rv.read_review(b)
        self.assertEqual((result.warnings, result.records, result.samples), ((("wallPaths", "limit"),), 1, 1))

    def test_nested_records_and_not_only_parent_rows_count(self):
        b = full()
        with patch.object(rv, "MAX_RECORDS", 5):
            result = rv.read_review(b)
            self.assertIn(("wallPaths", "limit"), result.warnings)
            self.assertIn("gunRequests", result.review)
            self.assertLessEqual(result.records, 5)

    def test_non_finite_and_unsafe_coordinates(self):
        for number in (math.inf, -math.inf, math.nan, rv.MAX_SAFE + 1, -rv.MAX_SAFE - 1, True, "0", None):
            b = full()
            b["review"]["wallPaths"][0]["pieces"][0][0][1] = number
            with self.assertRaises(rv.Invalid):
                rv.validate(b)
            self.assertIn(("wallPaths", "invalid"), rv.read_review(b).warnings)
        rv.validate(enriched(orbPickups=[{"p": 1, "t": 0, "at": [-rv.MAX_SAFE, -0.0, rv.MAX_SAFE]}]))

    def test_transition_bounds_and_late_result(self):
        for i, change in ((0, {"r": 0}), (0, {"r": 2}), (1, {"t": 11}), (3, {"t": 79}),
                          (4, {"t": 101}), (5, {"t": 179}), (5, {"r": 3})):
            b = full()
            b["review"]["transitions"][i].update(change)
            with self.assertRaisesRegex(rv.Invalid, "transitions"):
                rv.validate(b)
        at, = rv.observations(enriched(transitions=[{"r": 1, "phase": "result", "t": 145}]))
        self.assertEqual((at.t, at.reveal, at.display_round), (145, 145, 1))

    def test_reveal_gates_are_independent_of_absolute_time(self):
        def reveals(b, family):
            return [(row.t, row.reveal) for row in rv.observations(b) if row.family == family]

        b = full()
        self.assertIn((72, 80), reveals(b, "transitions"))
        self.assertEqual(reveals(b, "matchEnd"), [(175, 180)])
        self.assertEqual(reveals(b, "votes")[-3:], [(150, 150), (160, 180), (160, 180)])
        self.assertEqual(reveals(b, "spikeClocks"), [(30, 80)])
        b["rounds"][0]["post"] = 65
        self.assertEqual(reveals(b, "spikeClocks"), [(30, 70)])
        del b["rounds"][0]["post"]
        del b["rounds"][1]["post"]
        self.assertEqual(reveals(b, "spikeClocks"), [(30, 110)])
        self.assertEqual(reveals(b, "matchEnd"), [(175, None)])
        self.assertEqual(reveals(b, "votes")[-1], (160, None))

    def test_votes_and_timeouts(self):
        for change in ({"stage": 1}, {"yes": 10}, {"no": 11}, {"thresholdMet": 1}, {"needed": 0},
                       {"thresholdMet": False}, {"states": []}, {"states": [{"t": 41, "code": 1}]},
                       {"states": [{"t": 40, "code": 1}, {"t": 42, "code": 1}]}):
            b = full()
            b["review"]["votes"][0].update(change)
            self.assertIn(("votes", "invalid"), rv.read_review(b).warnings)
        for change in ({"vote": 1}, {"t": 46}, {"end": 45}):
            b = full()
            b["review"]["timeouts"][0].update(change)
            self.assertIn(("timeouts", "invalid"), rv.read_review(b).warnings)
        for rows in ([{"t": 10, "paused": 0}], [{"t": 10, "paused": True}, {"t": 9, "paused": False}]):
            with self.assertRaises(rv.Invalid):
                rv.validate(enriched(timerPauses=rows))

    def test_match_end_leader_and_award_suffix_are_not_played_rounds(self):
        end = {"t": 181, "basis": "playedLeader", "winner": "Red", "played": {"Red": 2, "Blue": 0},
               "awards": []}
        b = enriched(matchEnd=end)
        b["rounds"][1]["winner"] = "Red"
        rv.validate(b)
        end["winner"] = "Blue"
        with self.assertRaises(rv.Invalid):
            rv.validate(b)
        end.update(basis="surrenderAwards", winner="Red", played={"Red": 1, "Blue": 1},
                   awards=[{"t": 181, "index": 2, "team": "Red"}])
        b = enriched(matchEnd=end)
        rv.validate(b)
        for update in ({"index": 1}, {"t": 180}, {"team": "Blue"}, {"arbitrary": True}):
            broken = deepcopy(b)
            broken["review"]["matchEnd"]["awards"][0].update(update)
            with self.assertRaises(rv.Invalid):
                rv.validate(broken)
        for update in ({"winner": "Blue"}, {"awards": []}, {"played": {"Red": 2, "Blue": 0}}):
            broken = deepcopy(b)
            broken["review"]["matchEnd"].update(update)
            with self.assertRaises(rv.Invalid):
                rv.validate(broken)

    def test_spike_lifetime_and_clock_accounting(self):
        for change in ({"samples": 1}, {"unreadable": 4}, {"increases": 2}, {"terminal": "exploded"},
                       {"terminalAt": 29}, {"terminalAt": 69}, {"terminalAt": 110}, {"event": 0}):
            b = full()
            b["review"]["spikeClocks"][0].update(change)
            self.assertIn(("spikeClocks", "invalid"), rv.read_review(b).warnings)
        for key in ("terminal", "terminalAt"):
            b = full()
            del b["review"]["spikeClocks"][0][key]
            with self.assertRaisesRegex(rv.Invalid, "spikeClocks"):
                rv.validate(b)
        b = full()
        b["events"].insert(2, {"t": 31, "kind": "plant"})
        self.assertIn(("spikeClocks", "invalid"), rv.read_review(b).warnings)


class ProducerTests(TempDirTestCase):
    def setUp(self):
        self.b = full()
        self.core = core()
        self.main_only = control(self.b)

    def test_extra_core_event_is_rejected_even_if_every_link_is_adjusted(self):
        for b in (self.core, self.b):
            b["events"].insert(1, {"t": 5, "kind": "cells"})
        self.b["review"]["spikeClocks"][0]["event"] += 1
        self.b["review"]["activeEffects"][1]["event"] += 1
        with self.assertRaisesRegex(rv.Invalid, "main"):
            rv.check_producer(self.b, self.core, self.main_only)
        self.main_only = control(self.b)
        rv.check_producer(self.b, self.core, self.main_only)
        self.b["events"][0]["p"] = self.core["events"][0]["p"] = 2
        del self.b["review"]["wallPaths"][0]["p"]
        del self.main_only["review"]["wallPaths"][0]["p"]
        with self.assertRaisesRegex(rv.Invalid, "main"):
            rv.check_producer(self.b, self.core, self.main_only)

    def test_ambiguous_identical_core_reference_is_rejected(self):
        self.main_only["events"].insert(0, self.main_only["events"][0])
        self.main_only["review"]["spikeClocks"][0]["event"] += 1
        self.main_only["review"]["activeEffects"][1]["event"] += 1
        with self.assertRaisesRegex(rv.Invalid, "main"):
            rv.check_producer(self.b, self.core, self.main_only)

    def test_an_extractor_status_does_not_excuse_a_geometry_difference(self):
        for b in (self.core, self.b, self.main_only):
            b["events"].append({"t": 122, "kind": "ground", "at": [1, 2, 3]})
        for b in (self.b, self.main_only):
            b["review"]["skillLineage"].append({"t": 122, "event": 4, "owner": 1})
            b["provenance"]["counts"]["skillLineage"] += 1
        for b in (self.core, self.b):
            b["provenance"]["extractors"] = {"patch_geometry": {"status": "ok"}}
            b["events"][-1]["radius"] = 10
        with self.assertRaisesRegex(rv.Invalid, "main"):
            rv.check_producer(self.b, self.core, self.main_only)
        self.main_only["provenance"]["extractors"] = {"patch_geometry": {"status": "requires checkpoints"}}
        with self.assertRaisesRegex(rv.Invalid, "main"):
            rv.check_producer(self.b, self.core, self.main_only)
        self.main_only["events"][-1]["radius"] = 10
        rv.check_producer(self.b, self.core, self.main_only)
        self.b["events"][-1]["radius"] = 12
        with self.assertRaisesRegex(rv.Invalid, "changed_core"):
            rv.check_producer(self.b, self.core, self.main_only)
        self.core["events"][-1]["radius"] = 12
        self.main_only["events"][-1]["radius"] = 12
        for update in ({"at": [1, 2, 4]}, {"radius": 13}, {"t": 121}, {"kind": "smoke"}):
            main = deepcopy(self.main_only)
            main["events"][-1].update(update)
            with self.assertRaises(rv.Invalid):
                rv.check_producer(self.b, self.core, main)

    def test_exact_core_and_provenance_preservation(self):
        for mutate in (
            lambda c: c["provenance"].pop("sampleHz"),
            lambda c: c["provenance"]["counts"].update(unknown=0),
            lambda c: c["provenance"]["diagnostics"].update(review_other=1),
            lambda c: c["tracks"][0]["samples"].__setitem__(3, 0),
            lambda c: c["tracks"][0].pop("gaps"),
            lambda c: c["events"].append({"t": 180, "kind": "kill"}),
            lambda c: c["states"][0].update(ult=2),
            lambda c: c["rounds"][0].update(sourceNumber=1),
        ):
            before = deepcopy(self.core)
            mutate(before)
            with self.subTest(mutate=mutate), self.assertRaisesRegex(rv.Invalid, "changed_core"):
                rv.check_producer(self.b, before, self.main_only)

    def test_same_counts_do_not_establish_main_only_provenance(self):
        for mutate in (
            lambda c: c["provenance"]["manifest"]["quality"].update(checkpoints_enabled=True),
            lambda c: c["provenance"]["manifest"]["quality"].update(checkpoints_enabled=0),
            lambda c: c["provenance"]["manifest"]["quality"].update(checkpoints={"checkpoint_field_rows": 1}),
            lambda c: c["provenance"].update(tables={"checkpoint_fields": 2}),
            lambda c: c["provenance"].update(redacted=False),
            lambda c: c["provenance"].update(build="other"),
            lambda c: c["provenance"]["layers"].update(votes="partial"),
            lambda c: c["review"]["timerPauses"][0].update(paused=True),
            lambda c: c["review"]["orbPickups"][0].update(at=[0, 0, 0.0]),
        ):
            before = deepcopy(self.main_only)
            mutate(before)
            with self.subTest(mutate=mutate), self.assertRaises(rv.Invalid):
                rv.check_producer(self.b, self.core, before)

    def test_redaction_requires_anonymous_labels_even_when_all_inputs_agree(self):
        for patch in ({"label": "opaque"}, {"label": "Player 2"}, {"extra": "opaque"}):
            sources = deepcopy((self.b, self.core, self.main_only))
            for doc in sources:
                doc["players"][0].update(patch)
            with self.subTest(change=patch), self.assertRaisesRegex(rv.Invalid, "redaction"):
                rv.check_producer(*sources)
        with self.assertRaisesRegex(rv.Invalid, "main"):
            rv.check_producer(self.main_only, control(self.core), self.main_only)

    def exports(self):
        import pyarrow as pa
        import pyarrow.parquet as pq

        full, main = self.tmp(), self.tmp()
        for directory in (full, main):
            manifest = {"replay_build": "sample", "duration_ms": 1000, "elapsed_ms": int(directory == full),
                        "quality": {"checkpoints_enabled": directory == full}}
            if directory == full:
                manifest["quality"]["checkpoints"] = {"checkpoint_field_rows": 1}
            (directory / "manifest.json").write_text(json.dumps(manifest), encoding="ascii")
            for table in rv._MAIN_TABLES:
                pq.write_table(pa.table({"main": [1]}), directory / f"{table}.parquet")
        for name in rv._SAVED_TABLES:
            pq.write_table(pa.table({"saved": [11]}), full / f"checkpoint_{name}.parquet")
        for name, columns in rv._LAYOUTS.items():
            pq.write_table(pa.table({c: [1] for c in columns.split()}), full / f"checkpoint_{name}.parquet")
        return full, main

    def test_layout_control_has_no_saved_actors_fields_blocks_or_object_rows(self):
        folder, main = self.exports()
        work = self.tmp()
        calls = []

        def pack(path, *, tools, review):
            calls.append((path == folder, review))
            self.assertTrue((tools / "review_v1_contract.py").is_file())
            if path == folder:
                return self.b if review else self.core
            self.assertEqual(path.parent, work)
            self.assertEqual(rv.load(path / "manifest.json"), rv.load(main / "manifest.json"))
            for table in rv._MAIN_TABLES:
                file = path / f"{table}.parquet"
                self.assertFalse(file.samefile(main / file.name))
                self.assertEqual(read_parquet(file).num_rows, 1)
            for table in rv._SAVED_TABLES:
                file = f"checkpoint_{table}.parquet"
                self.assertEqual(read_parquet(path / file).num_rows, 0)
                self.assertEqual(read_parquet(folder / file).num_rows, 1)
            for table in rv._LAYOUTS:
                self.assertEqual(read_parquet(path / f"checkpoint_{table}.parquet").num_rows, 1)
            return self.main_only

        result = rv.check_exports(folder, main, pack=pack, scratch=work, check_round_trip=True)
        self.assertEqual(result.review, self.b["review"])
        self.assertEqual(calls, [(True, True), (True, False), (False, True)])
        self.assertEqual(list(work.iterdir()), [])
        with self.assertRaisesRegex(rv.Invalid, "^bridge$"):
            rv.check_exports(folder, main, pack=lambda *a, **kw: 1 / 0, scratch=work)
        self.assertEqual(list(work.iterdir()), [])

    def test_bridge_native_objects_are_checked_as_exported_json(self):
        folder, main = self.exports()

        def pack(path, *, tools, review):
            b = deepcopy((self.b if review else self.core) if path == folder else self.main_only)
            b["provenance"]["diagnostics"] = Counter(b["provenance"]["diagnostics"])
            b["tracks"][0]["samples"] = tuple(b["tracks"][0]["samples"])
            return b

        checked = rv.check_exports(folder, main, pack=pack, check_round_trip=True)
        self.assertEqual(checked.review, self.b["review"])

    def test_missing_or_inconsistent_export_controls_refuse_before_packing(self):
        import pyarrow as pa
        import pyarrow.parquet as pq

        for change in ("longer", "shorter", "layout", "mixed", "manifest", "missing"):
            full, main = self.exports()
            if change == "layout":
                pq.write_table(pa.table({"saved": [1]}), full / "checkpoint_export_fields.parquet")
            elif change == "mixed":
                (main / "checkpoint_actors.parquet").touch()
            elif change == "missing":
                (full / "checkpoint_blocks.parquet").unlink()
            elif change == "manifest":
                path = main / "manifest.json"
                path.write_text(json.dumps(dict(rv.load(path), duration_ms=1001)), encoding="ascii")
            else:
                folder = main if change == "longer" else full
                with (folder / "actors.parquet").open("ab") as f:
                    f.write(b"extra")
            with self.subTest(change=change), self.assertRaisesRegex(rv.Invalid, "main|layout|control"):
                rv.check_exports(full, main, pack=lambda *a, **kw: self.fail("unexpected pack"))

    def test_extra_main_observation_from_snapshot_fails_even_with_valid_shape(self):
        self.b["review"]["ultUses"].append({"t": 200})
        self.b["provenance"]["counts"]["ultUses"] += 1
        rv.validate(self.b)
        with self.assertRaisesRegex(rv.Invalid, "main"):
            rv.check_producer(self.b, self.core, self.main_only)

    def test_cli_checks_gzip_by_magic_and_only_reports_counts(self):
        root = self.tmp()
        base, main, source = [root / label for label in ("base", "main", "sample")]
        base.write_text(json.dumps(self.core), encoding="utf8")
        main.write_text(json.dumps(self.main_only), encoding="utf8")
        source.write_bytes(gzip.compress(json.dumps(self.b).encode()))
        code, out, err = run_cli(rv.main, source, "--core", base, "--main-only", main, "--round-trip")
        self.assertEqual((code, err), (0, ""))
        report = json.loads(out)
        self.assertTrue(report["review"])
        self.assertEqual(report["samples"], 5)
        self.assertNotIn("Vandal", out)
        self.assertNotIn("sample", out.replace("samples", ""))

    def test_cli_quarantine_and_fixed_diagnostics(self):
        source = self.tmp() / "opaque.input"
        self.b["review"]["orbPickups"][0]["extra"] = "opaque"
        source.write_text(json.dumps(self.b), encoding="utf8")
        code, out, err = run_cli(rv.main, source, "--inspect")
        self.assertEqual((code, err), (0, ""))
        self.assertEqual(json.loads(out)["warnings"], [{"family": "orbPickups", "reason": "invalid"}])
        for path in (source, source.parent / "absent"):
            code, out, err = run_cli(rv.main, path)
            self.assertEqual((code, out), (1, ""))
            self.assertNotIn("opaque", err)
            self.assertNotIn(str(path), err)

    def test_bad_serializations_and_decompressed_limit(self):
        source = self.tmp() / "input"
        for raw in (b'{"k":1,"k":2}', b'{"k":NaN}', b'{"k":1e309}', b'{}\n{}', b'\xff',
                    gzip.compress(b"{}")[:-1], b"\x1f\x8bgarbage"):
            source.write_bytes(raw)
            with self.assertRaises(rv.Invalid):
                rv.load(source)
        with patch.object(rv, "MAX_BYTES", 32):
            for encode in (bytes, gzip.compress):
                source.write_bytes(encode(b" " * 31 + b"{}"))
                with self.assertRaisesRegex(rv.Invalid, "limit"):
                    rv.load(source)
        source.write_bytes(b'{"coordinate":-0}')
        self.assertEqual(math.copysign(1, rv.load(source)["coordinate"]), -1)

    def test_text_projection_only_returns_catalog_entries(self):
        bad = ("opaque", "kill", "Kill\x00", "Kill ", " SP1-K3 Inititated", "\u212aill",
               "SP1-K3 Initiated", "UnknownCeremony_C", None, False, ["Kill"], {"text": "Kill"})
        rewards = [*rv.REWARDS, *rv.CEREMONIES, *bad]
        ceremonies = [*rv.CEREMONIES, *rv.REWARDS, *bad]
        doc = {"private": "opaque", "rewards": [{"reward_name": r, "text": "opaque"} for r in rewards],
               "rounds": [{"ceremony": c, "raw": "opaque"} for c in ceremonies]}
        copy = deepcopy(doc)
        projected = rv.project_gameplay_text(doc)
        self.assertEqual(projected, {
            "reward_names": list(rv.REWARDS) + [None] * (len(rv.CEREMONIES) + len(bad)),
            "ceremonies": list(rv.CEREMONIES) + [None] * (len(rv.REWARDS) + len(bad)),
        })
        self.assertEqual(doc, copy)
        source = self.tmp() / "input"
        source.write_text(json.dumps(doc), encoding="utf8")
        status, out, err = run_cli(rv.main, source, "--gameplay-text")
        self.assertEqual((status, err), (0, ""))
        self.assertEqual(json.loads(out), projected)
        self.assertNotIn("opaque", out)
        for expected in (None, []):
            value = rv.project_gameplay_text({"rounds": [{}], "rewards": expected})
            self.assertEqual(value, {"ceremonies": [None], "reward_names": expected})


class GameplayEvidenceTests(TempDirTestCase):
    def test_a_lift_call_joins_only_the_exact_gun_close_without_custody(self):
        from dataclasses import replace
        import extract_item_custody as q
        from test_extract_item_custody import setup, call, put, finish, GUN

        book = setup("ground", collect=False)
        book.actors.add(38, dict(actor_net_guid=26, event="open", time_ms=1,
                                 packet_id=1, channel_index=26, class_path=q.PASSIVE))
        book.paths[26] = q.PASSIVE
        for i, key in enumerate((q.OWNER, q.SOURCE, q.CREATOR)):
            put(book, i + 16, 26, key, 4)
        put(book, 40, 20, q.ATTACH, 0)
        put(book, 42, 26, q.PULLED, 20)
        call(book, 60, 4)
        put(book, 68, 26, q.PULLED, 0)
        book.actors.add(40, dict(actor_net_guid=20, event="close", time_ms=6,
                                 packet_id=6, channel_index=20, class_path=GUN))
        h = finish(book)
        proof, = h.unconfirmed_evidence()
        self.assertEqual(proof.call.first.row, 60)
        self.assertIsNone(proof.relaunch)
        self.assertEqual(proof.lift_at_close.closed_ms, 6)
        self.assertFalse(h.receipts)
        self.assertFalse(list(h.held_at(14, 6)))
        lift, = h.lifts
        for changed in (replace(h, lifts=(lift, lift)),
                        replace(h, lifts=(replace(lift, item=lift.item._replace(opening=99)),)),
                        replace(h, lifts=(replace(lift, closed_ms=7),)),
                        replace(h, pickups=(proof.call._replace(last_row=64),))):
            self.assertIsNone(next(changed.unconfirmed_evidence()).lift_at_close)

    def test_native_candidates_preserve_damaged_and_nonadjacent_ordinals(self):
        import pyarrow as pa
        import pyarrow.parquet as pq
        import combat_evidence
        import extract_kill_ledger as ledger
        from test_extract_kill_ledger import make_export

        export = make_export(self.tmp() / "export")
        path = export / "events.parquet"
        start, death = read_parquet(path).to_pylist()
        other = dict(death, group="ignored", payload_tag=0, payload_name="other")
        broken = dict(death, group="other")
        pq.write_table(pa.Table.from_pylist([other, start, other, death, broken]), path)
        reader = SimpleNamespace(state_writes=ledger.player_state_rows(export / "fields.parquet"), complete=[])
        starts, deaths = combat_evidence._native(reader, export)
        self.assertEqual(starts, [(125, 3)])
        self.assertEqual(list(deaths), [3, 4])
        self.assertIsNone(deaths[3]["payload_issue"])
        self.assertIsNotNone(deaths[4]["payload_issue"])
        self.assertEqual(deaths[4]["victim_identity"]["status"], "unvalidated_payload")

    def test_a_game_wide_flag_cannot_assign_an_individual_gain(self):
        import ultimate_evidence as ult
        import ultimate_signals as signals
        from test_ultimate_evidence import observation, Position

        for amount, cost in ((7, 7), (2, 9)):
            for delay, row in ((0, 39), (0, 41), (63, 41), (-12032, 20)):
                step = observation(ms=20000, delta=amount)._replace(held=cost)
                flag = signals.AbilityRule(Position(row, step.time_ms + delay, 30, 4), True)
                pattern = ult._additional_pattern(step, 4, None, cost, [], [], [], [])
                self.assertEqual(pattern, "BalanceFill")
                self.assertIsNone(ult._additional_pattern(step, 4, None, cost + 1, [], [], [], []))
                candidate = SimpleNamespace(observation=step, conditional=step.conditional, grant_pattern=pattern)
                self.assertEqual(flag.before(candidate), delay <= 0 and row < step.first_row)
                self.assertEqual(ult.gate(step, [], [], []), (None, None))
                h = SimpleNamespace(steps=(candidate,), ability_rules=(flag,))
                h.changes = lambda **kwargs: ult.History.changes(h, **kwargs)
                self.assertEqual(list(ult.History.unattributed_grants(h)), [candidate])

    def test_prior_death_without_reciprocal_possession_does_not_prove_return(self):
        import ultimate_evidence as ult
        from test_ultimate_evidence import observation, Position, Life, Marker, Return

        o = observation()
        reset = Life(6, Position(34, 200, 28, 12), 35, 10, None)
        marker = Marker(6, "respawn", Position(36, 200, 29, 10), 2, 1)
        opened = {"round": 1, "time_ms": 200}
        body = Return(6, Position(20, 100, 20, 14), Position(32, 200, 28, 10), 16)
        for possession, expected in ((None, None), (body, "ReturnBuy"),
                                     (body._replace(body=body.body._replace(actor=12)), None)):
            self.assertEqual(ult._grant(o, None, 3, opened, None, [marker], possession, [reset], True, []),
                             expected)
        self.assertEqual(ult._additional_pattern(o, 3, opened, 8, [marker], [reset], [], []), "Respawn")
        for wrong in (marker._replace(previous=None), marker._replace(value=3),
                      marker._replace(at=marker.at._replace(actor=8))):
            self.assertIsNone(ult._additional_pattern(o, 3, opened, 8, [wrong], [reset], [], []))
        self.assertEqual(ult.gate(o, [], [], [marker]), (None, None))

    def test_relaunch_and_pull_never_borrow_a_recipient_slot(self):
        import extract_item_custody as q
        from test_extract_item_custody import setup, call, put, finish, slot

        for variant in ("missing", "other", "later"):
            book = setup("pull")
            book.contents.pop((4, 104))
            if variant == "other":
                slot(book, 67, 4, 32)
            elif variant == "later":
                # A different item took this slot first. A future echo cannot repair it.
                slot(book, 67, 4, 32)
                slot(book, 77, 4, 20)
            h = finish(book)
            self.assertEqual([p.first.row for p in h.unconfirmed()], [60])
            self.assertFalse(h.receipts)
            self.assertIsNone(h.receipt_for_lift(h.lifts[0]))
            self.assertIsNone(next(h.unconfirmed_evidence()).lift_at_close)
        book = setup("reland")
        call(book, 40, 4)
        put(book, 47, 20, q.RESTRICT, 4)
        put(book, 56, 30, "LastOwner", 4)
        h = finish(book)
        self.assertEqual([p.first.row for p in h.unconfirmed()], [40])
        self.assertEqual([r.pickup.first.row for r in h.receipts], [60])
        self.assertEqual([bool(list(h.held_at(14, t))) for t in (3, 4, 5, 6)], [False, False, False, True])
        proof, = h.unconfirmed_evidence()
        self.assertEqual(proof.relaunch.after, "flight")
        self.assertEqual(proof.call.first.row, 40)
        self.assertIsNone(proof.lift_at_close)
