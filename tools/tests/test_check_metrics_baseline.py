"""Guards for the metrics guard, whose baseline-free invariants carry its
weight. The headline case is the measured shape of the 13.02 break:
ClientRoundStart RPCs said 21 rounds while BombGameState RoundResults produced
none, so team_score was empty.
"""
import contextlib
import copy
import importlib.util
import json
import os
import subprocess
import sys
import unittest
from pathlib import Path
from unittest import mock

from support import TempDirTestCase, run_cli
import check_metrics_baseline as guard


def load_isolated_guard(name):
    spec = importlib.util.spec_from_file_location(name, guard.__file__)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


# A healthy 13.02 fixture run, as pinned.
HEALTHY = {
    "rounds_rpc": 21,
    "rounds_objective": 21,
    "client_round_starts": 21,
    "team_score": {"Blue": 13, "Red": 8},
    "plants": 14,
    "defuses": 3,
    "players": 10,
    "combat_players": 10,
    "kills": 151,
    "deaths": 151,
    "assists": 40,
    "headshots": 30,
    "damage_dealt": 28000.0,
    "first_bloods": 20,
    "trade_kills": 40,
    "kast_rounds": 150,
    "ultimate_casts": 22,
    "distinct_weapons": 16,
    "shots": 4147,
    "shot_rays": 3300,
    "ability_spawns": 916,
    "movement_samples": 2156308,
    "economy_rounds": 21,
}

# What the SAME replay produced while RoundResults decoded nothing.
ROUND_RESULTS_BREAK = dict(
    HEALTHY, rounds_objective=0, team_score={}, economy_rounds=0
)


class InvariantTests(unittest.TestCase):
    def test_passing_check_count_does_not_depend_on_reading_the_source(self):
        failed = guard.invariants(dict(HEALTHY, rounds_objective=0, players=0, damage_dealt=0.0))
        self.assertEqual([s.split()[0] for s in failed], ["R1", "R2", "R3", "R4", "R5"])
        with mock.patch("inspect.getsource", side_effect=OSError("source unavailable")):
            self.assertEqual(guard.invariant_count(), len(failed))

    def test_a_replay_map_cannot_name_an_empty_build_or_nul_path(self):
        for key, path in (("", "test.vrf"), (" ", "test.vrf"), ("x\0", "test.vrf"), ("x", "y\0.vrf")):
            with self.subTest(key=key, path=path), self.assertRaisesRegex(ValueError, "replays"):
                guard._replay_map({"replays": {key: path}}, Path("baseline.json"))


    def test_a_healthy_run_violates_nothing(self):
        self.assertEqual(guard.invariants(HEALTHY), [])

    def test_the_13_02_round_results_break_is_caught(self):
        """R1 (no rounds at all) and R2 (the two round sources disagree) each
        catch it, so neither can rot silently.

        R3 deliberately does NOT fire: an empty team_score sums to 0, as
        rounds_objective is 0. R3 catches a round with no recorded winner
        within a working RoundResults stream; an absent stream is R1 and R2's
        job. Rewiring R3 to the RPC count would duplicate R2 and risk a false
        positive on a recording that stops mid-round.
        """
        bad = guard.invariants(ROUND_RESULTS_BREAK)
        self.assertTrue(bad, "the 13.02 regression must not pass")
        codes = " ".join(bad)
        for code in ("R1", "R2"):
            self.assertIn(code, codes, f"{code} should fire; got {bad}")
        self.assertNotIn("R3", codes, "see the docstring: R3 cannot see this")

    def test_round_sources_disagreeing_is_caught_on_its_own(self):
        v = dict(HEALTHY, rounds_objective=20, team_score={"Blue": 13, "Red": 7})
        bad = guard.invariants(v)
        self.assertTrue(any("R2" in b for b in bad), bad)

    def test_score_not_summing_to_rounds_is_caught(self):
        v = dict(HEALTHY, team_score={"Blue": 13, "Red": 7})
        bad = guard.invariants(v)
        self.assertTrue(any("R3" in b for b in bad), bad)

    def test_kills_without_damage_is_caught(self):
        """A combat report that stops decoding while the kill timeline works."""
        v = dict(HEALTHY, damage_dealt=0.0)
        bad = guard.invariants(v)
        self.assertTrue(any("R5" in b for b in bad), bad)

    def test_no_players_is_caught(self):
        bad = guard.invariants(dict(HEALTHY, players=0))
        self.assertTrue(any("R4" in b for b in bad), bad)

    def test_kills_need_not_equal_deaths(self):
        """Resurrection breaks that equality on correct data; the measurement
        is in check_metrics_baseline's module docstring."""
        self.assertEqual(guard.invariants(dict(HEALTHY, kills=150, deaths=151)), [])

    def test_a_zero_kill_fixture_is_not_a_violation(self):
        """The three small fixtures have 1 player and no kills."""
        v = dict(HEALTHY, kills=0, deaths=0, damage_dealt=0.0, players=1,
                 combat_players=1, rounds_rpc=7, rounds_objective=7,
                 team_score={"Blue": 6, "Red": 1}, economy_rounds=7)
        self.assertEqual(guard.invariants(v), [])


class DriftTests(unittest.TestCase):
    def test_absence_is_distinct_from_null_and_the_display_placeholder(self):
        for value in (None, "<absent>"):
            with self.subTest(value=value):
                present = {"kills": value}
                self.assertTrue(guard.compare("13.02", {}, present))
                self.assertTrue(guard.compare("13.02", present, {}))
                self.assertEqual(guard.compare("13.02", present, present), [])

    def test_identical_runs_do_not_drift(self):
        self.assertEqual(guard.compare("13.02", HEALTHY, HEALTHY), [])

    def test_equal_numbers_with_different_json_types_drift(self):
        for key, got, want in (("kills", 1, True), ("damage_dealt", 0.0, 0),
                               ("team_score", {"Blue": 1}, {"Blue": True}),
                               ("team_score", {"Blue": 1}, {"Blue": 1.0})):
            with self.subTest(key=key, want=want):
                drift = guard.compare("13.02", {key: got}, {key: want})
                self.assertEqual(len(drift), 1)
                self.assertIn(key, drift[0])

    def test_a_changed_value_is_named_with_both_sides(self):
        got = dict(HEALTHY, kills=150)
        drift = guard.compare("13.02", got, HEALTHY)
        self.assertEqual(len(drift), 1)
        self.assertIn("kills", drift[0])
        self.assertIn("150", drift[0])
        self.assertIn("151", drift[0])

    def test_a_key_appearing_or_vanishing_is_drift(self):
        """A metric that stops being extracted must not read as unchanged."""
        got = copy.deepcopy(HEALTHY)
        del got["shot_rays"]
        drift = guard.compare("13.02", got, HEALTHY)
        self.assertTrue(any("shot_rays" in d and "absent" in d for d in drift), drift)


class UpdateScopeTests(unittest.TestCase):
    """A scoped `--update --only X` keeps every other build pinned; only a
    full run replaces the set (see `merged_metrics`)."""

    STORED = {"12.10": {"kills": 1}, "13.02": {"kills": 2}}

    def test_a_scoped_update_replaces_only_the_build_it_looked_at(self):
        merged = guard.merged_metrics(self.STORED, {"13.02": {"kills": 9}},
                                      only=["13.02"])
        self.assertEqual(merged, {"12.10": {"kills": 1}, "13.02": {"kills": 9}})

    def test_an_unscoped_update_replaces_the_whole_set(self):
        """A full run alone may retire a build: merging would keep one pinned
        after it left REPLAYS and fail every later run."""
        merged = guard.merged_metrics(self.STORED, {"13.02": {"kills": 9}},
                                      only=None)
        self.assertEqual(sorted(merged), ["13.02"])


class WiringTests(unittest.TestCase):
    def setUp(self):
        self.enterContext(mock.patch.object(guard, "COMPUTE_METRICS", Path("compute_metrics.py")))

    def test_bad_metrics_json_is_a_metrics_failure(self):
        for text, reason in (
                ("null", "JSON object"),
                ('{"kills": 1, "kills": 2}', "duplicate JSON key"),
                ('{"damage_dealt": NaN}', "nonfinite JSON value"),
                ('{"damage_dealt": Infinity}', "nonfinite JSON value"),
                ('{"damage_dealt": -Infinity}', "nonfinite JSON value"),
                ('{"damage_dealt": 1e309}', "nonfinite JSON value")):
            with self.subTest(text=text), \
                    mock.patch.object(guard.sc, "run", return_value=(0, "")), \
                    mock.patch.object(Path, "read_text", return_value=text):
                data, stage, why = guard.run_pipeline(
                    Path("vrfkit"), Path("m.vrf"), Path("e"), Path("b"))
                self.assertIsNone(data)
                self.assertEqual(stage, "metrics")
                self.assertIn(reason, why)

    def test_a_stage_that_fails_or_times_out_is_a_controlled_stage_error(self):
        for effect, stage, why in (([(0, ""), (3, "a\nboom")], "bundle", "rc=3: a | boom"),
                                   (subprocess.TimeoutExpired("x", 1), "export",
                                    "timeout after 1800 seconds")):
            with self.subTest(why=why), mock.patch.object(guard.sc, "run", side_effect=effect):
                got = guard.run_pipeline(Path("vrfkit"), Path("m.vrf"), Path("e"), Path("b"))
            self.assertEqual(got, (None, stage, why))

    def test_no_build_points_at_the_directory_the_game_rotates(self):
        """Saved\\Demos is VALORANT's own, and the game rotates it."""
        for build, path in guard.REPLAYS.items():
            self.assertNotIn("Saved\\Demos", path, f"{build} points at Saved\\Demos")


class BaselineJsonTests(TempDirTestCase):
    """Baseline JSON is strict, including the default REPLAYS loaded at import."""

    def test_load_replays_rejects_duplicate_keys_and_nonfinite_numbers(self):
        baseline = self.tmp() / "baseline.json"
        baseline.write_text('{"replays": {"a": "x.vrf"}}', encoding="utf-8")
        self.assertEqual(guard.load_replays(baseline), {"a": "x.vrf"})
        for text, reason in (
                ('{"replays": {"a": "x.vrf"}, "replays": {"b": "y.vrf"}}',
                 "duplicate JSON key"),
                ('{"replays": {"a": "x.vrf", "a": "y.vrf"}}', "duplicate JSON key"),
                ('{"replays": {"a": "x.vrf"}, "x": NaN}', "nonfinite JSON value"),
                ('{"replays": {"a": "x.vrf"}, "x": 1e309}', "nonfinite JSON value")):
            with self.subTest(text=text):
                baseline.write_text(text, encoding="utf-8")
                with self.assertRaisesRegex(ValueError, reason):
                    guard.load_replays(baseline)

    def test_invalid_default_does_not_prevent_a_valid_custom_baseline(self):
        with mock.patch.object(Path, "read_text", return_value='{"replays": []}'):
            module = load_isolated_guard("isolated_metrics")
        custom = self.tmp() / "custom.json"
        with self.assertRaisesRegex(ValueError, "replays"):
            module.load_replays(custom)
        custom.write_text('{"replays": {"test": "one.vrf"}}', encoding="utf-8")
        self.assertEqual(module.load_replays(custom), {"test": "one.vrf"})


#: A raw `compute_metrics.py` output shaped like the valplay JSON `extract()`
#: reads (nested dicts, `per_player` maps), pinning the mapping into the
#: flattened keys `HEALTHY` starts from. `extract()` rejects a missing section
#: or key and a wrong container type with ValueError, and `_sum` refuses a
#: per-player counter a player lacks or that is not a count.
RAW_METRICS = {
    "combat": {
        "per_player": {
            "p1": {"kills": 5, "deaths": 3, "assists": 1, "headshots": 2,
                    "damage_dealt": 501.5},
            "p2": {"kills": 2, "deaths": 4, "assists": 0, "headshots": 0,
                    "damage_dealt": 88.25},
        },
    },
    "tactical": {
        "per_player": {
            "p1": {"first_bloods": 1, "trade_kills": 0},
            "p2": {"first_bloods": 0, "trade_kills": 2},
        },
    },
    "rounds": {"round_count": 6, "client_round_start_events": 6},
    "objective": {"round_count": 6, "team_score": {"Blue": 4, "Red": 2}},
    "objective_detail": {"plant_count": 3, "defuse_count": 1},
    "players": ["p1", "p2"],
    "kast": {"per_player": {"p1": {"kast_rounds": 5}, "p2": {"kast_rounds": 4}}},
    "ultimate": {"total_casts": 2},
    "weapons": {"distinct_weapons": 3,
                "shots_by_weapon": {"Vandal": 30, "Classic": 12}},
    "shot_rays": {"ray_count": 41},
    "ability_usage": {"ability_spawn_count": 9},
    "movement_summary": {"movement_samples": 12345},
    "economy_detail": {"rounds": 6},
}


class ExtractShapeTests(unittest.TestCase):
    """`extract()`, the only code that reads valplay's real JSON shape, against
    one; every other test starts from the flattened `HEALTHY` dict."""

    def test_scalar_fields_are_read_from_their_nested_path(self):
        got = guard.extract(RAW_METRICS)
        self.assertEqual(got["rounds_rpc"], 6)
        self.assertEqual(got["rounds_objective"], 6)
        self.assertEqual(got["client_round_starts"], 6)
        self.assertEqual(got["team_score"], {"Blue": 4, "Red": 2})
        self.assertEqual(got["plants"], 3)
        self.assertEqual(got["defuses"], 1)
        self.assertEqual(got["players"], 2)
        self.assertEqual(got["combat_players"], 2)
        self.assertEqual(got["ultimate_casts"], 2)
        self.assertEqual(got["distinct_weapons"], 3)
        self.assertEqual(got["shot_rays"], 41)
        self.assertEqual(got["ability_spawns"], 9)
        self.assertEqual(got["movement_samples"], 12345)
        self.assertEqual(got["economy_rounds"], 6)

    def test_per_player_combat_fields_are_summed_across_players(self):
        got = guard.extract(RAW_METRICS)
        self.assertEqual(got["kills"], 7)       # 5 + 2
        self.assertEqual(got["deaths"], 7)      # 3 + 4
        self.assertEqual(got["assists"], 1)     # 1 + 0
        self.assertEqual(got["headshots"], 2)   # 2 + 0
        self.assertEqual(got["damage_dealt"], 589.75)  # 501.5 + 88.25

    def test_per_player_tactical_and_kast_fields_are_summed(self):
        got = guard.extract(RAW_METRICS)
        self.assertEqual(got["first_bloods"], 1)   # 1 + 0
        self.assertEqual(got["trade_kills"], 2)    # 0 + 2
        self.assertEqual(got["kast_rounds"], 9)    # 5 + 4

    def test_shots_are_summed_across_weapons_not_taken_from_distinct_weapons(self):
        """`shots` and `distinct_weapons` read different things off the same
        `weapons` block -- a copy/paste of one into the other would pass every
        other test here since both are small integers."""
        got = guard.extract(RAW_METRICS)
        self.assertEqual(got["shots"], 42)  # 30 + 12
        self.assertNotEqual(got["shots"], got["distinct_weapons"])

    def test_a_renamed_per_player_counter_is_an_error_not_a_zero(self):
        """A missing key, or a value that is not a count, must fail, never
        read as a plausible 0; a present 0 stays 0 (p2's assists above)."""
        for section, player, field in (("combat", "p2", "headshots"),
                                       ("tactical", "p1", "trade_kills"),
                                       ("kast", "p2", "kast_rounds")):
            for broken in ("renamed", None, "3"):
                with self.subTest(field=field, broken=broken):
                    raw = copy.deepcopy(RAW_METRICS)
                    stats = raw[section]["per_player"][player]
                    if broken == "renamed":
                        stats[field + "_renamed"] = stats.pop(field)
                    else:
                        stats[field] = broken
                    with self.assertRaisesRegex(ValueError, field):
                        guard.extract(raw)

    def test_a_player_with_no_combat_entry_does_not_crash_the_sum(self):
        """`_sum` walks `combat.per_player`, not `players` -- a player present
        in `players` but absent from `combat.per_player` (never fired a shot,
        never took damage) must not raise, and must not count."""
        raw = copy.deepcopy(RAW_METRICS)
        raw["players"].append("p3")
        got = guard.extract(raw)
        self.assertEqual(got["players"], 3)
        self.assertEqual(got["combat_players"], 2)  # p3 never joined combat
        self.assertEqual(got["kills"], 7)            # unchanged


_DELETE = object()


def mutated_metrics(path, value=_DELETE):
    metrics = copy.deepcopy(RAW_METRICS)
    node = metrics
    for key in path[:-1]:
        node = node[key]
    if value is _DELETE:
        del node[path[-1]]
    else:
        node[path[-1]] = value
    return metrics


class MalformedMetricsTests(TempDirTestCase):
    """Malformed metrics JSON is a per-replay failure, not an exception out of
    `run_one`; a bug inside `extract` itself still propagates."""

    def setUp(self):
        self.replay = self.tmp() / "match.vrf"
        self.replay.write_bytes(b"fixture")

    def assert_pipeline_failure(self, metrics):
        with mock.patch.object(guard, "run_pipeline",
                               return_value=(metrics, "ok", "")):
            build, values, err = guard.run_one("13.02", self.replay, Path("exe"))
        self.assertEqual((build, values), ("13.02", None))
        self.assertTrue(err.startswith("metrics.json: "), err)

    def test_missing_keys_are_per_replay_failures(self):
        for path in (("combat",), ("rounds", "round_count"),
                     ("combat", "per_player", "p1", "damage_dealt")):
            with self.subTest(path=path):
                self.assert_pipeline_failure(mutated_metrics(path))

    def test_wrong_container_types_are_per_replay_failures(self):
        for path, value in (
                (("combat",), []),
                (("combat", "per_player"), []),
                (("combat", "per_player", "p1"), None),
                (("players",), 3),
                (("rounds", "round_count"), True),
                (("objective", "round_count"), None),
                (("objective", "team_score", "Blue"), -1),
                (("combat", "per_player", "p1", "damage_dealt"), float("inf")),
                (("combat", "per_player", "p1", "damage_dealt"), 10**400),
                (("weapons", "shots_by_weapon"), []),
                (("objective", "team_score"), []),
                (("combat", "per_player", "p1", "damage_dealt"), "many"),
                (("weapons", "shots_by_weapon", "Vandal"), "many")):
            with self.subTest(path=path, value=value):
                self.assert_pipeline_failure(mutated_metrics(path, value))

    def test_zero_damage_retains_the_baseline_float_type(self):
        raw = copy.deepcopy(RAW_METRICS)
        raw["combat"]["per_player"].clear()
        self.assertIs(type(guard.extract(raw)["damage_dealt"]), float)

    def test_a_programmer_bug_inside_extract_is_not_masked(self):
        with mock.patch.object(guard, "extract", side_effect=TypeError("bug")), \
                mock.patch.object(guard, "run_pipeline",
                                  return_value=(copy.deepcopy(RAW_METRICS), "ok", "")):
            with self.assertRaisesRegex(TypeError, "bug"):
                guard.run_one("13.02", self.replay, Path("exe"))


#: Stand-ins for the three stages `run_one` shells out to: a file named
#: `export` run under `sys.executable` (see test_validate_corpus's
#: FAKE_VALIDATE_SCRIPT), and `.py` files patched onto `guard.BUNDLE_TOOL` /
#: `guard.COMPUTE_METRICS`.
FAKE_EXPORT_SCRIPT = '''\
import sys
from pathlib import Path
out = Path(sys.argv[sys.argv.index("--out") + 1])
out.mkdir(parents=True, exist_ok=True)
print("export ok")
'''

FAKE_BUNDLE_SCRIPT = '''\
import sys
from pathlib import Path
out = Path(sys.argv[sys.argv.index("-o") + 1])
if out.resolve() == Path(sys.argv[1]).resolve():
    raise SystemExit("the bundle would overwrite its own input")
out.mkdir(parents=True, exist_ok=True)
print("bundle ok")
'''

#: Copies the metrics.json the test staged (its path in an inherited
#: environment variable) to `-o`, so one fake plays every scenario.
FAKE_METRICS_SCRIPT = '''\
import os
import shutil
import sys
from pathlib import Path
staged = Path(os.environ["VRFKIT_TEST_DESIRED_METRICS"])
out = Path(sys.argv[sys.argv.index("-o") + 1])
shutil.copyfile(staged, out)
print("metrics ok")
'''


class RunOneScratchTests(TempDirTestCase):
    """The scratch prefix is fixed, so a custom baseline build key is data,
    never a path component."""

    def setUp(self):
        self.replay = self.tmp() / "match.vrf"
        self.replay.write_bytes(b"fixture")

    def test_a_build_name_with_a_path_separator_does_not_change_the_scratch_path(self):
        with mock.patch.object(guard.tempfile, "tempdir", str(self.tmp())), \
                mock.patch.object(guard, "run_pipeline",
                                  return_value=(copy.deepcopy(RAW_METRICS), "ok", "")):
            build, values, err = guard.run_one("a/b", self.replay, Path("exe"))
        self.assertEqual((build, err), ("a/b", ""))
        self.assertEqual(values, guard.extract(RAW_METRICS))

    def test_a_scratch_directory_failure_is_a_per_build_failure(self):
        with mock.patch.object(guard.tempfile, "mkdtemp",
                               side_effect=OSError("no space")):
            build, values, err = guard.run_one("13.02", self.replay, Path("exe"))
        self.assertEqual((build, values), ("13.02", None))
        self.assertIn("no space", err)


class MainWiringTests(TempDirTestCase):
    """`main()` must call the pure functions above and act on them before
    deciding an exit code."""

    def setUp(self):
        self.root = self.tmp()
        (self.root / "export").write_text(FAKE_EXPORT_SCRIPT, encoding="utf-8")
        self.bundle_tool = self.root / "fake_bundle.py"
        self.bundle_tool.write_text(FAKE_BUNDLE_SCRIPT, encoding="utf-8")
        self.compute_metrics = self.root / "fake_compute_metrics.py"
        self.compute_metrics.write_text(FAKE_METRICS_SCRIPT, encoding="utf-8")

        self.replay = self.root / "match.vrf"
        self.replay.write_bytes(b"not a real replay")

        self.enterContext(mock.patch.multiple(guard, BUNDLE_TOOL=self.bundle_tool,
                                              COMPUTE_METRICS=self.compute_metrics,
                                              REPLAYS={"test": str(self.replay)}))
        self.enterContext(contextlib.chdir(self.root))

    def stage_metrics(self, metrics: dict) -> None:
        staged = self.root / "desired_metrics.json"
        staged.write_text(json.dumps(metrics), encoding="utf-8")
        os.environ["VRFKIT_TEST_DESIRED_METRICS"] = str(staged)
        self.addCleanup(os.environ.pop, "VRFKIT_TEST_DESIRED_METRICS", None)

    def run_main(self, extra_args=()):
        code, out, _ = run_cli(guard.main, "--exe", sys.executable, "--only", "test", "--jobs", "1",
                               *extra_args, prog="check_metrics_baseline.py", merged=True)
        return code, out

    def test_a_healthy_run_matching_the_baseline_exits_zero(self):
        self.stage_metrics(RAW_METRICS)
        baseline = self.root / "baseline.json"
        baseline.write_text(json.dumps(
            {"metrics": {"test": guard.extract(RAW_METRICS)}}), encoding="utf-8")

        code, output = self.run_main(["--baseline", str(baseline)])

        self.assertEqual(code, 0, output)

    def test_mixed_known_and_unknown_builds_fail_before_running_or_pinning(self):
        baseline = self.root / "baseline.json"
        original = b'{"metrics": {}}'
        baseline.write_bytes(original)
        with mock.patch.object(guard, "ThreadPoolExecutor") as workers:
            code, output = self.run_main(["--baseline", baseline, "--update",
                                          "--only", "unknown-b", "--only", "unknown-a"])
        self.assertEqual(code, 2, output)
        self.assertIn("unknown-a, unknown-b", output)
        workers.assert_not_called()
        self.assertEqual(baseline.read_bytes(), original)

    def test_an_invariant_violation_fails_the_run_and_refuses_to_update(self):
        """The headline case: R1/R2 fire (see `InvariantTests`), and `main()`
        must both exit non-zero AND leave the baseline untouched under
        `--update` -- pinning a broken run would make the NEXT clean run look
        like drift instead of a fix."""
        broken = dict(RAW_METRICS)
        broken["objective"] = {"round_count": 0, "team_score": {}}
        broken["economy_detail"] = {"rounds": 0}
        self.stage_metrics(broken)
        baseline = self.root / "baseline.json"
        original = json.dumps({"metrics": {}})
        baseline.write_text(original, encoding="utf-8")

        code, output = self.run_main(["--baseline", str(baseline), "--update"])

        self.assertEqual(code, 1, output)
        self.assertIn("R1", output)
        self.assertIn("baseline NOT updated", output)
        self.assertEqual(baseline.read_text(encoding="utf-8"), original,
                         "a broken run must not be pinned")

    def test_a_build_that_did_not_finish_is_not_pinned(self):
        baseline = self.root / "baseline.json"
        original = json.dumps({"metrics": {}})
        baseline.write_text(original, encoding="utf-8")
        with mock.patch.object(guard, "_run_builds", return_value=({}, ["test: export exited 1"])):
            code, output = self.run_main(["--baseline", str(baseline), "--update"])
        self.assertEqual(code, 1, output)
        self.assertIn("export exited 1", output)
        self.assertEqual(baseline.read_text(encoding="utf-8"), original)

    def test_drift_from_the_baseline_fails_the_run(self):
        self.stage_metrics(RAW_METRICS)
        stored = guard.extract(RAW_METRICS)
        stored = dict(stored, kills=stored["kills"] + 1000)
        baseline = self.root / "baseline.json"
        baseline.write_text(json.dumps({"metrics": {"test": stored}}),
                            encoding="utf-8")

        code, output = self.run_main(["--baseline", str(baseline)])

        self.assertEqual(code, 1, output)
        self.assertIn("drifted", output)
        self.assertIn("kills", output)

    def test_a_renamed_per_player_counter_fails_the_pipeline(self):
        """Reported like any other failed stage, with the counter named,
        not read as 0 and compared with the baseline."""
        renamed = copy.deepcopy(RAW_METRICS)
        renamed["combat"]["per_player"]["p1"]["kill_count"] = (
            renamed["combat"]["per_player"]["p1"].pop("kills"))
        self.stage_metrics(renamed)
        baseline = self.root / "baseline.json"
        baseline.write_text(json.dumps({"metrics": {"test": guard.extract(RAW_METRICS)}}),
                            encoding="utf-8")

        code, output = self.run_main(["--baseline", str(baseline)])

        self.assertEqual(code, 1, output)
        self.assertIn("PIPELINE FAILED", output)
        self.assertIn("'kills'", output)

    def run_custom(self, *args, encoding=None):
        code, out, _ = run_cli(guard.main, "--exe", sys.executable, "--jobs", "1", *args,
                               prog="check_metrics_baseline.py", merged=True, encoding=encoding)
        return code, out

    def test_a_custom_baseline_supplies_its_own_replays(self):
        self.stage_metrics(RAW_METRICS)
        baseline = self.root / "custom.json"
        baseline.write_text(json.dumps({"replays": {"custom": str(self.replay)},
                                        "metrics": {"custom": guard.extract(RAW_METRICS)}}),
                            encoding="utf-8")
        # The module default names only "test": before the fix `--only custom` was unknown.
        code, output = self.run_custom("--baseline", str(baseline), "--only", "custom")
        self.assertEqual(code, 0, output)
        self.assertIn("custom", output)
        code, output = self.run_custom("--baseline", str(baseline), "--only", "test")
        self.assertEqual(code, 2, output)
        self.assertIn("unknown build(s): test; known: ['custom']", output)

    def test_update_pins_the_replays_of_the_baseline_it_was_given(self):
        self.stage_metrics(RAW_METRICS)
        baseline = self.root / "custom.json"
        replays = {"custom": str(self.replay)}
        for document in ({"replays": replays}, {"replays": replays, "metrics": {}}):
            with self.subTest(document=document):
                baseline.write_text(json.dumps(document), encoding="utf-8")
                code, output = self.run_custom("--baseline", str(baseline), "--update")
                self.assertEqual(code, 0, output)
                written = json.loads(baseline.read_bytes())
                self.assertEqual(written["replays"], replays)
                self.assertEqual(set(written["metrics"]), {"custom"})

    def test_update_cannot_pin_invalid_replay_names_even_outside_the_selection(self):
        baseline = self.root / "replays.json"
        # The exporter is allowed to read files without an extension, but a
        # replay label saved in a metrics baseline must pass its schema check.
        bad = self.root / "wrong.bin"
        bad.write_bytes(self.replay.read_bytes())
        for name, label in (("test", str(bad)), ("other", "bad.zip"),
                            ("other", ""), ("other", "directory.vrf\\")):
            replays = {"test": str(self.replay), name: label}
            original = json.dumps({"replays": replays, "metrics": {name: HEALTHY}}).encode()
            baseline.write_bytes(original)
            with self.subTest(name=name, label=label), mock.patch.object(
                    guard, "run_pipeline", return_value=(RAW_METRICS, "ok", "")) as run:
                code, output = self.run_main(["--baseline", baseline, "--update"])
                self.assertEqual(code, 2, output)
                self.assertIn(f"replays.{name} must name a .vrf file", output)
                run.assert_not_called()
                self.assertEqual(baseline.read_bytes(), original)

    def test_scoped_update_refuses_invalid_unselected_stored_records(self):
        replays = {"test": str(self.replay), "other": str(self.replay)}
        baseline = self.root / "bad.json"
        for build, record in (
                ("other", dict(HEALTHY, kills=True)), ("other", dict(HEALTHY, kills=1.0)),
                ("other", dict(HEALTHY, damage_dealt=0)), ("other", dict(HEALTHY, damage_dealt=True)),
                ("other", dict(HEALTHY, team_score={"Blue": 6})),
                ("other", dict(HEALTHY, team_score={"Blue": 6, "Red": 0, "Green": 0})),
                ("other", dict(HEALTHY, team_score={"Blue": True, "Red": 5})),
                ("other", dict(HEALTHY, team_score=[])),
                ("other", {k: v for k, v in HEALTHY.items() if k != "shot_rays"}),
                ("other", dict(HEALTHY, extra=1)), ("ghost", HEALTHY)):
            with self.subTest(build=build, record=record), mock.patch.object(guard, "ThreadPoolExecutor") as workers:
                original = json.dumps({"replays": replays, "metrics": {build: record}}).encode()
                baseline.write_bytes(original)
                code, output = self.run_main(["--baseline", baseline, "--update"])
                self.assertEqual(code, 2, output)
                self.assertIn(f"metrics.{build}", output)
                self.assertEqual(baseline.read_bytes(), original)
                workers.assert_not_called()

    def test_scoped_update_keeps_valid_unselected_records_and_repairs_the_target(self):
        baseline = self.root / "keep.json"
        replays = {"test": str(self.replay), "other": str(self.replay)}
        stored = {"test": {"kills": False}, "other": HEALTHY}
        baseline.write_text(json.dumps({"replays": replays, "metrics": stored}), encoding="utf-8")
        with mock.patch.object(guard, "run_pipeline", return_value=(RAW_METRICS, "ok", "")):
            code, output = self.run_main(["--baseline", baseline, "--update"])
        self.assertEqual(code, 0, output)
        written = json.loads(baseline.read_text(encoding="utf-8"))
        self.assertEqual(written["metrics"], {"test": guard.extract(RAW_METRICS), "other": HEALTHY})

    def test_matching_single_team_scores_cannot_pass_as_a_healthy_run(self):
        fresh = copy.deepcopy(RAW_METRICS)
        fresh["objective"]["team_score"] = {"Blue": 6}
        baseline = self.root / "missing_team.json"
        baseline.write_text(json.dumps({"metrics": {"test": guard.extract(fresh)}}), encoding="utf-8")
        with mock.patch.object(guard, "run_pipeline", return_value=(fresh, "ok", "")):
            code, output = self.run_main(["--baseline", baseline])
        self.assertEqual(code, 1, output)
        self.assertIn("team_score", output)

    def test_scoped_update_cannot_preserve_an_invariant_breach(self):
        baseline = self.root / "bad_old_score.json"
        replays = {"test": str(self.replay), "other": str(self.replay)}
        original = json.dumps({"replays": replays, "metrics": {"other": dict(HEALTHY, rounds_rpc=0)}})
        baseline.write_text(original, encoding="utf-8")
        with mock.patch.object(guard, "run_pipeline", return_value=(RAW_METRICS, "ok", "")) as work:
            code, output = self.run_main(["--baseline", baseline, "--update"])
        self.assertEqual(code, 2, output)
        self.assertIn("R2", output)
        self.assertEqual(baseline.read_text(encoding="utf-8"), original)
        work.assert_not_called()

    def test_update_refuses_a_malformed_fresh_team_score_shape(self):
        fresh = copy.deepcopy(RAW_METRICS)
        fresh["objective"]["team_score"] = {"Blue": 6}
        original = json.dumps({"metrics": {"test": guard.extract(RAW_METRICS)}})
        baseline = self.root / "fresh.json"
        baseline.write_text(original, encoding="utf-8")
        with mock.patch.object(guard, "run_pipeline", return_value=(fresh, "ok", "")):
            code, output = self.run_main(["--baseline", baseline, "--update"])
        self.assertEqual(code, 1, output)
        self.assertIn("team_score", output)
        self.assertEqual(baseline.read_text(encoding="utf-8"), original)

    def test_a_stored_windows_label_resolves_by_separator_without_rewriting_its_key(self):
        """Resolve the pinned directory separately from the bare replay root."""
        self.stage_metrics(RAW_METRICS)
        corpus = self.root / "vrfkit" / "baseline-corpora" / "build_test"
        corpus.mkdir(parents=True)
        (corpus / "match.vrf").write_bytes(b"not a real replay")
        label = r"%VRFKIT_SYNTHETIC_ROOT%\vrfkit\baseline-corpora\build_test\match.vrf"
        baseline = self.root / "custom.json"
        baseline.write_text(json.dumps({"replays": {"test": label}, "metrics": {}}),
                            encoding="utf-8")
        with mock.patch.dict(os.environ, {"VRFKIT_SYNTHETIC_ROOT": str(self.root),
                                          "VRFKIT_CORPUS_DIR": str(self.root / "other")}):
            code, output = self.run_custom("--baseline", str(baseline), "--update")
        self.assertEqual(code, 0, output)
        written = json.loads(baseline.read_text(encoding="utf-8"))
        self.assertEqual(written["replays"], {"test": label})
        self.assertEqual(set(written["metrics"]), {"test"})

    def test_update_writes_and_reports_an_unencodable_path_on_a_strict_console(self):
        self.stage_metrics(RAW_METRICS)
        baseline = self.root / "baseline-\uacb0\uacfc.json"
        code, output = self.run_custom(
            "--baseline", str(baseline), "--only", "test", "--update", encoding="cp1252")
        self.assertEqual(code, 0, output)
        self.assertTrue(baseline.is_file())
        self.assertIn("\\uacb0\\uacfc.json", output)

    def test_a_baseline_without_replays_falls_back_to_the_default_map(self):
        self.stage_metrics(RAW_METRICS)
        baseline = self.root / "fresh.json"   # not yet written: --update creates it
        code, output = self.run_custom("--baseline", str(baseline), "--only", "test", "--update")
        self.assertEqual(code, 0, output)
        self.assertEqual(json.loads(baseline.read_text(encoding="utf-8"))["replays"],
                         {"test": str(self.replay)})

    def test_a_malformed_replays_map_is_refused_not_ignored(self):
        for bad in ([], {}, {"a": 3}, "x"):
            baseline = self.root / "bad.json"
            baseline.write_text(json.dumps({"replays": bad, "metrics": {}}), encoding="utf-8")
            with self.subTest(replays=bad):
                code, output = self.run_custom("--baseline", str(baseline))
                self.assertEqual(code, 2, output)
                self.assertIn("`replays` must map build to a replay path", output)
        baseline.write_text("[1]", encoding="utf-8")
        code, output = self.run_custom("--baseline", str(baseline))
        self.assertEqual(code, 2, output)
        self.assertIn("is not a JSON object", output)

    def test_a_build_without_a_replay_path_fails_instead_of_crashing(self):
        baseline = self.root / "custom.json"
        baseline.write_text(json.dumps({"replays": {"custom": ""}, "metrics": {}}), encoding="utf-8")
        code, output = self.run_custom("--baseline", str(baseline))
        self.assertEqual(code, 1, output)
        self.assertIn("no replay path is configured", output)
        self.assertNotIn("Traceback", output)
        self.assertEqual(guard.run_one("b", None, Path("exe"))[1:], (None, "no replay path is configured for this build"))

    def test_invalid_jobs_fail_before_starting_workers(self):
        for jobs in ("0", "-1"):
            with self.subTest(jobs=jobs), mock.patch.object(guard, "ThreadPoolExecutor") as pool:
                with self.assertRaises(SystemExit) as raised:
                    self.run_main(["--jobs", jobs, "--baseline", str(self.root / "new.json"), "--update"])
                self.assertEqual(raised.exception.code, 2)
                pool.assert_not_called()

    def test_a_missing_baseline_fails_before_running_pipelines(self):
        self.stage_metrics(RAW_METRICS)
        baseline = self.root / "does-not-exist.json"
        with mock.patch.object(guard, "run_pipeline",
                               return_value=(None, "export", "should not run")) as run:
            code, output = self.run_main(["--baseline", str(baseline)])
        self.assertEqual(code, 2, output)
        self.assertIn("baseline not found", output)
        run.assert_not_called()

    def test_missing_metrics_is_an_input_error_before_measuring(self):
        baseline = self.root / "baseline.json"
        for stored in ({"replays": {"custom": str(self.replay)}}, {}):
            with self.subTest(stored=stored), mock.patch.object(
                    guard, "run_pipeline", return_value=(copy.deepcopy(RAW_METRICS), "ok", "")) as run:
                baseline.write_text(json.dumps(stored), encoding="utf-8")
                code, output = self.run_custom("--baseline", str(baseline))
                run.assert_not_called()
                self.assertEqual(code, 2, output)
                self.assertIn("missing metrics", output)
                self.assertEqual(json.loads(baseline.read_bytes()), stored)

    def test_explicit_empty_metrics_is_drift(self):
        self.stage_metrics(RAW_METRICS)
        baseline = self.root / "baseline.json"
        baseline.write_text('{"metrics":{}}', encoding="utf-8")
        code, output = self.run_custom("--baseline", str(baseline))
        self.assertEqual(code, 1, output)
        self.assertIn("absent from the baseline", output)

    def test_malformed_baseline_metrics_shape_is_refused_not_rewritten(self):
        self.stage_metrics(RAW_METRICS)
        for bad in ('{"metrics": []}', '{"metrics": null}',
                    '{"metrics": {"test": []}}',
                    '{"metrics": {"test": {"kills": 1}, "test": {"kills": 2}}}'):
            baseline = self.root / "bad.json"
            for extra in ((), ("--update",)):
                with self.subTest(bad=bad, extra=extra):
                    baseline.write_text(bad, encoding="utf-8")
                    code, output = self.run_custom("--baseline", str(baseline), *extra)
                    self.assertEqual(code, 2, output)
                    self.assertNotIn("Traceback", output)
                    self.assertEqual(baseline.read_text(encoding="utf-8"), bad)

    def test_a_replay_that_does_not_exist_fails_the_pipeline(self):
        guard.REPLAYS = {"test": str(self.root / "missing.vrf")}
        baseline = self.root / "baseline.json"
        baseline.write_text(json.dumps({"metrics": {}}), encoding="utf-8")

        code, output = self.run_main(["--baseline", str(baseline)])

        self.assertEqual(code, 1, output)
        self.assertIn("did not complete the pipeline", output)
        self.assertIn("replay not found", output)


class ValplayEnvTests(TempDirTestCase):
    def _run(self, env):
        root = self.tmp()
        (root / "pipeline/metrics").mkdir(parents=True)
        (root / "pipeline/metrics/compute_metrics.py").touch()
        with mock.patch.dict(os.environ, {} if env is None else {"VRFKIT_VALPLAY_DIR": env},
                             clear=env is None), contextlib.chdir(root):
            mod = load_isolated_guard("iso_metrics")
            build = next(iter(mod.REPLAYS))
            with mock.patch.object(mod, "ThreadPoolExecutor") as pool:
                code, out, _ = run_cli(mod.main, "--exe", sys.executable, "--update",
                                       "--baseline", root / "b.json", "--jobs", "1",
                                       "--only", build, prog="check_metrics_baseline.py",
                                       merged=True)
        return code, out, pool

    def test_valplay_env_blank_rejects_cwd_decoy_but_dot_is_valid(self):
        for env, expected in ((None, 2), ("", 2), ("   ", 2), (".", 0)):
            with self.subTest(env=env):
                code, out, pool = self._run(env)
                self.assertEqual((code, pool.called), (expected, expected == 0), out)
                if expected == 2:
                    self.assertEqual(out.strip(), "set VRFKIT_VALPLAY_DIR to the valplay checkout root")
