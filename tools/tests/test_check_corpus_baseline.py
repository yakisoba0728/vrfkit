"""Guards for the corpus baseline pinner: a run with a failed replay or an
unprinted counter must not be pinned (the same rule check_metrics_baseline.py
applies), and a baseline naming no corpus is missing input.
"""
import contextlib
import io
import json
import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock


from support import TempDirTestCase, denied_stat, run_cli
import summary_counters as sc
import check_corpus_baseline as guard


def measurement(per_file, totals=None):
    return {
        "branches": {"1302": len(per_file)},
        "totals": totals or {"blocks": 10, "fields": 20, "rpcs": 5,
                             "malformed": 0, "skipped": 0},
        "per_file": per_file,
    }


CLEAN_ENTRY = {"branch": "1302", "rate": "100.000000", "blocks": 10,
               "fields": 20, "rpcs": 5, "malformed": 0, "skipped": 0}


class UnpinnableTests(unittest.TestCase):
    def test_a_clean_run_can_be_pinned(self):
        self.assertEqual(guard.unpinnable(measurement({"a.vrf": CLEAN_ENTRY})), [])

    def test_a_run_with_a_failed_replay_cannot_be_pinned(self):
        """Pinning it stores zeros that the same failure will match later."""
        current = measurement({"a.vrf": CLEAN_ENTRY,
                               "b.vrf": {"error": "exit 1"}})
        reasons = guard.unpinnable(current)
        self.assertTrue(reasons)
        self.assertIn("b.vrf", " ".join(reasons))

    def test_a_counter_the_oracle_did_not_print_cannot_be_pinned(self):
        """`measure` records it as None, and a pinned None would match the
        same counter going missing again."""
        entry = dict(CLEAN_ENTRY, malformed=None)
        reasons = guard.unpinnable(measurement({"a.vrf": entry}))
        self.assertTrue(reasons)
        self.assertIn("malformed", " ".join(reasons))

    def test_a_run_with_no_replays_at_all_cannot_be_pinned(self):
        self.assertTrue(guard.unpinnable(measurement({})))


class DiffTests(unittest.TestCase):
    def test_identical_measurements_do_not_drift(self):
        m = measurement({"a.vrf": CLEAN_ENTRY})
        self.assertEqual(guard.diff(m, m), [])

    def test_a_replay_leaving_the_corpus_is_drift(self):
        before = measurement({"a.vrf": CLEAN_ENTRY, "b.vrf": CLEAN_ENTRY})
        after = measurement({"a.vrf": CLEAN_ENTRY})
        self.assertTrue(any("missing replay: b.vrf" in d for d in guard.diff(before, after)))

    def test_absent_total_is_drift(self):
        stored = measurement({"a.vrf": CLEAN_ENTRY})
        del stored["totals"]["skipped"]
        self.assertTrue(guard.diff(stored, measurement({"a.vrf": CLEAN_ENTRY})))


class DiffCliTests(TempDirTestCase):
    def test_the_same_failed_or_incomplete_replay_on_both_sides_never_matches(self):
        root = self.tmp()
        baseline = root / "baseline.json"
        for entry, message in (({"error": "timeout"}, "timeout"), (dict(CLEAN_ENTRY, skipped=None), "skipped")):
            current = measurement({"a.vrf": entry})
            original = json.dumps(current).encode()
            baseline.write_bytes(original)
            with self.subTest(entry=entry), mock.patch.object(guard, "measure", return_value=current):
                code, output, _ = run_cli(guard.main, "--baseline", baseline, "--exe", sys.executable,
                                          "--corpus", root, prog="check_corpus_baseline.py", merged=True)
                self.assertEqual(code, 1, output)
                self.assertIn(message, output)
                self.assertNotIn("OK:", output)
                self.assertEqual(baseline.read_bytes(), original)

    def test_boolean_and_float_baseline_counts_are_drift(self):
        root = self.tmp()
        baseline = root / "baseline.json"
        current = measurement({"a.vrf": CLEAN_ENTRY})
        for key, field, pinned in (("totals", "skipped", False), ("branches", "1302", 1.0),
                                   ("per_file", "blocks", 10.0), ("per_file", "malformed", False)):
            stored = measurement({"a.vrf": dict(CLEAN_ENTRY)})
            target = stored[key]["a.vrf"] if key == "per_file" else stored[key]
            target[field] = pinned
            baseline.write_text(json.dumps(stored), encoding="utf-8")
            with self.subTest(key=key, field=field), mock.patch.object(guard, "measure", return_value=current):
                code, output, _ = run_cli(guard.main, "--baseline", baseline, "--exe",
                                          sys.executable, "--corpus", root,
                                          prog="check_corpus_baseline.py", merged=True)
                self.assertEqual(code, 1, output)
                self.assertIn("DRIFT", output)


class CorpusMeasurementTests(TempDirTestCase):
    SUMMARY = """
Branch: ++Ares-Core+release-13.02
Total content blocks: 10
Fields emitted: 20
RPCs emitted: 5
Malformed framing: 0
Skipped bits: 0
ORACLE PASS RATE: 100.000000%
"""

    def run_measure(self, script: str, relative_files: list[str], jobs: int = 1):
        root = self.tmp()
        corpus = root / "corpus"
        corpus.mkdir()
        for relative in relative_files:
            path = corpus / relative
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(b"replay")
        (root / "validate").write_text(script, encoding="utf-8")
        with contextlib.chdir(root):
            return guard.measure(Path(sys.executable), corpus, jobs)

    def test_duplicate_basenames_are_keyed_by_relative_path(self):
        script = (
            "from pathlib import Path\nimport sys\n"
            f"summary = {self.SUMMARY!r}\n"
            "if 'bad' in Path(sys.argv[1]).parts:\n"
            "    print('Branch: broken')\n"
            "    print('deliberate failure', file=sys.stderr)\n"
            "    raise SystemExit(7)\n"
            "print(summary)\n"
        )
        result = self.run_measure(script, ["good/same.vrf", "bad/same.vrf"])

        self.assertEqual(
            set(result["per_file"]), {"good/same.vrf", "bad/same.vrf"}
        )
        self.assertNotIn("error", result["per_file"]["good/same.vrf"])
        error = result["per_file"]["bad/same.vrf"]["error"]
        self.assertIn("exit 7", error)
        self.assertIn("deliberate failure", error)
        self.assertTrue(any("bad/same.vrf" in r for r in guard.unpinnable(result)))

    def test_jobs_do_not_change_the_measurement_or_its_order(self):
        # Each replay prints counters derived from its own name, so a result
        # attributed to the wrong replay (or summed twice) changes the output.
        script = (
            "from pathlib import Path\nimport sys\n"
            "name = Path(sys.argv[1]).stem\n"
            "n = int(name[1:])\n"
            "if n % 5 == 0:\n"
            "    print('deliberate failure', file=sys.stderr)\n"
            "    raise SystemExit(7)\n"
            "print(f'Branch: ++Ares-Core+release-13.0{n % 3}')\n"
            "print(f'Total content blocks: {n}')\n"
            "print(f'Fields emitted: {n * 2}')\n"
            "print(f'RPCs emitted: {n * 3}')\n"
            "print('Malformed framing: 0')\n"
            "print('Skipped bits: 0')\n"
            "print('ORACLE PASS RATE: 100.000000%')\n"
        )
        files = [f"d{n % 2}/r{n}.vrf" for n in range(1, 13)]
        serial = self.run_measure(script, files, jobs=1)
        for jobs in (2, 5, 12):
            with self.subTest(jobs=jobs):
                parallel = self.run_measure(script, files, jobs=jobs)
                self.assertEqual(parallel, serial)
                self.assertEqual(list(parallel["per_file"]), list(serial["per_file"]))
        self.assertEqual(serial["totals"]["blocks"], sum(n for n in range(1, 13) if n % 5))
        self.assertEqual(sum(1 for v in serial["per_file"].values() if "error" in v), 2)

    def test_jobs_must_be_positive(self):
        with self.assertRaises(ValueError):
            guard.measure(Path(sys.executable), self.tmp(), 0)

    def test_missing_branch_is_a_controlled_unpinnable_failure(self):
        script = f"print({self.SUMMARY.replace('Branch: ++Ares-Core+release-13.02', '')!r})\n"
        result = self.run_measure(script, ["nested/replay.vrf"])

        entry = result["per_file"]["nested/replay.vrf"]
        self.assertIn("error", entry)
        self.assertIn("Branch", entry["error"])
        self.assertTrue(guard.unpinnable(result))

    def test_uppercase_vrf_extension_is_measured(self):
        result = self.run_measure(f"print({self.SUMMARY!r})\n", ["MATCH.VRF"])

        self.assertEqual(set(result["per_file"]), {"MATCH.VRF"})
        self.assertNotIn("error", result["per_file"]["MATCH.VRF"])


class UpdateCorpusNameTests(TempDirTestCase):
    """--update must not pin a resolved corpus path (an absolute --corpus, or
    VRFKIT_CORPUS_DIR joined to a relative one) into a new baseline: it would
    put one machine's directory into a committed file. check_export_baseline.py
    refuses the same for --replay."""

    def run_update(self, root: Path, corpus: str, corpus_dir: str | None, entries=None):
        with mock.patch.dict(os.environ), mock.patch.object(
                guard, "measure", return_value=measurement(entries or {"a.vrf": CLEAN_ENTRY})) as measured:
            os.environ.pop("VRFKIT_CORPUS_DIR", None)
            os.environ.pop("VRFKIT_REQUIRE_CORPUS", None)
            if corpus_dir is not None:
                os.environ["VRFKIT_CORPUS_DIR"] = corpus_dir
            code, output, _ = run_cli(guard.main, "--baseline", root / "baseline.json", "--exe", sys.executable,
                                      "--corpus", corpus, "--update", prog="check_corpus_baseline.py", merged=True)
        return code, output, measured

    def test_an_absolute_corpus_is_refused_before_the_oracle_runs(self):
        root = self.tmp()
        (root / "build_9999").mkdir()
        code, output, measured = self.run_update(root, str(root / "build_9999"), None)
        self.assertEqual(code, 2, output)
        self.assertIn("VRFKIT_CORPUS_DIR", output)
        self.assertIn("--corpus build_9999", output)
        measured.assert_not_called()
        self.assertFalse((root / "baseline.json").exists())

    def test_a_figure_never_measured_is_not_pinned(self):
        root = self.tmp()
        (root / "build_9999").mkdir()
        entries = {"a.vrf": dict(CLEAN_ENTRY, malformed=None)}
        code, output, measured = self.run_update(root, "build_9999", str(root), entries)
        measured.assert_called_once()
        self.assertEqual(code, 1, output)
        self.assertIn("malformed", output)
        self.assertFalse((root / "baseline.json").exists())

    def test_a_relative_corpus_is_pinned_as_given_not_as_resolved(self):
        root = self.tmp()
        (root / "build_9999").mkdir()
        code, output, measured = self.run_update(root, "build_9999", str(root))
        self.assertEqual(code, 0, output)
        measured.assert_called_once()
        self.assertEqual(measured.call_args.args[1], root / "build_9999")
        stored = json.loads((root / "baseline.json").read_text(encoding="utf-8"))
        self.assertEqual(stored["corpus"], "build_9999")

    def test_an_empty_corpus_is_refused_before_measure_or_update(self):
        baseline = self.tmp() / "baseline.json"
        original = b'{"corpus": "build_9999"}'
        baseline.write_bytes(original)
        err = io.StringIO()
        argv = ["guard", "--baseline", str(baseline), "--exe", sys.executable, "--corpus", "", "--update"]
        with (mock.patch.object(guard, "measure") as measured, mock.patch.object(sys, "argv", argv),
              contextlib.redirect_stderr(err), self.assertRaises(SystemExit) as raised):
            guard.main()
        self.assertEqual(raised.exception.code, 2)
        measured.assert_not_called()
        self.assertEqual(baseline.read_bytes(), original)
        self.assertIn("--corpus", err.getvalue())


class NoCorpusNamedTests(unittest.TestCase):
    """A baseline that names no corpus is missing input, not the working
    directory: `Path("")` is `Path(".")`, which exists, and `--update` would
    pin that walk as `"corpus": "."`."""

    def run_main(self, root: Path, *extra: str) -> tuple[int, str]:
        with contextlib.chdir(root):
            code, output, _ = run_cli(guard.main, "--baseline", root / "baseline.json", "--exe", sys.executable,
                                      *extra, prog="check_corpus_baseline.py", merged=True)
        return code, output

    def test_no_corpus_named_is_missing_input_not_the_working_directory(self):
        with tempfile.TemporaryDirectory() as temp, \
                mock.patch.dict(os.environ, clear=False) as environ:
            environ.pop("VRFKIT_REQUIRE_CORPUS", None)
            environ.pop("VRFKIT_CORPUS_DIR", None)
            root = Path(temp)
            # A replay the walk would find, and an oracle that validates it,
            # so a guard that walks the working directory gets far enough to
            # pin it.
            (root / "sub").mkdir()
            (root / "sub" / "planted.vrf").write_bytes(b"replay")
            (root / "validate").write_text(
                f"print({CorpusMeasurementTests.SUMMARY!r})\n", encoding="utf-8")
            baseline = root / "baseline.json"
            no_key = {"branches": {}, "totals": {}, "per_file": {}}
            for stored, extra, code, marker in (
                (None, ("--update",), 0, "SKIP:"),
                (None, ("--update", "--require-input"), 2, "REQUIRED INPUT MISSING"),
                (no_key, (), 0, "SKIP:"),
                (dict(no_key, corpus=""), ("--require-input",), 2, "REQUIRED INPUT MISSING"),
            ):
                with self.subTest(stored=stored, extra=extra):
                    if stored is None:
                        baseline.unlink(missing_ok=True)
                    else:
                        baseline.write_text(json.dumps(stored), encoding="utf-8")
                    before = baseline.read_bytes() if baseline.exists() else None
                    got, output = self.run_main(root, *extra)
                    self.assertEqual(got, code, output)
                    self.assertIn(marker, output)
                    self.assertIn("no corpus named", output)
                    self.assertEqual(baseline.read_bytes() if baseline.exists() else None,
                                     before, "the baseline must not be written")


class BaselineInputTests(TempDirTestCase):
    def run_main(self, baseline: Path, *extra: str, encoding=None):
        with mock.patch.object(guard, "measure", return_value=measurement({"a.vrf": CLEAN_ENTRY})) as measured:
            code, output, _ = run_cli(
                lambda: sc.run_baseline_cli(guard.main), "--baseline", baseline, "--exe", sys.executable,
                *extra, prog="check_corpus_baseline.py", merged=True, encoding=encoding)
        return code, output, measured

    def test_inaccessible_corpus_fails_before_measurement(self):
        root = self.tmp()
        corpus = root / "corpus"
        corpus.mkdir()
        baseline = root / "baseline.json"
        with denied_stat(corpus), mock.patch.dict(os.environ, {"VRFKIT_REQUIRE_CORPUS": ""}):
            code, output, measured = self.run_main(baseline, "--corpus", corpus)
        self.assertEqual(code, 2, output)
        self.assertIn("FAILED:", output)
        self.assertNotIn("SKIP:", output)
        self.assertNotIn("Traceback", output)
        measured.assert_not_called()
        self.assertFalse(baseline.exists())

    def test_malformed_baseline_path_on_a_restricted_console(self):
        baseline = self.tmp() / "baseline-결과.json"
        baseline.write_bytes(b"null")
        code, output, measured = self.run_main(baseline, encoding="cp1252")
        self.assertEqual(code, 2, output)
        self.assertIn("FAILED:", output)
        self.assertIn("\\uacb0\\uacfc", output)
        self.assertNotIn("Traceback", output)
        measured.assert_not_called()
        self.assertEqual(baseline.read_bytes(), b"null")

    def test_absolute_corpus_path_is_refused_on_a_restricted_console(self):
        baseline = self.tmp() / "baseline.json"
        code, output, measured = self.run_main(
            baseline, "--update", "--corpus", baseline.parent / "결과", encoding="cp1252")
        self.assertEqual(code, 2, output)
        self.assertIn("--corpus \\uacb0\\uacfc", output)
        measured.assert_not_called()
        self.assertFalse(baseline.exists())

    def test_unreadable_or_non_object_baseline_fails_before_measuring(self):
        root = self.tmp()
        baseline = root / "baseline.json"
        for name, content in (
                ("bad utf-8", b'{"corpus": "\xff"}'),
                ("malformed JSON", b'{"corpus": '),
                ("array", b"[1]"),
                ("null", b"null")):
            with self.subTest(name):
                baseline.write_bytes(content)
                code, output, measured = self.run_main(baseline)
                self.assertEqual(code, 2, output)
                self.assertIn("FAILED:", output)
                self.assertNotIn("Traceback", output)
                measured.assert_not_called()

    def test_invalid_baseline_field_types_fail_before_measuring(self):
        root = self.tmp()
        baseline = root / "baseline.json"
        for name, stored in (
                ("corpus not a string", {"corpus": 5}),
                ("totals not an object", {"corpus": "build", "totals": []}),
                ("branches not an object", {"corpus": "build", "branches": []}),
                ("per_file not an object", {"corpus": "build", "per_file": []}),
                ("per_file entry not an object",
                 {"corpus": "build", "per_file": {"a.vrf": 5}})):
            with self.subTest(name):
                baseline.write_text(json.dumps(stored), encoding="utf-8")
                code, output, measured = self.run_main(baseline)
                self.assertEqual(code, 2, output)
                self.assertIn("FAILED:", output)
                self.assertNotIn("Traceback", output)
                measured.assert_not_called()

    def test_an_incomplete_baseline_with_a_present_corpus_is_rejected(self):
        root = self.tmp()
        corpus = root / "corpus"
        corpus.mkdir()
        baseline = root / "baseline.json"
        for stored in ({"corpus": "corpus"}, {}):
            with self.subTest(stored=stored):
                baseline.write_text(json.dumps(stored), encoding="utf-8")
                code, output, measured = self.run_main(baseline, "--corpus", str(corpus))
                self.assertEqual(code, 2, output)
                self.assertIn("FAILED:", output)
                self.assertNotIn("Traceback", output)
                measured.assert_not_called()

    def test_an_absent_baseline_fails_before_measuring_once_input_is_present(self):
        root = self.tmp()
        corpus = root / "corpus"
        corpus.mkdir()
        (corpus / "a.vrf").touch()
        baseline = root / "baseline.json"
        for extra in ((), ("--require-input",)):
            with self.subTest(extra=extra):
                got, output, measured = self.run_main(baseline, "--corpus", str(corpus), *extra)
                self.assertEqual(got, 2, output)
                self.assertIn("no baseline at", output)
                self.assertIn("--update", output)
                measured.assert_not_called()
                self.assertFalse(baseline.exists())

    def test_a_corpus_naming_a_file_fails_instead_of_skipping(self):
        root = self.tmp()
        corpus = root / "a.vrf"
        corpus.write_bytes(b"replay")
        baseline = root / "baseline.json"
        baseline.write_text(json.dumps(measurement({"a.vrf": CLEAN_ENTRY})), encoding="utf-8")
        with mock.patch.dict(os.environ, {"VRFKIT_REQUIRE_CORPUS": ""}):
            code, output, measured = self.run_main(baseline, "--corpus", corpus)
        self.assertEqual(code, 2, output)
        self.assertIn("FAILED:", output)
        self.assertNotIn("SKIP:", output)
        measured.assert_not_called()

    def test_an_empty_corpus_without_a_baseline_still_uses_the_skip_policy(self):
        root = self.tmp()
        with mock.patch.dict(os.environ, {"VRFKIT_REQUIRE_CORPUS": ""}):
            for extra, expected in (((), 0), (("--require-input",), 2)):
                code, output, measured = self.run_main(root / "absent.json", "--corpus", str(root), *extra)
                self.assertEqual(code, expected, output)
                self.assertIn("no .vrf under", output)
                measured.assert_not_called()
