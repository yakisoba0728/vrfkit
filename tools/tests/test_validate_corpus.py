"""Guards for the corpus oracle sweep: a counter the oracle stopped printing
must fail the run, not print a WARNING beside exit 0."""
import collections
import contextlib
import os
import sys
import unittest
from pathlib import Path
from unittest import mock

from support import CONSOLE_CASES, TempDirTestCase, run_cli
import validate_corpus as guard


class ProblemTests(unittest.TestCase):
    def test_a_clean_sweep_has_no_problems(self):
        self.assertEqual(guard.problems([], collections.Counter()), [])

    def test_a_replay_the_oracle_could_not_validate_is_a_problem(self):
        found = guard.problems([("a.vrf", "exit 101")], collections.Counter())
        self.assertTrue(found)
        self.assertIn("a.vrf", " ".join(found))

    def test_a_counter_the_oracle_stopped_printing_is_a_problem(self):
        found = guard.problems([], collections.Counter({"malformed": 3}))
        self.assertTrue(found)
        joined = " ".join(found)
        self.assertIn("malformed", joined)
        self.assertIn("3", joined)

    def test_every_absent_counter_is_named_not_just_the_first(self):
        found = guard.problems(
            [], collections.Counter({"malformed": 3, "skipped": 1}))
        self.assertEqual(len(found), 2, found)

    def test_failures_and_absent_counters_are_both_reported(self):
        found = guard.problems([("a.vrf", "timeout")],
                               collections.Counter({"malformed": 1}))
        self.assertEqual(len(found), 2, found)


class PatternTests(unittest.TestCase):
    """The regexes are shared with check_corpus_baseline.py so they cannot drift."""

    def test_the_malformed_pattern_matches_the_label_the_oracle_prints(self):
        m = guard.PATTERNS["malformed"].search("Malformed framing:  0")
        self.assertIsNotNone(m)
        self.assertEqual(m.group(1), "0")

    def test_missing_branch_is_a_controlled_parse_failure(self):
        text = """
Total content blocks: 10
Fields emitted: 20
RPCs emitted: 5
Malformed framing: 0
Skipped bits: 0
ORACLE PASS RATE: 100.000000%
"""
        parsed, error = guard.parse_oracle_output(text)
        self.assertIsNone(parsed)
        self.assertIn("Branch", error)


class OracleOutputTests(unittest.TestCase):
    SUMMARY = """\
  Branch:               ++Ares-Core+release-13.01
  Total content blocks: 100
    Malformed framing:  0
  Skipped bits:         0
  Fields emitted:       50
  RPCs emitted:         10
  ORACLE PASS RATE:     100.000000% (100 / 100 blocks passed)
"""

    def test_the_rust_summary_parses(self):
        for newline in ("\n", "\r\n"):
            parsed, error = guard.parse_oracle_output(self.SUMMARY.replace("\n", newline))
            self.assertIsNone(error)
            self.assertEqual(parsed["blocks"].group(1), "100")
            self.assertEqual(parsed["rate"].group(1), "100.000000")

    def test_malformed_pass_rates_are_controlled_failures(self):
        for rate in (".", "1.2.3", "-1.000000", "NaN", "100.000001",
                     "9" * 400 + ".000000"):
            with self.subTest(rate=rate):
                text = self.SUMMARY.replace("100.000000%", f"{rate}%")
                parsed, error = guard.parse_oracle_output(text)
                self.assertIsNone(parsed)
                self.assertIn("ORACLE PASS RATE", error)

    def test_reported_rate_must_agree_with_the_scored_blocks(self):
        for rate, counts in (("100.000000", "101 / 100"), ("0.000000", "0 / 0"),
                             ("100.000000", "9 / 10"), ("98", "10 / 10"),
                             ("99.999999999999999999", "10 / 10"),
                             ("100.000000000000000001", "10 / 10")):
            with self.subTest(rate=rate, counts=counts):
                parsed, error = guard.parse_oracle_output(
                    self.SUMMARY.replace("100.000000", rate).replace("100 / 100", counts))
                self.assertIsNone(parsed)
                self.assertIn("ORACLE PASS RATE", error)
        for rate, counts in (("33.333333", "1 / 3"), ("100.000000", "999999999 / 1000000000"),
                             ("0", "0 / 2"), ("75.0", "3 / 4")):
            with self.subTest(rate=rate, counts=counts):
                text = self.SUMMARY.replace("100.000000", rate).replace("100 / 100", counts)
                self.assertIsNone(guard.parse_oracle_output(text)[1])

    def test_summary_values_cannot_borrow_the_next_line(self):
        cases = {
            "Branch": self.SUMMARY.replace(
                "Branch:               ++Ares-Core+release-13.01", "Branch:"),
            "ORACLE PASS RATE": self.SUMMARY.replace(
                "ORACLE PASS RATE:     100.000000% (100 / 100 blocks passed)",
                "ORACLE PASS RATE:\n100.000000%"),
        }
        for label, text in cases.items():
            with self.subTest(label=label):
                parsed, error = guard.parse_oracle_output(text)
                self.assertIsNone(parsed)
                self.assertIn(label, error)

    def test_counter_values_are_whole_numbers(self):
        for bad in ("0.5", "9" * 5000, str(2**64)):
            text = self.SUMMARY.replace("Malformed framing:  0", "Malformed framing:  " + bad)
            parsed, error = guard.parse_oracle_output(text)
            self.assertIsNone(error)
            self.assertIsNone(parsed["malformed"])

    def test_duplicate_or_out_of_range_claims_cannot_certify_a_replay(self):
        for suffix in ("Branch: ++Ares-Core+release-13.02", "Branch:",
                       "ORACLE PASS RATE: 0%", "ORACLE PASS RATE:", "Fields emitted: 0"):
            with self.subTest(suffix=suffix):
                parsed, error = guard.parse_oracle_output(self.SUMMARY + suffix)
                self.assertIsNone(parsed)
                self.assertIn(suffix.split(":")[0], error)
        for counters in (f"{2**64} / 100", f"100 / {2**64}"):
            with self.subTest(counters=counters):
                parsed, error = guard.parse_oracle_output(self.SUMMARY.replace("100 / 100", counters))
                self.assertIsNone(parsed)
                self.assertIn("ORACLE PASS RATE", error)


class ArgParsingTests(unittest.TestCase):
    def test_negative_limit_or_invalid_job_count_fails_before_discovery(self):
        for extra, jobs in ((["-1"], "1"), ([], "many"), ([], "-2")):
            with (self.subTest(extra=extra, jobs=jobs),
                  mock.patch.dict(os.environ, VRFKIT_JOBS=jobs),
                  mock.patch.object(guard.corpus_scan, "discover") as discover):
                with self.assertRaises(SystemExit) as stop:
                    run_cli(guard.main, "validate_corpus.py", "exe", "corpus", *extra)
                self.assertEqual(stop.exception.code, 2)
                discover.assert_not_called()

    def test_empty_and_zero_jobs_keep_the_cpu_default_and_positive_jobs_are_capped(self):
        for jobs, expected in (("", 4), ("0", 4), ("1", 1), ("30", 16)):
            with (self.subTest(jobs=jobs), mock.patch.dict(os.environ, VRFKIT_JOBS=jobs),
                  mock.patch.object(os, "cpu_count", return_value=6)):
                self.assertEqual(guard.parse_args(["script", "exe", "root"]).jobs, expected)

    def test_flags_are_opt_in_and_the_limit_still_parses_positionally(self):
        """Discovery recursion and redaction are explicit, opt-in flags, and
        `<exe> <corpus> [limit]` must keep working."""
        argv = ["validate_corpus.py", "vrfkit.exe", "corpus"]
        plain = guard.parse_args(argv)
        self.assertIsNone(plain.limit)
        self.assertEqual(guard.parse_args(argv + ["5"]).limit, 5)
        for flag in ("recursive", "redact_identifiers"):
            with self.subTest(flag=flag):
                self.assertFalse(getattr(plain, flag))
                given = guard.parse_args(argv + ["--" + flag.replace("_", "-")])
                self.assertTrue(getattr(given, flag))


#: Stand-in for `vrfkit.exe`, invoked as `_run_one` invokes the real one --
#: `[str(exe), "validate", str(path)]`. Run under `sys.executable`, the first
#: argv token becomes the script Python executes, so a file literally named
#: `validate` in the process's cwd stands in for the binary (other suites'
#: fakes point here). Its output depends on the replay's filename.
FAKE_VALIDATE_SCRIPT = '''\
import sys
from pathlib import Path

name = Path(sys.argv[1]).name

if "badexit" in name:
    print("oracle blew up", file=sys.stderr)
    raise SystemExit(3)

print("Branch: ++Ares-Core+release-13.01")
print("Total content blocks: " + ("0" if "zeroblocks" in name else "100"))
if "missingmalformed" not in name:
    print("Malformed framing:  0.5" if "junkmalformed" in name else "Malformed framing:  0")
print("Skipped bits:  " + {"a": "12", "b": "3671"}.get(name.partition("skips")[0], "0"))
print("Fields emitted: 50")
print("RPCs emitted: 10")
if "badrate" in name:
    print("ORACLE PASS RATE: 1.2.3%")
else:
    print("ORACLE PASS RATE: 100.000000%")
'''


class MainWiringTests(TempDirTestCase):
    """`ProblemTests` pins what `problems()` returns; these pin that `main()`
    reads it before choosing an exit code."""

    def setUp(self):
        self.root = self.tmp()
        (self.root / "validate").write_text(FAKE_VALIDATE_SCRIPT, encoding="utf-8")
        self.corpus = self.root / "corpus"
        self.corpus.mkdir()
        self.enterContext(contextlib.chdir(self.root))

    def make_replay(self, name: str) -> None:
        (self.corpus / name).write_bytes(b"not a real replay")

    def run_main(self, limit: str | None = None, *, encoding=None, corpus=None, extra_args=()):
        root = self.corpus if corpus is None else corpus
        extra = () if limit is None else (limit,)
        code, out, _ = run_cli(guard.main, "validate_corpus.py", sys.executable, root,
                               *extra, *extra_args, merged=True, encoding=encoding)
        return code, out

    def test_a_clean_sweep_exits_zero(self):
        self.make_replay("a.vrf")
        self.make_replay("b.vrf")
        code, output = self.run_main()
        self.assertEqual(code, 0, output)
        self.assertIn("OK:", output)
        self.assertRegex(output, r"(?m)^replays that skip bits: 0$")

    def test_each_replay_that_skips_bits_is_listed_most_first(self):
        for name in ("askips.vrf", "bskips.vrf", "c.vrf"):
            self.make_replay(name)
        code, output = self.run_main()
        self.assertEqual(code, 0, output)
        self.assertRegex(output, r"(?m)^replays that skip bits: 2\n +3,671 bits  malformed=0  "
                                 r"rate=100\.000000%  bskips\.vrf\n +12 bits  malformed=0  "
                                 r"rate=100\.000000%  askips\.vrf$")

    def test_an_oracle_that_could_not_validate_a_replay_fails_the_run(self):
        self.make_replay("badexit.vrf")
        code, output = self.run_main()
        self.assertNotEqual(code, 0, output)
        self.assertIn("FAILED", output)

    def test_a_counter_the_oracle_stopped_printing_fails_the_run(self):
        """`missingmalformed.vrf` exits 0 with every other counter present, so
        only `main()` acting on `problems()` can catch the absent counter."""
        self.make_replay("missingmalformed.vrf")
        code, output = self.run_main()
        self.assertNotEqual(code, 0, output)
        self.assertIn("FAILED", output)
        self.assertIn("malformed", output)

    def test_a_malformed_pass_rate_is_a_controlled_failure_not_a_traceback(self):
        self.make_replay("badrate.vrf")
        code, output = self.run_main()
        self.assertNotEqual(code, 0, output)
        self.assertIn("FAILED", output)
        self.assertNotIn("Traceback", output)

    def test_a_malformed_counter_is_not_truncated_to_a_number(self):
        self.make_replay("junkmalformed.vrf")
        code, output = self.run_main()
        self.assertNotEqual(code, 0, output)
        self.assertIn("FAILED", output)
        self.assertIn("malformed", output)

    def test_non_ascii_paths_and_labels_on_a_restricted_console(self):
        for encoding, name, escaped in CONSOLE_CASES:
            with self.subTest(encoding=encoding):
                root = self.root / encoding / name
                root.mkdir(parents=True)
                (root / "a.vrf").write_bytes(b"not a real replay")
                code, out = self.run_main(encoding=encoding, corpus=root)
                self.assertEqual(code, 0, out)
                self.assertIn(escaped, out)
                (root / "a.vrf").unlink()
                (root / f"badexit-{name}.vrf").write_bytes(b"not a real replay")
                code, out = self.run_main(encoding=encoding, corpus=root)
                self.assertEqual(code, 1, out)
                self.assertIn("badexit-" + escaped, out)
                self.assertNotIn("Traceback", out)
                code, out = self.run_main(encoding=encoding, corpus=root,
                                          extra_args=["--redact-identifiers"])
                self.assertEqual(code, 1, out)
                self.assertIn("replay-0001", out)
                self.assertNotIn(escaped, out)

    def test_an_empty_corpus_is_a_controlled_failure_not_a_silent_pass(self):
        code, output = self.run_main()
        self.assertEqual(code, 2, output)
        self.assertIn("no .vrf under", output)

    def test_a_replay_with_no_content_block_is_not_validated(self):
        self.make_replay("zeroblocks.vrf")
        entry = guard.oracle_entry(Path(sys.executable), self.corpus / "zeroblocks.vrf")
        self.assertIn("0 content blocks", entry.get("error", ""))
        code, output = self.run_main()
        self.assertEqual(code, 1, output)
        self.assertIn("0 content blocks", output)

    def test_discovery_permission_error_is_a_controlled_redacted_failure(self):
        for redact in (False, True):
            extra = ("--redact-identifiers",) if redact else ()
            with (self.subTest(redact=redact),
                  mock.patch.object(guard.corpus_scan, "discover",
                                    side_effect=PermissionError("private-A-IDENTIFIER"))):
                code, output = self.run_main(extra_args=extra)
                self.assertEqual(code, 1, output)
                self.assertIn("FAILED", output)
                self.assertIn("PermissionError", output)
                self.assertEqual("private-A-IDENTIFIER" in output, not redact)
