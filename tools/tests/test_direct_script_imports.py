"""Every tool that can be run directly accepts `--help` under `-W error`.

A script run as `python tools/<name>.py` imports its siblings from its own
directory. An import that warns (or fails, or touches a missing optional
dependency at module level) breaks only that route, and the unit tests, which
import the module as a library, cannot see it. So each script is started once
with `--help`, with every warning an error.

Which files are scripts is discovered, not listed: a file in tools/ with an
`if __name__ == "__main__":` guard is one, so a new CLI is covered the day it is
added. Library modules have no guard and are skipped; `NOT_ARGPARSE` names the
scripts that have a guard but no command line, each with its reason.
"""
import ast
import concurrent.futures
import os
import re
import subprocess
import sys
import unittest
from support import TOOLS


MAIN_GUARD = re.compile(r"^if[ \t]+__name__[ \t]*==[ \t]*['\"]__main__['\"]:", re.M)

#: Scripts with a main guard whose `--help` is not an argparse usage line.
NOT_ARGPARSE = {
    "check_effect_decoder.py": "no CLI: the guard only points at its unittest module",
}

#: Scripts the previous, hand-listed test covered; one must never leave the
#: discovery by losing its guard.
ORIGINAL_SCRIPTS = ("extract_match_observations.py", "validate_metrics_corpus.py")


def scripts() -> list[str]:
    """Names of the tools/*.py files that have a main guard."""
    return sorted(path.name for path in TOOLS.glob("*.py")
                  if MAIN_GUARD.search(path.read_text(encoding="utf-8")))


def run_help(script: str) -> subprocess.CompletedProcess:
    env = os.environ.copy()
    env["PYTHONWARNINGS"] = "error"
    return subprocess.run(
        [sys.executable, "-W", "error", str(TOOLS / script), "--help"],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        env=env,
        timeout=60,
    )


class DirectScriptImportTests(unittest.TestCase):
    def test_discovery_finds_the_scripts_and_skips_the_libraries(self):
        found = scripts()
        guarded = {path.name for path in TOOLS.glob("*.py")
                   for node in ast.parse(path.read_bytes()).body if isinstance(node, ast.If)
                   if any(isinstance(expr, ast.Constant) and expr.value == "__main__"
                          for expr in ast.walk(node.test))}
        self.assertEqual(set(found), guarded)
        self.assertGreaterEqual(len(found), 90)
        for name in (*ORIGINAL_SCRIPTS, "verify_build_corpus.py", "check_docs.py"):
            self.assertIn(name, found)
        for library in ("atomic_io.py", "wire_bits.py", "summary_counters.py", "corpus_scan.py"):
            self.assertNotIn(library, found)
        for name in NOT_ARGPARSE:
            self.assertIn(name, found, f"{name} lost its main guard; drop it from NOT_ARGPARSE")

    def test_the_main_guard_pattern_is_what_it_claims(self):
        self.assertTrue(MAIN_GUARD.search('x = 1\nif __name__ == "__main__":\n    main()\n'))
        self.assertTrue(MAIN_GUARD.search("if __name__ == '__main__':\n    pass\n"))
        self.assertTrue(MAIN_GUARD.search("if __name__=='__main__':\n    pass\n"))
        self.assertFalse(MAIN_GUARD.search("    if __name__ == '__main__':\n"))
        self.assertFalse(MAIN_GUARD.search("# if __name__ == '__main__':\n"))

    def test_help_is_warning_strict_for_every_direct_cli(self):
        cli = [name for name in scripts() if name not in NOT_ARGPARSE]
        with concurrent.futures.ThreadPoolExecutor(max_workers=min(8, os.cpu_count() or 1)) as pool:
            results = dict(zip(cli, pool.map(run_help, cli)))
        for script, result in results.items():
            with self.subTest(script=script):
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertNotIn("ImportWarning", result.stderr)
                self.assertNotIn("Traceback", result.stderr)
                self.assertIn("usage:", (result.stdout + result.stderr).lower())

    def test_each_exempt_script_still_has_no_usage_line(self):
        """An exemption that starts passing --help is a stale one."""
        for script in NOT_ARGPARSE:
            with self.subTest(script=script):
                result = run_help(script)
                self.assertNotEqual(result.returncode, 0)
                self.assertNotIn("usage:", (result.stdout + result.stderr).lower())
                self.assertNotIn("Traceback", result.stderr)
