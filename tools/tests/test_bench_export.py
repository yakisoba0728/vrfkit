"""Guards for the benchmark harness's judgement.

Timing is noisy and the harness cannot change that. What it must not do is turn
noise into a verdict, or let a genuinely faster run pass silently -- a run well
under the baseline means the baseline is stale, which is the same problem as a
regression pointed the other way.
"""
import json
import os
import subprocess
import unittest
from pathlib import Path
from unittest import mock


from support import TempDirTestCase, denied_stat, run_cli
import summary_counters as sc
import bench_export as bench
import check_baseline_schemas as schemas


class CompareTests(unittest.TestCase):
    TOL = 0.20

    def test_the_same_time_is_ok(self):
        verdict, ratio = bench.compare(1.0, 1.0, self.TOL)
        self.assertEqual(verdict, "ok")
        self.assertAlmostEqual(ratio, 1.0)

    def test_noise_inside_the_tolerance_is_ok(self):
        for measured in (1.19, 0.81):
            self.assertEqual(bench.compare(measured, 1.0, self.TOL)[0], "ok")

    def test_past_the_tolerance_is_a_regression(self):
        verdict, ratio = bench.compare(1.5, 1.0, self.TOL)
        self.assertEqual(verdict, "slower")
        self.assertAlmostEqual(ratio, 1.5)

    def test_well_under_the_baseline_is_reported_not_ignored(self):
        """Faster than recorded means the baseline no longer describes the code."""
        self.assertEqual(bench.compare(0.5, 1.0, self.TOL)[0], "faster")

    def test_a_zero_baseline_is_an_error(self):
        with self.assertRaises(ValueError):
            bench.compare(1.0, 0.0, self.TOL)

    def test_nonfinite_or_nonpositive_timings_are_not_verdicts(self):
        for bad in (float("nan"), float("inf"), -float("inf"), 0.0, -1.0, True, 10**500):
            for measured, baseline in ((bad, 1.0), (1.0, bad)):
                with self.subTest(measured=measured, baseline=baseline):
                    with self.assertRaises(ValueError):
                        bench.compare(measured, baseline, self.TOL)

    def test_invalid_tolerance_cannot_disable_regression_detection(self):
        for bad in (float("nan"), float("inf"), -float("inf"), -0.01, 1.0, True, 10**500):
            with self.subTest(tolerance=bad):
                with self.assertRaises(ValueError):
                    bench.compare(10.0, 1.0, bad)

    def test_zero_tolerance_and_exact_boundaries_remain_valid(self):
        self.assertEqual(bench.compare(1.0, 1.0, 0.0)[0], "ok")
        for measured in (0.8, 1.2):
            self.assertEqual(bench.compare(measured, 1.0, 0.2)[0], "ok")


class MainTests(TempDirTestCase):
    """What `--update` writes, checked against the validator that reads it,
    and what a run compares against."""

    def test_each_export_and_its_staging_sibling_share_a_private_root(self):
        roots = []

        def export(_exe, _replay, out, checkpoints, *, timeout):
            self.assertEqual(out.name, "export")
            self.assertFalse(out.exists())
            roots.append(out.parent)
            (out.parent / "sibling").mkdir()
            return 0, ""

        with mock.patch.object(bench.sc, "export_or_exit", side_effect=export):
            bench.time_export(Path("vrfkit"), Path("test.vrf"), 2, True)
        self.assertEqual(len(set(roots)), 2)
        self.assertFalse(any(p.exists() for p in roots))

    def setUp(self):
        self.root = self.tmp()
        self.exe = self.root / "vrfkit"
        self.exe.write_bytes(b"exe")
        self.baseline = self.root / "bench.json"

    def replay(self, name: str) -> Path:
        path = self.root / name
        path.write_bytes(b"replay")
        return path

    def cli(self, replay: Path, extra, encoding=None):
        return run_cli(lambda: sc.run_baseline_cli(bench.main),
                       "--exe", self.exe, "--replay", replay, "--baseline", self.baseline,
                       "--repeats", "1", *extra, prog="bench_export.py", merged=True,
                       encoding=encoding)[:2]

    def run_bench(self, replay: Path, extra=(), seconds=1.0, encoding=None) -> tuple[int, str]:
        with mock.patch.object(bench, "time_export", return_value=[seconds]):
            return self.cli(replay, extra, encoding)

    def read(self) -> dict:
        return json.loads(self.baseline.read_text(encoding="utf-8"))

    def test_each_mode_records_its_own_slot_beside_the_other(self):
        """`export_checkpoints` is recorded only beside an `export` slot for the
        same replay: bench.json without `export` fails check_baseline_schemas."""
        cp_update = ["--checkpoints", "--update"]
        code, output = self.run_bench(self.replay("m.vrf"), cp_update)  # no bench.json
        self.assertEqual((code, self.baseline.exists()), (2, False), output)
        self.assertEqual(self.run_bench(self.replay("m.vrf"), ["--update"])[0], 0)
        self.assertEqual(self.read(), {"export": 1.0, "replay": "m.vrf"})
        self.assertEqual(schemas.validate_bench_baseline(self.baseline, self.read()), [])
        self.run_bench(self.replay("m.vrf"), cp_update, seconds=2.5)
        both = {"export": 1.0, "export_checkpoints": 2.5, "replay": "m.vrf"}
        self.assertEqual(self.read(), both)
        self.assertEqual(schemas.validate_bench_baseline(self.baseline, self.read()), [])
        code, output = self.run_bench(self.replay("new.vrf"), cp_update)  # another replay
        self.assertEqual((code, self.read()), (2, both), output)
        self.assertIn("--update without --checkpoints", output)

    def test_a_timing_is_never_kept_beside_another_replay_or_an_unknown_key(self):
        """A timing next to a replay it did not time is a plausible number
        for a measurement that never happened."""
        for replay, stored, want in (
                ("new.vrf", {"export": 1.0, "export_checkpoints": "bad", "replay": "old.vrf"},
                 {"export": 7.5, "replay": "new.vrf"}),
                ("m.vrf", {"export": 1.0, "replay": "m.vrf", "export_debug": 2.0},
                 {"export": 7.5, "replay": "m.vrf"})):
            with self.subTest(replay=replay):
                self.baseline.write_text(json.dumps(stored), encoding="utf-8")
                self.run_bench(self.replay(replay), ["--update"], seconds=7.5)
                self.assertEqual(self.read(), want)

    def test_update_rejects_an_invalid_other_slot_instead_of_copying_it(self):
        for extra, key, other in ((("--update",), "export", "export_checkpoints"),
                                  (("--checkpoints", "--update"), "export_checkpoints", "export")):
            for bad in (0.0, -1.0, True, 2, "2.0", None, [1.0]):
                with self.subTest(extra=extra, bad=bad):
                    self.baseline.write_text(json.dumps({key: 1.0, other: bad, "replay": "m.vrf"}),
                                             encoding="utf-8")
                    original = self.baseline.read_bytes()
                    with mock.patch.object(bench, "time_export", return_value=[2.0]) as timed:
                        code, output = self.cli(self.replay("m.vrf"), extra)
                    self.assertEqual((code, self.baseline.read_bytes()), (2, original), output)
                    self.assertIn("positive and finite", output)
                    timed.assert_not_called()

    def test_checkpoints_update_requires_export_and_replaces_only_the_measured_slot(self):
        self.baseline.write_text(json.dumps({"export_checkpoints": 2.0, "replay": "m.vrf"}),
                                 encoding="utf-8")
        original = self.baseline.read_bytes()
        with mock.patch.object(bench, "time_export", return_value=[3.0]) as timed:
            code, output = self.cli(self.replay("m.vrf"), ["--checkpoints", "--update"])
        self.assertEqual((code, self.baseline.read_bytes()), (2, original), output)
        timed.assert_not_called()
        self.baseline.write_text(json.dumps(
            {"export": 1.0, "export_checkpoints": "bad", "replay": "m.vrf"}), encoding="utf-8")
        self.assertEqual(self.run_bench(self.replay("m.vrf"), ["--checkpoints", "--update"], 2.5)[0], 0)
        self.assertEqual(self.read(), {"export": 1.0, "export_checkpoints": 2.5, "replay": "m.vrf"})

    def test_update_writes_and_reports_an_unencodable_path_on_a_strict_console(self):
        baseline = self.root / "bench-\uacb0\uacfc.json"
        self.baseline = baseline
        code, output = self.run_bench(self.replay("m.vrf"), ["--update"], encoding="cp1252")
        self.assertEqual(code, 0, output)
        self.assertTrue(baseline.is_file())
        self.assertIn("\\uacb0\\uacfc.json", output)

    def test_a_run_compares_against_its_own_slot(self):
        self.baseline.write_text(json.dumps({"export": 1.0, "export_checkpoints": 2.5,
                                             "replay": "m.vrf"}), encoding="utf-8")
        for extra, seconds, code in (((), 1.0, 0), (("--checkpoints",), 2.5, 0),
                                     (("--checkpoints",), 1.0, 1), ((), 2.5, 1)):
            with self.subTest(extra=extra, seconds=seconds):
                got, output = self.run_bench(self.replay("m.vrf"), extra, seconds)
                self.assertEqual(got, code, output)

    def test_a_missing_replay_or_slot_skips_unless_the_corpus_is_required(self):
        stored = json.dumps({"export": 1.0, "replay": "m.vrf"})
        for replay, extra, present, reason in (
                (self.root / "absent.vrf", (), True, "no replay at"),
                (self.replay("other.vrf"), (), True, "has no export timing"),
                (self.replay("m.vrf"), ("--checkpoints",), True, "has no export_checkpoints timing"),
                (self.replay("m.vrf"), (), False, "has no export timing")):
            if present:
                self.baseline.write_text(stored, encoding="utf-8")
            else:
                self.baseline.unlink(missing_ok=True)
            for required, code, text in (("", 0, "SKIP:"), ("1", 2, "REQUIRED INPUT MISSING")):
                with self.subTest(replay=replay.name, extra=extra, baseline=present, required=required), \
                        mock.patch.dict(os.environ, {"VRFKIT_REQUIRE_CORPUS": required}), \
                        mock.patch.object(bench, "time_export", return_value=[1.0]) as timed:
                    got, output = self.cli(replay, extra)
                    self.assertEqual(got, code, output)
                    self.assertIn(text, output)
                    self.assertIn(reason, output)
                    timed.assert_not_called()

    def test_inaccessible_replay_fails_before_timing(self):
        replay = self.replay("m.vrf")
        with (denied_stat(replay), mock.patch.dict(os.environ, {"VRFKIT_REQUIRE_CORPUS": ""}),
              mock.patch.object(bench, "time_export") as timed):
            code, output = self.cli(replay, [])
        self.assertEqual(code, 2, output)
        self.assertIn("FAILED:", output)
        self.assertNotIn("SKIP:", output)
        self.assertNotIn("Traceback", output)
        timed.assert_not_called()

    def test_a_missing_binary_or_no_samples_is_a_usage_error_not_a_skip(self):
        """A typo'd --exe must not read as a benchmark that passed, nor zero
        samples as an infinitely fast run."""
        with self.assertRaises(SystemExit) as raised:
            self.run_bench(self.replay("m.vrf"), ["--repeats", "0"])
        self.assertEqual(raised.exception.code, 2)
        self.exe = self.root / "relase" / "vrfkit"
        code, output = self.run_bench(self.replay("m.vrf"))
        self.assertEqual(code, 2)
        self.assertIn("build the release binary first", output)

    def test_invalid_tolerance_is_rejected_before_spawning(self):
        for value in ("nan", "inf", "-0.1", "1"):
            with self.subTest(value=value), mock.patch.object(bench, "time_export") as timed:
                with self.assertRaises(SystemExit) as raised:
                    self.run_bench(self.replay("m.vrf"), ["--tolerance", value])
                self.assertEqual(raised.exception.code, 2)
                timed.assert_not_called()

    def test_empty_and_directory_replays_fail_even_without_a_matching_baseline(self):
        with self.assertRaises(SystemExit) as stopped:
            self.cli("", [])
        self.assertEqual(stopped.exception.code, 2)
        directory = self.root / "directory.vrf"
        directory.mkdir()
        for args in ([], ["--update"]):
            with self.subTest(args=args), mock.patch.object(bench, "time_export") as timed:
                self.assertEqual(self.cli(directory, args)[0], 2)
                timed.assert_not_called()
                self.assertFalse(self.baseline.exists())

    def test_update_cannot_create_an_unreadable_replay_label(self):
        code, _ = self.run_bench(self.replay("m.txt"), ["--update"])
        self.assertEqual(code, 2)
        self.assertFalse(self.baseline.exists())

    def test_valid_integer_sample_is_recorded_as_a_measured_float(self):
        code, output = self.run_bench(self.replay("m.VRF"), ["--update"], seconds=1)
        self.assertEqual(code, 0, output)
        data = json.loads(self.baseline.read_bytes())
        self.assertEqual(schemas.validate_bench_baseline(self.baseline, data), [])

    def test_finite_samples_cannot_overflow_into_an_infinite_median(self):
        with mock.patch.object(bench, "time_export", return_value=[1e308, 1e308]):
            self.assertEqual(self.cli(self.replay("m.vrf"), ["--repeats", "2", "--update"])[0], 2)
        self.assertFalse(self.baseline.exists())

    def test_invalid_samples_cannot_poison_a_baseline(self):
        for seconds in (float("nan"), float("inf"), 0.0, -1.0):
            with self.subTest(seconds=seconds):
                code, output = self.run_bench(self.replay("m.vrf"), ["--update"], seconds)
                self.assertEqual(code, 2, output)
                self.assertFalse(self.baseline.exists())

    def test_invalid_stored_timing_is_rejected_before_spawning(self):
        for seconds in (float("nan"), float("inf"), 0.0, -1.0, True, 2, 10**500):
            with self.subTest(seconds=seconds):
                self.baseline.write_text(json.dumps({"export": seconds, "replay": "m.vrf"}), encoding="utf-8")
                with mock.patch.object(bench, "time_export") as timed:
                    code, output = run_cli(bench.main, "--exe", self.exe,
                        "--replay", self.replay("m.vrf"), "--baseline", self.baseline,
                        prog="bench_export.py", merged=True)[:2]
                self.assertEqual(code, 2, output)
                timed.assert_not_called()

    def test_submillisecond_measurement_stays_positive_when_recorded(self):
        code, output = self.run_bench(self.replay("m.vrf"), ["--update"], 0.0000123)
        self.assertEqual(code, 0, output)
        self.assertEqual(self.read()["export"], 0.0000123)
        self.assertEqual(schemas.validate_bench_baseline(self.baseline, self.read()), [])

    def test_missing_samples_are_not_a_measurement(self):
        for samples in ([], [1.0, 2.0]):
            with self.subTest(samples=samples), mock.patch.object(bench, "time_export", return_value=samples):
                code, output = run_cli(bench.main, "--exe", self.exe,
                    "--replay", self.replay("m.vrf"), "--baseline", self.baseline,
                    "--repeats", "1", "--update", prog="bench_export.py", merged=True)[:2]
                self.assertEqual(code, 2, output)
                self.assertFalse(self.baseline.exists())

    def test_unreadable_or_non_object_baseline_fails_without_spawning(self):
        replay = self.replay("m.vrf")
        for name, content in (
                ("bad utf-8", b'{"replay": "\xff"}'),
                ("malformed JSON", b'{"export": '),
                ("array", b"[1]"),
                ("null", b"null")):
            with self.subTest(name), mock.patch.object(bench, "time_export") as timed:
                self.baseline.write_bytes(content)
                code, output = run_cli(
                    bench.main, "--exe", self.exe, "--replay", replay,
                    "--baseline", self.baseline, "--repeats", "1",
                    prog="bench_export.py", merged=True)[:2]
                self.assertEqual(code, 2, output)
                self.assertIn("FAILED:", output)
                self.assertNotIn("Traceback", output)
                timed.assert_not_called()

    def test_invalid_stored_replay_type_is_rejected_before_spawning(self):
        replay = self.replay("m.vrf")
        for stored in (5, ["m.vrf"], None):
            with self.subTest(stored=stored), mock.patch.object(
                    bench, "time_export", return_value=[1.0]) as timed:
                self.baseline.write_text(
                    json.dumps({"export": 1.0, "replay": stored}), encoding="utf-8")
                code, output = run_cli(
                    bench.main, "--exe", self.exe, "--replay", replay,
                    "--baseline", self.baseline, "--repeats", "1",
                    prog="bench_export.py", merged=True)[:2]
                self.assertEqual(code, 2, output)
                self.assertIn("replay must be a string", output)
                self.assertNotIn("Traceback", output)
                timed.assert_not_called()

    def test_export_process_failure_is_reported_without_touching_the_baseline(self):
        self.baseline.write_text(json.dumps({"export": 1.0, "replay": "m.vrf"}),
                                 encoding="utf-8")
        original = self.baseline.read_bytes()
        replay = self.replay("m.vrf")
        for exc in (subprocess.TimeoutExpired(["vrfkit"], 10), OSError("no vrfkit")):
            with self.subTest(exc=exc), mock.patch.object(
                    bench.sc, "vrfkit", side_effect=exc):
                with self.assertRaises(SystemExit) as raised:
                    run_cli(bench.main, "--exe", self.exe, "--replay", replay,
                            "--baseline", self.baseline, "--repeats", "1", "--update",
                            prog="bench_export.py", merged=True)
                message = str(raised.exception)
                self.assertIn("export", message)
                self.assertNotIn("\n", message)
                self.assertEqual(self.baseline.read_bytes(), original)

    def test_each_repeat_is_bounded_and_timeout_preserves_the_baseline(self):
        replay = self.replay("m.vrf")
        original = b'{"export":1.0,"replay":"m.vrf"}'
        self.baseline.write_bytes(original)
        runs = [(0, ""), subprocess.TimeoutExpired("export", 1800)]
        with (mock.patch.object(bench.sc, "run", side_effect=runs) as run,
              self.assertRaisesRegex(SystemExit, "export timed out after 1800 seconds")):
            self.cli(replay, ["--update", "--repeats", "2"])
        self.assertEqual([call.args[1] for call in run.call_args_list], [1800, 1800])
        for call in run.call_args_list:
            command = call.args[0]
            self.assertFalse(command[command.index("--out") + 1].exists())
        self.assertEqual(self.baseline.read_bytes(), original)
