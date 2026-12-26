"""Guards for the per-build entry survival report.

Each test builds the declarations for one class -- declared, field-missing,
not observed, moved -- and asserts the category as well as the exit code: a
vanished group exits 0 too, so an exit code alone would pass with the move
detection deleted.
"""
import json
import re
import unittest
from pathlib import Path
from unittest import mock

from support import TempDirTestCase, dictionary_columns, read_parquet, run_cli
import check_entry_survival as guard

REFS = ["Owner", "Instigator", "AttachParent", "Controller"]
BOOL = guard.normalize_type("FieldType::Bool")
GUID = guard.normalize_type("FieldType::ObjectNetGuid")
SKIP = guard.normalize_type("FieldType::Skip")

OLD = "/Game/Characters/Spy/S0/Ability_E/GameObject_Spy_E_Wire.GameObject_Spy_E_Wire_C"
NEW = "/Game/Characters/Spy/S0/Ability_4/GameObject_Spy_4_Wire.GameObject_Spy_4_Wire_C"
STATE = "/Script/ShooterGame.SomeStateComponent"
BOMB = "/Game/GameModes/Bomb/BombGameState.BombGameState_C"
ECONOMY = ("TeamEconomy", 338800366, 52)  # a committed table entry, so a run can judge it


def table(group, name, ftype=BOOL):
    return guard.Entry("table", group, name, ftype=ftype)


def catalog(*entries, aliases=()):
    return guard.Catalog(list(entries), list(aliases), REFS)


def replay(build, decl):
    """`decl`: {group: [(name, checksum, handle), ...]}."""
    groups = frozenset(decl)
    fields = frozenset((g, n, c, h) for g, fs in decl.items() for (n, c, h) in fs)
    return guard.Replay("synthetic", f"++Ares-Core+release-{build}", groups, fields)


def many(build, count, decl):
    return [replay(build, decl) for _ in range(count)]


def judge(replays, cat):
    overlay = guard.Overlay(cat)
    tally = guard.tally(replays, cat, overlay)
    return tally, guard.judge(tally, cat, overlay)


def empty_expected(directory) -> Path:
    path = directory / "empty.json"
    path.write_text(json.dumps({"expected": []}), encoding="utf-8")
    return path


def run(replays, cat, expected=()):
    return run_cli(lambda _: guard.run(replays, cat, list(expected), guard.LoadStats()))


def repo_catalog():
    """Parse the same repository tables once for repeated CLI calls within one test."""
    catalog = guard.load_catalog(guard.Sources.from_repo())
    return mock.patch.object(guard, "load_catalog", return_value=catalog)


def categories(judgement):
    return sorted((guard.short(f.build), f.entry.key, f.category, f.evidenced)
                  for f in judgement.findings)


class ClassificationTests(unittest.TestCase):
    """One scenario per class, 20 replays a build: well past `MIN_CONTEXT`."""

    def test_declared_in_both_builds_survives(self):
        cat = catalog(table(STATE, "bArmed"))
        reps = (many("13.01", 20, {STATE: [("bArmed", 11, 3)]})
                + many("13.02", 20, {STATE: [("bArmed", 11, 3)]}))
        tally, judgement = judge(reps, cat)
        self.assertEqual(judgement.findings, [])
        self.assertEqual(judgement.per_build["++Ares-Core+release-13.02"]["survived"], 1)
        self.assertEqual(run(reps, cat)[0], 0)

    def test_field_missing_with_evidence_fails(self):
        cat = catalog(table(STATE, "bArmed"))
        reps = (many("13.01", 20, {STATE: [("bArmed", 11, 3), ("Other", 12, 4)]})
                + many("13.02", 20, {STATE: [("Other", 12, 4), ("bArmedV2", 13, 5)]}))
        _, judgement = judge(reps, cat)
        self.assertEqual(categories(judgement),
                         [("13.02", f"table|{STATE}|bArmed", "field-missing", True)])
        self.assertEqual(judgement.findings[0].new_fields, ["bArmedV2"])
        code, out, err = run(reps, cat)
        self.assertEqual(code, 1)
        self.assertIn("FAILED", err)
        self.assertIn("20/20 group replays -> 0/20", out)

    def test_a_group_nobody_declared_is_not_a_finding(self):
        """The class was not used: no successor, so it is `vanished`, which
        never fails -- even with evidence that it is not sampling."""
        cat = catalog(table(OLD, "Deployed"))
        reps = (many("13.01", 20, {OLD: [("Deployed", 21, 17)], STATE: [("X", 1, 1)]})
                + many("13.02", 20, {STATE: [("X", 1, 1)]}))
        _, judgement = judge(reps, cat)
        self.assertEqual(categories(judgement),
                         [("13.02", f"table|{OLD}|Deployed", "vanished", True)])
        code, _, err = run(reps, cat)
        self.assertEqual(code, 0, err)

    def test_a_move_to_a_one_token_different_class_is_caught(self):
        """Cypher's tripwire: `_E_` became `_4_` in the path and in the class
        name, and the old `table.rs` key stopped matching."""
        cat = catalog(table(OLD, "Deployed"))
        reps = (many("13.01", 20, {OLD: [("Deployed", 21, 17)]})
                + many("13.02", 20, {NEW: [("Deployed", 21, 17)]}))
        _, judgement = judge(reps, cat)
        self.assertEqual(categories(judgement),
                         [("13.02", f"table|{OLD}|Deployed", "moved", True)])
        f = judgement.findings[0]
        self.assertEqual(f.successors[0].group, NEW)
        self.assertIn("one short token", f.successors[0].rule)
        self.assertEqual(f.coverage, "lost")
        code, out, err = run(reps, cat)
        self.assertEqual(code, 1)
        self.assertIn(NEW, out)
        self.assertIn("FAILED", err)

    def test_a_rare_shared_field_nominates_a_renamed_successor(self):
        renamed = "/Game/Characters/Spy/S0/Ability_4/Snare_Spy.Snare_Spy_C"
        cat = catalog(table(OLD, "Deployed"))
        reps = (many("13.01", 20, {OLD: [("Deployed", 21, 17)]})
                + many("13.02", 20, {renamed: [("Deployed", 21, 17)]}))
        _, judgement = judge(reps, cat)
        self.assertEqual(categories(judgement),
                         [("13.02", f"table|{OLD}|Deployed", "moved", True)])
        self.assertIn("rare", judgement.findings[0].successors[0].rule)

    def test_rarity_counts_groups_across_the_window_once_per_pair(self):
        pair = [("Owner", 99, 11), ("Owner", 99, 12)]
        cat = catalog(table(OLD, "Owner", GUID))
        for last, category in (("second", "moved"), ("third", "vanished")):
            with self.subTest(last=last):
                reps = [replay("13.01", {OLD: pair, "first": pair, "second": pair}),
                        replay("13.02", {OLD: pair, last: pair}),
                        replay("13.03", {"unrelated": pair})]
                _, judgement = judge(reps, cat)
                self.assertEqual([f.category for f in judgement.findings], [category])

    def test_a_generic_field_does_not_nominate_a_successor(self):
        """`Owner` sits on hundreds of groups; a new class declaring it is not
        a successor of every class that stopped being used."""
        others = {f"/Game/Other{i}.Other{i}_C": [("Owner", 99, 11)] for i in range(4)}
        unrelated = "/Game/Characters/Nova/Ability_Nova_Q_Beam.Ability_Nova_Q_Beam_C"
        cat = catalog(table(OLD, "Owner", GUID))
        reps = (many("13.01", 20, {OLD: [("Owner", 99, 11)], **others})
                + many("13.02", 20, {unrelated: [("Owner", 99, 11)], **others}))
        _, judgement = judge(reps, cat)
        self.assertEqual(categories(judgement),
                         [("13.02", f"table|{OLD}|Owner", "vanished", True)])

    def test_a_class_differing_in_a_whole_word_is_not_a_successor(self):
        """13.01 introduced `Ability_Gumshoe_E_Camera` beside the vanished
        `Ability_Gumshoe_E_TripWire`: one token apart, but a different word,
        and a different ability. Only a short token (a slot, an index) may
        differ."""
        old = "/Game/Characters/Spy/S0/Ability_E/Ability_Spy_E_Wire.Ability_Spy_E_Wire_C"
        other = "/Game/Characters/Spy/S0/Ability_E/Ability_Spy_E_Camera.Ability_Spy_E_Camera_C"
        others = {f"/Game/Other{i}.Other{i}_C": [("Owner", 99, 11)] for i in range(4)}
        cat = catalog(table(old, "Owner", GUID))
        reps = (many("13.01", 20, {old: [("Owner", 99, 11)], **others})
                + many("13.02", 20, {other: [("Owner", 99, 11)], **others}))
        _, judgement = judge(reps, cat)
        self.assertEqual(categories(judgement),
                         [("13.02", f"table|{old}|Owner", "vanished", True)])

    def test_a_move_the_successor_still_types_is_covered(self):
        """`Owner` resolves by name on any group: nothing turned raw."""
        cat = catalog(table(OLD, "Owner", GUID))
        reps = (many("13.01", 20, {OLD: [("Owner", 99, 11)]})
                + many("13.02", 20, {NEW: [("Owner", 99, 11)]}))
        _, judgement = judge(reps, cat)
        f = judgement.findings[0]
        self.assertEqual((f.category, f.coverage), ("moved", "covered"))
        self.assertIn("engine", f.coverage_detail)
        self.assertEqual(run(reps, cat)[0], 0)

    def test_an_untyped_entry_moving_to_an_untyped_successor_is_covered(self):
        cat = catalog(table(OLD, "CosmeticRandomSeed", SKIP))
        reps = (many("13.01", 20, {OLD: [("CosmeticRandomSeed", 5, 9)]})
                + many("13.02", 20, {NEW: [("CosmeticRandomSeed", 5, 9)]}))
        _, judgement = judge(reps, cat)
        self.assertEqual(judgement.findings[0].coverage, "covered")

    def test_a_successor_that_retypes_the_field_is_lost(self):
        """The checksum learned elsewhere says Float; the entry said Bool."""
        learned = guard.Entry("checksum", checksum=21,
                              ftype=guard.normalize_type("FieldType::Float"))
        cat = catalog(table(OLD, "Deployed"), learned)
        reps = (many("13.01", 20, {OLD: [("Deployed", 21, 17)]})
                + many("13.02", 20, {NEW: [("Deployed", 21, 17)]}))
        _, judgement = judge(reps, cat)
        moved = [f for f in judgement.findings if f.entry.kind == "table"]
        self.assertEqual(moved[0].coverage, "lost")
        self.assertIn("Float", moved[0].coverage_detail)


class SamplingTests(unittest.TestCase):
    def test_every_replay_to_none_of_three_does_not_fail(self):
        """30 of 30 -> 0 of 3 is p = 1/5456, under ALPHA on its own; only
        `MIN_CONTEXT` keeps a three-replay legacy build from failing."""
        cat = catalog(table(STATE, "bArmed"))
        reps = (many("12.08", 30, {STATE: [("bArmed", 11, 3)]})
                + many("12.09", 3, {STATE: [("Other", 12, 4)]})
                + many("12.10", 12, {STATE: [("bArmed", 11, 3)]}))  # judgeable, loses nothing
        _, judgement = judge(reps, cat)
        self.assertEqual(categories(judgement),
                         [("12.09", f"table|{STATE}|bArmed", "field-missing", False)])
        self.assertLess(judgement.findings[0].p, guard.ALPHA)
        self.assertEqual(run(reps, cat)[0], 0)

    def test_a_move_seen_in_three_replays_is_weak(self):
        cat = catalog(table(OLD, "Deployed"))
        reps = (many("12.08", 30, {OLD: [("Deployed", 21, 17)]})
                + many("12.09", 3, {NEW: [("Deployed", 21, 17)]})
                + many("12.10", 12, {OLD: [("Deployed", 21, 17)]}))  # judgeable, loses nothing
        _, judgement = judge(reps, cat)
        self.assertEqual(categories(judgement),
                         [("12.09", f"table|{OLD}|Deployed", "moved", False)])
        self.assertEqual(run(reps, cat)[0], 0)

    def test_a_rare_field_absent_from_a_large_build_is_weak(self):
        """3 of 120 -> 0 of 100 is p = 0.16: the field was just not replicated."""
        cat = catalog(table(STATE, "bArmed"))
        reps = (many("13.01", 3, {STATE: [("bArmed", 11, 3)]})
                + many("13.01", 117, {STATE: [("Other", 12, 4)]})
                + many("13.02", 100, {STATE: [("Other", 12, 4)]}))
        _, judgement = judge(reps, cat)
        self.assertFalse(judgement.findings[0].evidenced)
        self.assertGreater(judgement.findings[0].p, guard.ALPHA)

    def test_the_reference_window_grows_back_to_thirty_replays(self):
        builds = [f"++Ares-Core+release-12.0{i}" for i in range(6)]
        replays = dict(zip(builds, [3, 10, 20, 1, 1, 200]))
        # 1 + 1 + 20 = 22, then 12.01 brings it to 32: 12.00 stays out.
        self.assertEqual(guard.reference_window(builds, replays, 5), builds[4:0:-1])
        self.assertEqual(guard.reference_window(builds, replays, 1), [builds[0]])

    def test_a_run_with_no_judgeable_build_has_nothing_to_judge(self):
        cat = catalog(table(STATE, "bArmed"))
        reps = many("13.01", 1, {STATE: [("bArmed", 11, 3)]}) + many("13.02", 1, {STATE: [("X", 1, 1)]})
        code, out, err = run(reps, cat)
        self.assertEqual(code, 2, out + err)
        self.assertIn("judgeable builds (>= 10 replays, after the first): 0", out)
        self.assertIn("nothing to judge", err)
        reps = (many("13.01", 20, {STATE: [("bArmed", 11, 3)]})
                + many("13.02", 20, {STATE: [("bArmed", 11, 3)]}))
        code, out, err = run(reps, cat)
        self.assertEqual(code, 0, err)
        self.assertIn("judgeable builds (>= 10 replays, after the first): 1", out)

    def test_judgeable_builds_that_judge_no_entry_have_nothing_to_judge(self):
        cat = catalog(table(STATE, "bArmed"))
        reps = many("13.01", 20, {STATE: []}) + many("13.02", 20, {STATE: []})
        code, out, err = run(reps, cat)
        self.assertEqual(code, 2, out + err)
        self.assertIn("no (entry, build) pair was judged", err)

    def test_p_absent_is_the_hypergeometric_miss_probability(self):
        self.assertEqual(guard.p_absent(6, 3, 3), 1 / 20)
        self.assertEqual(guard.p_absent(10, 0, 5), 1.0)
        self.assertEqual(guard.p_absent(10, 6, 5), 0.0)


class ExpectedListTests(TempDirTestCase):
    ITEM = {"entry": f"table|{STATE}|bArmed", "build": "13.02", "finding": "field-missing",
            "reason": "renamed to bArmedV2 in 13.02", "evidence": "20/20 -> 0/20"}

    def scenario(self):
        cat = catalog(table(STATE, "bArmed"))
        reps = (many("13.01", 20, {STATE: [("bArmed", 11, 3)]})
                + many("13.02", 20, {STATE: [("bArmedV2", 13, 5)]}))
        return reps, cat

    def test_a_listed_finding_does_not_fail(self):
        code, out, err = run(*self.scenario(), expected=[dict(self.ITEM)])
        self.assertEqual(code, 0, err)
        self.assertIn("expected", out)
        self.assertIn("renamed to bArmedV2", out)

    def test_a_listed_item_matching_nothing_is_stale(self):
        cat = catalog(table(STATE, "bArmed"))
        reps = (many("13.01", 20, {STATE: [("bArmed", 11, 3)]})
                + many("13.02", 20, {STATE: [("bArmed", 11, 3)]}))
        code, _, err = run(reps, cat, expected=[dict(self.ITEM)])
        self.assertEqual(code, 1)
        self.assertIn("STALE", err)

    def test_an_item_that_cannot_be_judged_is_not_applicable_not_stale(self):
        """Absent build, or fewer replays than `MIN_CONTEXT`: nothing could match."""
        cat = catalog(table(STATE, "bArmed"))
        reps = (many("13.01", 20, {STATE: [("bArmed", 11, 3)]})
                + many("13.02", 20, {STATE: [("bArmed", 11, 3)]})
                + many("13.03", 3, {STATE: [("Other", 12, 4)]}))
        for build in ("14.00", "13.03", "13.01"):  # absent, too small, no reference window
            with self.subTest(build=build):
                code, out, err = run(reps, cat, expected=[dict(self.ITEM, build=build)])
                self.assertEqual(code, 0, err)
                self.assertIn("matched 0, stale 0, not applicable 1", out)
        code, out, err = run(reps, cat, expected=[dict(self.ITEM)])
        self.assertEqual(code, 1, out)
        self.assertIn("matched 0, stale 1, not applicable 0", out)
        code, out, err = run(*self.scenario(), expected=[dict(self.ITEM)])
        self.assertIn("matched 1, stale 0, not applicable 0", out)

    def test_items_of_another_region_are_filtered_and_counted(self):
        cat = catalog(table(STATE, "bArmed"))
        reps = (many("china-13.01", 20, {STATE: [("bArmed", 11, 3)]})
                + many("china-13.02", 20, {STATE: [("bArmed", 11, 3)]}))
        items = [dict(self.ITEM), dict(self.ITEM, build="china-14.00")]
        code, out, err = run_cli(lambda _: guard.run(reps, cat, items, guard.LoadStats(region="china")))
        self.assertEqual(code, 0, err)
        self.assertIn("expected list: 1 item(s): matched 0, stale 0, not applicable 1; "
                      "1 of another region filtered", out)

    def test_mistyped_release_cannot_disappear_as_not_applicable(self):
        path = self.tmp() / "expected.json"
        for build in ("13", "13.2", "13.02 ", "013.02", "cn-13.02", "release-13.02"):
            with self.subTest(build=build):
                path.write_text(json.dumps({"expected": [dict(self.ITEM, build=build)]}), encoding="utf-8")
                with self.assertRaisesRegex(ValueError, "build"):
                    guard.load_expected(path)

    def test_an_item_without_a_reason_is_refused(self):
        tmp = self.tmp()
        path = tmp / "expected.json"
        item = dict(self.ITEM, reason=" ")
        path.write_text(json.dumps({"expected": [item]}), encoding="utf-8")
        with self.assertRaises(ValueError):
            guard.load_expected(path)

    def test_wrong_types_in_the_expected_list_are_refused(self):
        path = self.tmp() / "expected.json"
        cases = [([], "no `expected` list"), (None, "no `expected` list")]
        for key in ("entry", "build"):
            for value in (None, True, 7, ["x"]):
                cases.append(({"expected": [{**self.ITEM, key: value}]}, f"has no {key}"))
        for payload, message in cases:
            with self.subTest(payload=payload):
                path.write_text(json.dumps(payload), encoding="utf-8", newline="\n")
                with self.assertRaisesRegex(ValueError, message):
                    guard.load_expected(path)
        code, _, err = run_cli(guard.main, "--expected", path)
        self.assertEqual(code, 1)
        self.assertIn("FAILED: expected list:", err)

    def test_every_committed_item_names_a_real_entry(self):
        """An item whose entry the tables no longer hold can never match, so
        it would read STALE on every corpus rather than say why."""
        keys = {e.key for e in guard.load_catalog(guard.Sources.from_repo()).entries}
        for item in guard.load_expected(guard.EXPECTED_JSON):
            with self.subTest(entry=item["entry"]):
                self.assertIn(item["entry"], keys)
                self.assertRegex(item["build"], r"\A\d+\.\d\d\Z")


class ReportTests(unittest.TestCase):
    def test_zeros_are_printed(self):
        """A clean run still prints every counter: a line that appears only
        when non-zero cannot tell "nothing wrong" from "never ran"."""
        cat = catalog(table(STATE, "bArmed"))
        reps = (many("13.01", 20, {STATE: [("bArmed", 11, 3)]})
                + many("13.02", 20, {STATE: [("bArmed", 11, 3)]}))
        code, out, _ = run(reps, cat)
        self.assertEqual(code, 0)
        transitions = out.split("against the reference window", 1)[1]
        line = next(x for x in transitions.splitlines() if x.startswith("13.02"))
        self.assertRegex(line, r"\b0/0\s")
        self.assertRegex(line, r"\b0/0/0\b")
        self.assertIn("structural findings (field-missing with evidence): 0", out)
        self.assertIn("moves with evidence: 0 group(s)", out)
        self.assertIn("never declared in any build of the input: 0 table", out)
        self.assertIn("0 field row(s) joining no group", out)
        self.assertIn("field(s) (0 without a name or checksum)", out)
        self.assertIn("OK:", out)

    def test_a_wildcard_route_whose_checksum_changed_is_missing_not_vanished(self):
        """Its context is the groups that carried the pair, not the pair itself,
        or losing the declaration would also lose the evidence."""
        route = guard.Entry("route", "*", "FocusProjectiles", 11)
        reps = (many("13.01", 20, {STATE: [("FocusProjectiles", 11, 3)]})
                + many("13.02", 20, {STATE: [("FocusProjectiles", 12, 3)]}))
        _, judgement = judge(reps, catalog(route))
        self.assertEqual(categories(judgement), [("13.02", route.key, "field-missing", True)])
        self.assertEqual(run(reps, catalog(route))[0], 1)

    def test_checksum_and_group_only_contexts_count_every_replay(self):
        """Checksum contexts come from groups carried anywhere in the input,
        while remap and alias contexts are per replay."""
        remap = "/Game/RemapTarget.Target_ClassNetCache"
        alias = "/Game/Old.Old_C"
        cat = catalog(
            guard.Entry("checksum", checksum=11, ftype=BOOL),
            guard.Entry("remap", remap),
            guard.Entry("alias", alias))
        reps = (many("13.01", 20, {STATE: [("Deployed", 11, 3)]})
                + many("13.02", 20, {STATE: [("Other", 12, 4)]}))
        _, judgement = judge(iter(reps), cat)
        self.assertEqual(categories(judgement),
                         [("13.02", "checksum|11", "field-missing", True)])
        code, out, _ = run_cli(lambda _: guard.run(
            reps, cat, [], guard.LoadStats(), show=r"checksum\|11|remap|alias"))
        self.assertEqual(code, 1)
        self.assertIn("checksum 11\n    20/20 0/20", out)
        self.assertIn(f"remap {remap}\n    0/20 0/20", out)
        self.assertIn(f"alias {alias}\n    0/20 0/20", out)

    def test_pass_and_fail_do_not_look_alike(self):
        cat = catalog(table(STATE, "bArmed"))
        good = (many("13.01", 20, {STATE: [("bArmed", 11, 3)]})
                + many("13.02", 20, {STATE: [("bArmed", 11, 3)]}))
        bad = (many("13.01", 20, {STATE: [("bArmed", 11, 3)]})
               + many("13.02", 20, {STATE: [("Other", 12, 4)]}))
        _, good_out, good_err = run(good, cat)
        _, bad_out, bad_err = run(bad, cat)
        self.assertNotIn("FAILED", good_out + good_err)
        self.assertNotIn("OK:", bad_out + bad_err)

    def test_one_build_judges_nothing_and_says_so(self):
        cat = catalog(table(STATE, "bArmed"))
        code, _, err = run(many("13.01", 20, {STATE: [("bArmed", 11, 3)]}), cat)
        self.assertEqual(code, 2)
        self.assertIn("nothing was judged", err)

    def test_a_build_without_a_version_cannot_be_ordered(self):
        cat = catalog(table(STATE, "bArmed"))
        reps = [guard.Replay("x", "++Ares-Core+dev", frozenset(), frozenset())]
        with self.assertRaises(guard.InputError):
            judge(reps, cat)


class ResolutionTests(unittest.TestCase):
    """The mirror of `resolve_entry` in overlay.rs, step by step."""

    def setUp(self):
        self.cat = catalog(
            table(STATE, "bIsQueued"), table(STATE, "Location",
                                             guard.normalize_type("FieldType::VectorDouble")),
            guard.Entry("handle", STATE, "Location", handle=26),
            table("/Game/Bomb.Bomb_C", "Wins", guard.normalize_type("FieldType::Int32")),
            guard.Entry("scoped", "/Game/Swift.Swift_C", "B", 7, ftype=BOOL),
            aliases=[("/Game/Swift.Swift_C", "/Game/Bomb.Bomb_C")])
        self.overlay = guard.Overlay(self.cat)

    def test_tally_resolves_repeated_fields_once_per_catalog_without_losing_conflicts(self):
        reps = many("13.01", 20, {STATE: [("Somewhere", 7, 26), ("248", 8, 26)]})
        cat = catalog(table(STATE, "bArmed"), guard.Entry("handle", STATE, "bArmed", handle=26, ftype=BOOL))
        overlay = guard.Overlay(cat)
        with mock.patch.object(overlay, "resolve", wraps=overlay.resolve) as resolve:
            tally = guard.tally(reps, cat, overlay)
        self.assertEqual(resolve.call_count, 2)
        entry = cat.entries[1]
        self.assertEqual(tally.conflicts[entry][reps[0].build], 20)
        self.assertEqual(tally.hits[entry][reps[0].build], 20)
        self.assertEqual(tally.identities[entry][reps[0].build], {("248", 8)})
        other = catalog(table(STATE, "Somewhere"))
        self.assertEqual(judge(reps, other)[0].hits[other.entries[0]][reps[0].build], 20)

    def test_the_b_prefixed_spelling_reaches_the_entry(self):
        r = self.overlay.resolve(STATE, "IsQueued", 1, 2)
        self.assertEqual(r.entry.name, "bIsQueued")

    def test_a_bare_decimal_at_a_mapped_handle_reaches_the_entry(self):
        r = self.overlay.resolve(STATE, "248", 1, 26)
        self.assertEqual(r.entry.name, "Location")

    def test_a_real_name_at_a_mapped_handle_is_refused(self):
        self.assertIsNone(self.overlay.resolve(STATE, "Somewhere", 1, 26))
        self.assertEqual(self.overlay.handle_state(STATE, "Somewhere", 26)[1], "conflict")
        self.assertEqual(self.overlay.handle_state(STATE, "IsQueued", 26)[1], "other")
        self.assertEqual(self.overlay.handle_state(STATE, "248", 26)[1], "hit")

    def test_an_alias_reaches_the_canonical_group_and_scoped_keys_stay_literal(self):
        self.assertEqual(self.overlay.resolve("/Game/Swift.Swift_C", "Wins", 3, 1).step, "alias")
        self.assertEqual(self.overlay.resolve("/Game/Swift.Swift_C", "B", 7, 1).step, "scoped")
        self.assertIsNone(self.overlay.resolve("/Game/Bomb.Bomb_C", "B", 7, 1))

    def test_alias_sources_count_toward_the_canonical_entry(self):
        reps = (many("13.01", 20, {"/Game/Swift.Swift_C": [("Wins", 3, 1)]})
                + many("13.02", 20, {"/Game/Swift.Swift_C": [("Wins", 3, 1)]}))
        tally, _ = judge(reps, self.cat)
        wins = next(e for e in self.cat.entries if e.name == "Wins")
        self.assertEqual(tally.hits[wins]["++Ares-Core+release-13.02"], 20)
        self.assertEqual(tally.contexts[wins]["++Ares-Core+release-13.02"], 20)


class ParseTests(unittest.TestCase):
    def test_normalize_type_strips_ascii_and_unicode_whitespace(self):
        self.assertEqual(guard.normalize_type("FieldType::Float"), "FieldType::Float")
        self.assertEqual(guard.normalize_type("FieldType::Vector { scale: 1, }"),
                         "FieldType::Vector{scale:1}")
        self.assertEqual(guard.normalize_type("FieldType::Vector\u00a0{ scale: 1 }"),
                         "FieldType::Vector{scale:1}")
        self.assertEqual(guard.normalize_type("Field\u00a0Type"), "FieldType")
        self.assertEqual(guard.normalize_type("FieldType::Float\x1f"), "FieldType::Float")

    def test_the_real_tables_parse_completely(self):
        cat = guard.load_catalog(guard.Sources.from_repo())
        kinds = cat.by_kind()
        table_src = guard.TABLE_RS.read_text(encoding="utf-8")
        self.assertEqual(len(kinds["table"]), int(re.search(
            r"\[OverlayEntry; (\d+)\]", table_src).group(1)))
        self.assertEqual(len(kinds["handle"]), int(re.search(
            r"\[OverlayHandleEntry; (\d+)\]", table_src).group(1)))
        self.assertEqual(len(kinds["scoped"]), int(re.search(
            r"FieldType\); (\d+)\]", guard.SCOPED_RS.read_text(encoding="utf-8")).group(1)))
        self.assertEqual(len(kinds["checksum"]), int(re.search(
            r"FieldType\); (\d+)\]", guard.CHECKSUM_RS.read_text(encoding="utf-8")).group(1)))
        self.assertEqual(len(kinds["route"]), int(re.search(
            r"measured_routes!\s*\{\s*(\d+);", guard.ROUTES_RS.read_text(encoding="utf-8")).group(1)))
        self.assertGreater(len(kinds["alias"]), 0)
        self.assertGreater(len(kinds["remap"]), 0)

    def test_a_length_the_literals_do_not_fill_fails(self):
        src = guard.TABLE_RS.read_text(encoding="utf-8")
        n = int(re.search(r"\[OverlayEntry; (\d+)\]", src).group(1))
        with self.assertRaises(guard.EntryParseError):
            guard.parse_overlay_table(src.replace(f"[OverlayEntry; {n}]",
                                                  f"[OverlayEntry; {n - 1}]"))

    def test_a_literal_the_pattern_cannot_read_fails(self):
        src = ("pub static OVERLAY_TABLE: [OverlayEntry; 2] = [\n"
               '    OverlayEntry {\n        group_path: "/G",\n        field_name: "A",\n'
               "        field_type: FieldType::Bool,\n    },\n"
               '    OverlayEntry {\n        group_path: "/G",\n        field_name: B,\n'
               "        field_type: FieldType::Bool,\n    },\n];\n")
        with self.assertRaises(guard.EntryParseError):
            guard.parse_overlay_table(src)

    def test_a_continued_alias_path_is_joined(self):
        src = ('const GROUP_ALIASES: &[(&str, &str)] = &[\n    (\n        "/Game/A\\\n'
               '/B.B_C",\n        "/Game/C.C_C",\n    ),\n];\n')
        self.assertEqual(guard.parse_group_aliases(src), [("/Game/A/B.B_C", "/Game/C.C_C")])

    ROUTES = """measured_routes! { 3;
        One => route_children_one, "one", Property("*", "P", 1_2);
        Two => route_children_two, "two", Rpc("/G:F", "N", 3);
        Three => route_children_three, "three", Nested("/H", "S", 4);
    }
"""

    def test_route_arrow_in_a_rust_string_is_not_a_declaration(self):
        parsed = guard.parse_routes(self.ROUTES.replace('"P"', '"P=>Q"'))
        self.assertEqual(parsed[0].name, "P=>Q")

    def test_route_length_must_also_be_a_rust_decimal(self):
        for value in ("\u0663", "1" * 5000):
            with self.subTest(value=value[:5]), self.assertRaises(guard.EntryParseError):
                guard.parse_routes(self.ROUTES.replace("3;", value + ";", 1))
        self.assertEqual(guard.parse_routes(self.ROUTES.replace("3;", "0" * 5000 + "3;", 1)),
                         guard.parse_routes(self.ROUTES))

    def test_routes_require_a_nonempty_wire_identity_and_a_u32_checksum(self):
        parsed = guard.parse_routes(self.ROUTES.replace("1_2", "4_294_967_295"))
        self.assertEqual(parsed[0].checksum, 0xFFFFFFFF)
        for before, after in (("1_2", "4294967296"), ("1_2", "_12"), ("1_2", "\u0661\u0662"),
                              ('"*"', '""'), ('"P"', '""')):
            with self.subTest(after=after), self.assertRaises(guard.EntryParseError):
                guard.parse_routes(self.ROUTES.replace(before, after))

    def test_property_rpc_and_nested_routes_use_the_same_descriptor_format(self):
        parsed = guard.parse_routes(self.ROUTES)
        self.assertEqual([(e.group, e.name, e.checksum) for e in parsed],
                         [("*", "P", 12), ("/G:F", "N", 3), ("/H", "S", 4)])

    def test_routes_must_be_complete_unique_and_parse_in_full(self):
        for before, after in [
                ("3;", "4;"), ("Two =>", "One =>"), ("Rpc", "Invalid"),
                ("route_children_one", "route_children_two"), ('"one"', '"two"'),
                ("1_2", "4"), ("1_2", "CRC"), ("Nested(", "unparsed Nested(")]:
            with self.subTest(before=before), self.assertRaises(guard.EntryParseError):
                guard.parse_routes(self.ROUTES.replace(before, after))
        with self.assertRaises(guard.EntryParseError):
            guard.parse_routes(self.ROUTES * 2)


def write_export(directory: Path, build: str, main: dict, checkpoint=None):
    """A minimal export: `manifest.json`, and optionally the two checkpoint
    declaration tables. `checkpoint`: (groups rows, fields rows)."""
    directory.mkdir(parents=True)
    manifest = {"replay_build": f"++Ares-Core+release-{build}",
                "net_field_export_groups": [
                    {"path": g, "path_name_index": i,
                     "fields": [{"handle": h, "name": n, "compatible_checksum": c}
                                for n, c, h in fs]}
                    for i, (g, fs) in enumerate(main.items())]}
    (directory / "manifest.json").write_text(json.dumps(manifest), encoding="utf-8")
    if checkpoint is not None:
        import pyarrow as pa
        import pyarrow.parquet as pq

        groups, fields = checkpoint
        pq.write_table(pa.table({
            "checkpoint_index": pa.array([r[0] for r in groups], pa.uint32()),
            "ordinal": pa.array([r[1] for r in groups], pa.uint32()),
            "path_name_index": pa.array([r[2] for r in groups], pa.uint32()),
            "group_path": pa.array([r[3] for r in groups], pa.string()),
        }), directory / "checkpoint_export_groups.parquet")
        pq.write_table(pa.table({
            "checkpoint_index": pa.array([r[0] for r in fields], pa.uint32()),
            "group_ordinal": pa.array([r[1] for r in fields], pa.uint32()),
            "path_name_index": pa.array([r[2] for r in fields], pa.uint32()),
            "handle": pa.array([r[3] for r in fields], pa.uint32()),
            "compatible_checksum": pa.array([r[4] for r in fields], pa.uint32()),
            "rendered_name": pa.array([r[5] for r in fields], pa.string()),
        }), directory / "checkpoint_export_fields.parquet")


class RegionTests(TempDirTestCase):
    """`release-china-MM.mm` is its own lineage: it must neither crash the
    version ordering nor be judged against (or collide with) the global builds."""

    def test_regional_builds_have_a_version_and_a_region(self):
        china = "++Ares-Core+release-china-13.11"
        self.assertEqual(guard.build_version(china), (13, 11))
        self.assertEqual(guard.build_region(china), "china")
        self.assertEqual(guard.build_region("++Ares-Core+release-13.11"), "global")
        self.assertEqual(guard.short(china), "china-13.11")
        self.assertEqual(guard.short("++Ares-Core+release-13.11"), "13.11")
        self.assertEqual(guard.release(china), guard.release("++Ares-Core+release-13.11"))
        for bad in ("++Ares-Core+release-cn-13.11", "release-china-13", "13.11"):
            with self.assertRaises(guard.InputError, msg=bad):
                guard.build_version(bad)

    def test_noncanonical_release_labels_cannot_fill_a_judgeable_build(self):
        for suffix in ("13.1", "13.001", "013.01", "013.00", "china-13.1", "\u0661\u0663.01"):
            with self.subTest(suffix=suffix), self.assertRaises(guard.InputError):
                guard.build_version("++Ares-Core+release-" + suffix)
        with self.assertRaises(guard.InputError):
            guard.short("++Ares-Core+prerelease-13.01")

    def test_load_export_skips_and_counts_another_region(self):
        d = self.tmp() / "e"
        write_export(d, "china-13.11", {STATE: [("bArmed", 11, 3)]})
        stats = guard.LoadStats()
        self.assertIsNone(guard.load_export(d, stats, region="global"))
        self.assertEqual(dict(stats.other_region), {"++Ares-Core+release-china-13.11": 1})
        self.assertEqual((stats.exports, stats.main_groups), (0, 0))
        self.assertIsNotNone(guard.load_export(d, stats, region="china"))
        self.assertEqual(stats.exports, 1)

    def write_mixed_root(self) -> Path:
        root = self.tmp() / "exports"
        write_committed_findings(root)
        for i in range(2):
            write_export(root / f"cn{i}", "china-13.02", {BOMB: [ECONOMY]})
        write_export(root / "cn-old", "china-13.01", {BOMB: [ECONOMY]})
        return root

    def test_a_china_export_in_the_root_does_not_fail_a_global_run(self):
        self.enterContext(repo_catalog())
        root = self.write_mixed_root()
        report = root.parent / "report.json"
        for argv in (["--json", str(report)], ["--compare", "13.01", "13.02"]):
            with self.subTest(argv=argv):
                code, out, err = run_cli(guard.main, "--root", root, *argv)
                self.assertEqual(code, 0, out + err)
                self.assertIn("region: global; exports skipped as another region: 3", out)
        # The skipped exports are listed per build.
        _, out, _ = run_cli(guard.main, "--root", root, "--json", report)
        self.assertIn("exports skipped as another region: 3", out)
        self.assertIn("  ++Ares-Core+release-china-13.02: 2", out)
        self.assertEqual([b["build"] for b in json.loads(report.read_text(encoding="utf-8"))["builds"]],
                         ["12.08", "13.01", "13.02"])

    def test_a_regional_and_a_global_build_of_one_release_keep_distinct_labels(self):
        labels = {guard.short(f"++Ares-Core+release-{prefix}13.02") for prefix in ("", "china-")}
        self.assertEqual(labels, {"13.02", "china-13.02"})

    def test_compare_arguments_keep_their_region_prefix(self):
        self.assertEqual(guard.parse_compare(["13.01", "13.02"], "global"), ("global", ["13.01", "13.02"]))
        self.assertEqual(guard.parse_compare(["china-13.01", "china-13.02"], "china"),
                         ("china", ["13.01", "13.02"]))
        for values, region, message in (
                (["13.01", "china-13.02"], "global", "two build lineages"),
                (["china-13.01", "china-13.02"], "global", "names china releases but --region is global"),
                (["13.01", "13.02"], "china", "names global releases but --region is china"),
                (["13.02", "13.01"], "global", "two increasing releases"),
                (["13.01", "13.01"], "global", "two increasing releases"),
                (["13.1", "13.2"], "global", "two increasing releases"),
                (["cn-13.01", "cn-13.02"], "global", "two increasing releases")):
            with self.subTest(values=values, region=region), self.assertRaisesRegex(guard.InputError, message):
                guard.parse_compare(values, region)

    def test_a_china_compare_selects_the_china_exports_not_the_global_ones(self):
        self.enterContext(mock.patch.object(guard, "MIN_CONTEXT", 1))  # one replay a build
        self.enterContext(repo_catalog())
        root = self.write_mixed_root()
        code, out, err = run_cli(
            guard.main, "--root", root, "--region", "china", "--compare", "china-13.01",
            "china-13.02", "--expected", root.parent / "none.json")
        self.assertEqual(code, 1, out + err)  # the missing expected list is its own failure
        empty = empty_expected(root.parent)
        code, out, err = run_cli(
            guard.main, "--root", root, "--region", "china", "--compare", "china-13.01",
            "china-13.02", "--expected", empty)
        self.assertEqual(code, 0, out + err)
        self.assertIn("focused comparison china-13.01 -> china-13.02", out)
        self.assertIn("entry survival: 3 export(s), 2 builds", out)
        self.assertIn("china-13.02   china-13.01 (1)", out)  # the window names the lineage too
        # An unprefixed compare under --region china is a usage error, not a silent empty run.
        code, _, err = run_cli(
            guard.main, "--root", root, "--region", "china", "--compare", "13.01", "13.02",
            "--expected", empty)
        self.assertEqual(code, 2)
        self.assertIn("names global releases but --region is china", err)

    def test_the_china_region_judges_only_china_and_reports_the_rest(self):
        self.enterContext(mock.patch.object(guard, "MIN_CONTEXT", 1))  # one replay a build
        root = self.write_mixed_root()
        empty = empty_expected(root.parent)
        code, out, err = run_cli(guard.main, "--root", root, "--region", "china", "--expected", empty)
        self.assertEqual(code, 0, out + err)
        self.assertIn("region: china; exports skipped as another region: 36", out)
        self.assertIn("entry survival: 3 export(s), 2 builds", out)

    def test_a_region_with_no_export_fails_loudly(self):
        root = self.tmp() / "exports"
        write_export(root / "a", "13.01", {STATE: [("bArmed", 11, 3)]})
        code, _, err = run_cli(guard.main, "--root", root, "--region", "china")
        self.assertEqual(code, 2)
        self.assertIn("FAILED", err)

    def test_reference_windows_stay_inside_one_region(self):
        """The china window is filled from china replays only, repeated roots
        do not inflate the sample, and each build's exports add up."""
        tmp = self.tmp()
        root = tmp / "exports"
        for build, count, prefix in (("china-12.08", 2, "cn-old"),
                                     ("china-13.01", 15, "cn-a"),
                                     ("china-13.02", 15, "cn-b"),
                                     ("china-13.03", 15, "cn-c")):
            for i in range(count):
                write_export(root / f"{prefix}{i}", build, {BOMB: [ECONOMY]})
        write_export(root / "global-old", "12.08", {STATE: [("bArmed", 11, 3)]})
        write_export(root / "global-a", "13.01", {STATE: [("bArmed", 11, 3)]})
        empty = empty_expected(tmp)
        report = tmp / "report.json"
        code, out, err = run_cli(
            guard.main, "--root", str(root), "--root", str(root), "--region", "china",
            "--expected", str(empty), "--json", str(report))
        self.assertEqual(code, 0, out + err)
        self.assertIn("exports skipped as another region: 2", out)
        builds = json.loads(report.read_text(encoding="utf-8"))["builds"]
        self.assertEqual([(b["build"], b["replays"], b["reference"]) for b in builds], [
            ("china-12.08", 2, []),
            ("china-13.01", 15, ["china-12.08"]),
            ("china-13.02", 15, ["china-13.01", "china-12.08"]),
            ("china-13.03", 15, ["china-13.02", "china-13.01"]),
        ])


class LoadTests(TempDirTestCase):
    def test_checkpoint_fields_cannot_use_missing_or_mistyped_identity_members(self):
        import pyarrow as pa
        import pyarrow.parquet as pq

        for key, wrong in (("group_path", 7), ("group_path", None), ("rendered_name", 1),
                           ("rendered_name", None), ("handle", True), ("handle", None),
                           ("compatible_checksum", 11.0), ("compatible_checksum", None)):
            d = self.tmp() / "export"
            write_export(d, "13.01", {}, checkpoint=([(0, 0, 1, STATE)], [(0, 0, 1, 26, 11, "bArmed")]))
            kind = "groups" if key == "group_path" else "fields"
            path = d / f"checkpoint_export_{kind}.parquet"
            rows = read_parquet(path)
            pq.write_table(rows.set_column(rows.schema.get_field_index(key), key, pa.array([wrong])), path)
            with self.subTest(key=key, wrong=wrong), self.assertRaisesRegex(ValueError, key):
                guard.load_export(d, guard.LoadStats())

    def test_bad_show_regex_is_a_controlled_cli_failure_without_a_new_report(self):
        root = self.tmp()
        write_committed_findings(root)
        report = root / "report"
        report.write_bytes(b"old")
        code, _, stderr = run_cli(guard.main, "--root", root, "--show", "[", "--json", report)
        self.assertEqual(code, 2)
        self.assertIn("FAILED", stderr)
        self.assertEqual(report.read_bytes(), b"old")

    def test_output_does_not_overwrite_a_table_used_for_resolution(self):
        root = self.tmp()
        write_committed_findings(root)
        src = root / "synthetic-catalog"
        src.write_bytes(b"old")
        with repo_catalog(), mock.patch.object(guard, "TABLE_RS", src):
            code, _, stderr = run_cli(guard.main, "--root", root, "--json", src)
        self.assertEqual(code, 2)
        self.assertIn("aliases an input", stderr)
        self.assertEqual(src.read_bytes(), b"old")

    def test_join_uses_values_across_checkpoint_row_group_dictionaries(self):
        import pyarrow as pa
        import pyarrow.parquet as pq
        directory = self.tmp() / "export"
        write_export(directory, "13.01", {}, checkpoint=(
            [(0, 0, 5, STATE), (0, 1, 6, OLD)],
            [(0, 0, 5, 1, 10, "One"), (0, 1, 6, 2, 20, "Two")]))
        for table, name in (("groups", "group_path"), ("fields", "rendered_name")):
            path = directory / f"checkpoint_export_{table}.parquet"
            rows = read_parquet(path)
            chunks = [dictionary_columns(rows.slice(i, 1), name) for i in range(2)]
            pq.write_table(pa.concat_tables(chunks), path, row_group_size=1)
        result = guard.load_export(directory, guard.LoadStats())
        self.assertEqual(result.fields, {(STATE, "One", 10, 1), (OLD, "Two", 20, 2)})

    def test_a_checkpoint_only_declaration_counts_and_joins_on_the_ordinal(self):
        new = "/Game/New.New_C"
        tmp = self.tmp()
        d = tmp / "e"
        write_export(d, "13.01", {STATE: [("Other", 12, 4)]}, checkpoint=(
            [(0, 0, 5, STATE), (0, 1, 6, OLD), (0, 2, None, new),
             (1, 0, 5, STATE), (1, 0, 5, OLD)],        # (1, 0) twice
            [(0, 1, 6, 17, 21, "Deployed"),     # joins OLD
             (0, 7, 6, 17, 21, "Ghost"),        # no group ordinal 7
             (0, 1, 9, 17, 21, "Mismatch"),     # path index disagrees
             (0, 2, None, 17, 21, "NoIndex"),   # no path index on either side
             (0, 0, None, 17, 21, "HalfIndex")]))
        stats = guard.LoadStats()
        r = guard.load_export(d, stats)
        self.assertIn(OLD, r.groups)
        self.assertEqual({f for f in r.fields if f[0] != STATE},
                         {(OLD, "Deployed", 21, 17), (new, "NoIndex", 21, 17)})
        self.assertEqual((stats.orphan_checkpoint_fields, stats.path_index_mismatches,
                          stats.repeated_checkpoint_groups), (1, 2, 1))

    INCOMPLETE = [{"handle": 3, "name": "bArmed", "compatible_checksum": 11},
                  {"handle": 4, "compatible_checksum": 12},
                  {"handle": 5, "name": None, "compatible_checksum": 13},
                  {"handle": 6, "name": "bSafe"},
                  {"handle": 7, "name": "bLoud", "compatible_checksum": "14"}]

    def write_incomplete(self, directory: Path, build: str):
        directory.mkdir(parents=True)
        (directory / "manifest.json").write_text(json.dumps({
            "replay_build": f"++Ares-Core+release-{build}",
            "net_field_export_groups": [{"path": STATE, "fields": self.INCOMPLETE}]}),
            encoding="utf-8")

    def test_empty_main_name_is_not_a_declaration_at_the_mapped_handle(self):
        root = self.tmp() / "export"
        write_export(root, "13.01", {STATE: [("", 11, 26)]})
        stats = guard.LoadStats()
        self.assertFalse(guard.load_export(root, stats).fields)
        self.assertEqual(stats.fields_without_identity, 1)

    def test_a_field_without_a_name_or_checksum_is_counted_not_declared(self):
        """Kept under None with no tally, a nameless field at a mapped handle
        would resolve through the handle alone: a guess."""
        tmp = self.tmp()
        d = tmp / "e"
        self.write_incomplete(d, "13.01")
        stats = guard.LoadStats()
        r = guard.load_export(d, stats)
        self.assertEqual(r.fields, frozenset({(STATE, "bArmed", 11, 3)}))
        self.assertEqual((stats.main_fields, stats.fields_without_identity), (5, 4))

    def test_a_field_without_a_name_or_checksum_fails_the_run(self):
        tmp = self.tmp()
        root = tmp / "exports"
        write_export(root / "a", "13.01", {STATE: [("bArmed", 11, 3)]})
        self.write_incomplete(root / "b", "13.02")
        empty = empty_expected(tmp)
        code, out, err = run_cli(guard.main, "--root", root, "--expected", empty)
        self.assertEqual(code, 1, out + err)
        self.assertIn("with 6 field(s) (4 without a name or checksum)", out)
        self.assertIn("without a name or checksum -- the input is inconsistent", err)

    def test_malformed_manifest_does_not_replace_a_survival_report(self):
        self.enterContext(repo_catalog())
        root = self.tmp()
        for build in ("13.01", "13.02"):
            write_export(root / build, build, {STATE: [("bArmed", 11, 3)]})
        path = root / "13.02" / "manifest.json"
        expected, report = root / "empty.json", root / "report.json"
        expected.write_text('{"expected": []}', encoding="utf-8")
        report.write_bytes(b"keep")
        manifest = json.loads(path.read_bytes())

        def groups(value):
            return json.dumps(dict(manifest, net_field_export_groups=value))

        cases = ["[]", "null", groups(0), groups({}), groups([None]),
                 groups([{"fields": []}]), groups([{"path": 123, "fields": []}])]
        cases.extend(groups([{"path": STATE, "fields": value}]) for value in (None, {}, "x", [0]))
        field = manifest["net_field_export_groups"][0]["fields"][0]
        for change in ({"handle": []}, {"handle": True}, {"handle": -1},
                       {"handle": 1 << 32}, {"compatible_checksum": 1 << 32}):
            cases.append(groups([{"path": STATE, "fields": [dict(field, **change)]}]))
        cases.extend(groups([])[:-1] + ', "x": ' + value + "}" for value in ('1, "x": 2', "NaN", "1e309"))
        for raw in cases:
            path.write_text(raw, encoding="utf-8")
            for options in ((), ("--compare", "13.01", "13.02")):
                with self.subTest(raw=raw, options=options):
                    code, out, err = run_cli(guard.main, "--root", root, "--expected", expected,
                                             "--json", report, *options)
                    self.assertEqual(code, 2, out + err)
                    self.assertIn("FAILED:", err)
                    self.assertEqual(report.read_bytes(), b"keep")

    def test_compare_checks_group_shapes_only_in_selected_releases(self):
        self.enterContext(mock.patch.object(guard, "MIN_CONTEXT", 1))  # one replay a build
        root = self.tmp()
        for build in ("13.00", "13.01", "13.02"):
            write_export(root / build, build, {STATE: []})
            path = root / build / "manifest.json"
            data = json.loads(path.read_bytes())
            group, = data["net_field_export_groups"]
            del group["fields"]
            if build == "13.00":
                group["path"] = 123
            else:  # something to judge in the two compared releases
                name, checksum, handle = ECONOMY
                data["net_field_export_groups"].append(
                    {"path": BOMB, "path_name_index": 1, "fields": [
                        {"handle": handle, "name": name, "compatible_checksum": checksum}]})
            path.write_text(json.dumps(data), encoding="utf-8")
        expected = empty_expected(root)
        code, out, err = run_cli(guard.main, "--root", root, "--compare", "13.01", "13.02",
                                 "--expected", expected)
        self.assertEqual(code, 0, out + err)
        self.assertIn("1 other exports excluded", out)

    def test_a_checkpoint_field_joining_no_or_no_one_group_fails_the_run(self):
        cat = catalog(table(STATE, "bArmed"))
        reps = (many("13.01", 20, {STATE: [("bArmed", 11, 3)]})
                + many("13.02", 20, {STATE: [("bArmed", 11, 3)]}))
        for counter in ("orphan_checkpoint_fields", "path_index_mismatches",
                        "repeated_checkpoint_groups"):
            with self.subTest(counter=counter):
                code, _, err = run_cli(
                    lambda _: guard.run(reps, cat, [], guard.LoadStats(**{counter: 1})))
                self.assertEqual(code, 1)
                self.assertIn("join no group", err)

    def test_discovery_skips_and_lists_interrupted_exports(self):
        root = self.tmp()
        write_export(root / "a", "13.01", {STATE: []})
        write_export(root / ".a.vrfkit-staging-12-3", "13.01", {STATE: []})
        (root / "not-an-export").mkdir()
        stats = guard.LoadStats()
        found = guard.discover([root], [], stats)
        self.assertEqual([p.name for p in found], ["a"])
        self.assertEqual([p.name for p in stats.skipped], [".a.vrfkit-staging-12-3"])

    def test_unfinished_child_directories_are_counted_and_listed(self):
        self.enterContext(repo_catalog())
        root = self.tmp() / "exports"
        write_committed_findings(root)
        code, out, _ = run_cli(guard.main, "--root", root)
        self.assertIn("unfinished (tables without manifest.json): 0", out)
        (root / "interrupted").mkdir()
        (root / "interrupted" / "fields.parquet").write_bytes(b"")
        (root / "empty").mkdir()
        code, out, _ = run_cli(guard.main, "--root", root)
        self.assertIn("unfinished (tables without manifest.json): 1", out)
        self.assertIn("interrupted", out)

    def test_unencodable_directory_names_print_on_a_strict_console(self):
        self.enterContext(repo_catalog())
        root = self.tmp() / "exports"
        write_committed_findings(root)
        (root / "\uacb0\uacfc").mkdir()
        (root / "\uacb0\uacfc" / "fields.parquet").write_bytes(b"")
        (root / ".\uacb0\uacfc.vrfkit-previous-4242-7").mkdir()
        code, out, err = run_cli(guard.main, "--root", root, encoding="cp1252")
        self.assertEqual(code, 0, out + err)
        self.assertIn(r"\uacb0\uacfc.vrfkit-previous", out)

    def test_duplicate_version_and_compare_errors_keep_their_precedence(self):
        """A wrong compare set still reports the compare error before the
        duplicate-version error the same input raises on a normal run."""
        self.enterContext(repo_catalog())
        tmp = self.tmp()
        root = tmp / "exports"
        write_export(root / "a", "13.01", {STATE: [("bArmed", 11, 3)]})
        write_export(root / "b", "13.02", {STATE: [("bArmed", 11, 3)]})
        (root / "c").mkdir(parents=True)
        (root / "c" / "manifest.json").write_text(json.dumps({
            "replay_build": "++Other+release-13.02",
            "net_field_export_groups": [{"path": STATE, "fields": [
                {"handle": 3, "name": "bArmed", "compatible_checksum": 11}]}]}),
            encoding="utf-8")
        empty = empty_expected(tmp)
        code, _, err = run_cli(guard.main, "--root", str(root), "--expected", str(empty))
        self.assertEqual(code, 2)
        self.assertIn("two build strings carry the same version", err)
        code, _, err = run_cli(guard.main, "--root", str(root), "--compare", "13.01", "13.02",
                               "--expected", str(empty))
        self.assertEqual(code, 2)
        self.assertIn("--compare requires one distinct build per requested release", err)
        self.assertNotIn("same version", err)

    def test_main_reads_the_real_tables_and_the_committed_expected_list(self):
        """End to end: every committed item names a finding this input
        reproduces through the real tables, so each reads `expected`; with an
        empty list the run fails."""
        self.enterContext(repo_catalog())
        tmp = self.tmp()
        root = tmp / "exports"
        write_committed_findings(root)
        empty = empty_expected(tmp)
        report = tmp / "report.json"
        focused = ["--root", str(root), "--compare", "13.01", "13.02"]
        self.assertEqual(run_cli(
            guard.main, *focused, "--root", root, "--json", report)[0], 0)
        self.assertEqual(run_cli(
            guard.main, *focused, "--expected", empty)[0], 1)
        self.assertEqual(run_cli(
            guard.main, *focused, "--json", empty, "--expected", empty)[0], 2)
        self.assertEqual(run_cli(
            guard.main, "--root", root, "--compare", "13.01", "13.11")[0], 2)
        self.assertEqual(json.loads(report.read_text(encoding="utf-8"))["stale_expected"], [])
        listed, out, _ = run_cli(guard.main, "--root", root, "--json", report)
        unlisted, _, err = run_cli(guard.main, "--root", root, "--expected", empty)
        data = json.loads(report.read_text(encoding="utf-8"))
        self.assertEqual(listed, 0, out)
        self.assertEqual(unlisted, 1)
        self.assertIn("FAILED: 2 entr(y/ies)", err)
        self.assertEqual(data["stale_expected"], [])
        economy = [f for f in data["findings"] if f["entry"].endswith("|TeamEconomy")]
        self.assertEqual([(f["category"], f["evidenced"], f["expected"]) for f in economy],
                         [("field-missing", True, True)])
        # 13.02 judges the old group again (12 + 12 replays do not fill the
        # reference window), as vanished and weak; only 13.01 is the move.
        stopped = [f for f in data["findings"]
                   if f["entry"] == f"table|{CAGE_OLD}|HasStopped" and f["build"] == "13.01"]
        self.assertEqual([(f["category"], f["coverage"], f["evidenced"], f["expected"])
                          for f in stopped], [("moved", "lost", True, True)])
        self.assertEqual(stopped[0]["successors"][0]["group"], CAGE_NEW)
        self.assertEqual(stopped[0]["coverage_detail"], "the successor does not declare HasStopped")
        self.assertRegex(out, r"expected\s+lost\s+table\s+HasStopped: the successor "
                              r"does not declare HasStopped")
        self.assertEqual(sum(f["fails"] for f in data["findings"]), 0)

    def test_failures_name_the_expected_list_that_was_read(self):
        """FAILED lines name the list --expected read, not the default, or they
        send the reader to the wrong file."""
        stale = {"entry": f"table|{STATE}|bArmed", "build": "13.02",
                 "finding": "field-missing", "reason": "r", "evidence": "e"}
        tmp = self.tmp()
        root = tmp / "exports"
        write_committed_findings(root)
        path = tmp / "other_expected.json"
        path.write_text(json.dumps({"expected": [stale]}), encoding="utf-8")
        code, _, err = run_cli(guard.main, "--root", root, "--expected", path)
        self.assertEqual(code, 1)
        failed = [line for line in err.splitlines() if line.startswith("FAILED:")]
        self.assertEqual(len(failed), 2, err)
        self.assertIn("are not in other_expected.json", failed[0])
        self.assertIn("item(s) of other_expected.json match no failing finding", failed[1])
        self.assertNotIn(guard.EXPECTED_JSON.name, err)

    def test_each_committed_item_is_needed(self):
        """Drop either committed item and its finding fails the run by name --
        the list honours HasStopped only while the item is there."""
        self.enterContext(repo_catalog())
        items = json.loads(guard.EXPECTED_JSON.read_text(encoding="utf-8"))["expected"]
        # Not a size pin: `write_committed_findings` must reproduce every
        # committed item, so an item added to the list fails here naming what
        # to add there, rather than reading STALE in the end-to-end test.
        self.assertEqual(sorted(i["entry"].rsplit("|", 1)[1] for i in items),
                         ["HasStopped", "TeamEconomy"])
        tmp = self.tmp()
        root = tmp / "exports"
        write_committed_findings(root)
        for dropped in items:
            name = dropped["entry"].rsplit("|", 1)[1]
            with self.subTest(dropped=name):
                path = tmp / "partial.json"
                path.write_text(json.dumps({"expected": [i for i in items if i is not dropped]}),
                                encoding="utf-8")
                code, out, err = run_cli(guard.main, "--root", root, "--expected", path)
                self.assertEqual(code, 1)
                self.assertIn("FAILED: 1 entr(y/ies)", err)
                self.assertNotIn("STALE", err)
                self.assertRegex(out, rf"FAIL\s.*\b{name}\b")


#: Cypher's cage-trap projectile before and after the 13.01 move, with the
#: fields, handles and checksums declaration corpus r3 has for them: the old
#: group adds HasStopped, the successor never declares it.
CAGE_OLD = ("/Game/Characters/Gumshoe/S0/Ability_4/Projectile_Gumshoe_4_CageTrap."
            "Projectile_Gumshoe_4_CageTrap_C")
CAGE_NEW = ("/Game/Characters/Gumshoe/S0/Ability_Q/Projectile_Gumshoe_Q_CageTrap."
            "Projectile_Gumshoe_Q_CageTrap_C")
CAGE_FIELDS = [("216", 4109980037, 3), ("ReplicatedMovement", 2749104612, 10),
               ("Owner", 1022089157, 11), ("215", 1710918439, 12), ("Instigator", 220456479, 13)]
HAS_STOPPED = ("HasStopped", 3667634484, 15)


def write_committed_findings(root: Path):
    """Exports that reproduce both committed findings through the real
    tables, 12 replays a build: the cage projectile declared with HasStopped
    in 12.08 and moved without it in 13.01; `TeamEconomy` declared in 13.01
    and replaced by `TeamStates` in 13.02."""
    bomb = "/Game/GameModes/Bomb/BombGameState.BombGameState_C"
    for i in range(12):
        write_export(root / f"c{i}", "12.08", {CAGE_OLD: CAGE_FIELDS + [HAS_STOPPED]})
        write_export(root / f"a{i}", "13.01", {bomb: [("TeamEconomy", 338800366, 52)],
                                               CAGE_NEW: CAGE_FIELDS})
        write_export(root / f"b{i}", "13.02", {bomb: [("TeamStates", 929598027, 52)]})
