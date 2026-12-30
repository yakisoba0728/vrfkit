"""Exercise the documented local workflows using only synthetic project fixtures."""

from __future__ import annotations

import ast
import json
import shlex
import sqlite3
import unittest
from contextlib import chdir, closing
from pathlib import Path
from tempfile import TemporaryDirectory

from tests.stdlib.docs.support import run
from tests.stdlib.mode_fixture import proposal
from tests.stdlib.review_fixture import complete, core, independent
from tests.stdlib.test_aggregate import gameplay
from tests.stdlib.test_analytics import viewer
from vrfkit_tools.ops import docs
from vrfkit_tools.ops.export_replays import BatchResult, Scope


def store(name: str, value: dict) -> None:
    Path(name).write_bytes(json.dumps(value).encode())


class Examples(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.readme = (docs.ROOT / "README.md").read_text(encoding="utf-8")
        cls.usage = (docs.ROOT / "docs/USAGE.md").read_text(encoding="utf-8")
        cls.heroes = docs._parse(cls.readme).blocks[:5]

    def setUp(self):
        directory = self.enterContext(TemporaryDirectory())
        self.enterContext(chdir(directory))

    def example(self, command: str, *, page: str = "", expected: int = 0) -> str:
        # Dispatch only fixed argument arrays. Never execute a Markdown program or shell.
        self.assertIn(f"vrfkit-tools {command}\n", page or self.usage)
        status, output, errors = run(*shlex.split(command))
        self.assertEqual(status, expected, errors)
        return output

    def test_cli_and_rust_hero_calls(self):
        shell, rust = self.heroes[:2]
        calls = [shlex.split(line) for line in shell.body.splitlines()]
        self.assertEqual(calls[0], ["cargo", "+1.86.0", "install", "--locked", "--path", "crates/vrfkit"])
        self.assertEqual(calls[1], ["vrfkit", "validate", "--redact-identifiers", "--", "match.vrf"])
        self.assertEqual(calls[2], ["vrfkit", "gameplay", "--json", "--", "match.vrf"])
        guide = (docs.ROOT / "docs/RUST_API.md").read_text(encoding="utf-8")
        self.assertIn("\n".join("    " + line for line in rust.body.splitlines()), guide)
        self.assertIn("Ok::<_, ()>(())", rust.body)
        self.assertTrue(rust.body.endswith("stream_path(path, &mut sink)?;"))

    def test_native_sdk_hero_uses_print_as_an_event_callback(self):
        code = ast.parse(self.heroes[2].body)
        first, path, result = code.body
        self.assertEqual(first.names[0].name, "vrfkit")
        self.assertEqual(path.value.value, "match.vrf")
        self.assertEqual(ast.unparse(result.value), "vrfkit.stream_gameplay(path, print)")
        self.assertEqual(result.targets[0].id, "counts")

    def test_browser_redaction_and_c_ownership_order(self):
        browser, c = self.heroes[3:]
        self.assertIn('from "@vrfkit/browser"', browser.body)
        self.assertLess(browser.body.index("await init()"), browser.body.index("abi_version() !== 1"))
        self.assertTrue(browser.body.endswith("convert_vrf_to_vrfview_json(size, readAt, progress, true);"))
        order = ["VrfkitBuffer out", "vrfkit_gameplay_path(path, &out)", "VRFKIT_STATUS_OK",
                 "return 1", "fwrite(out.ptr, 1, out.len", "vrfkit_buffer_free(out)", "return failed"]
        positions = [c.body.index(token) for token in order]
        self.assertEqual(positions, sorted(positions))
        self.assertEqual(c.body.count("vrfkit_buffer_free"), 1)

    def test_readme_analytics(self):
        store("gameplay.json", gameplay({}, {}))
        for args in (
            "tactical --gameplay-json gameplay.json --format both --output tactics",
            "card gameplay.json --format markdown",
        ):
            self.assertIn("python3 -B -S -m vrfkit_tools " + args, self.readme)
            self.assertEqual(run(*shlex.split(args))[0], 0)
        self.assertTrue(json.loads(Path("tactics.json").read_bytes()))
        self.assertTrue(Path("tactics.md").stat().st_size)

    def test_analytics_outputs_and_difference_exit_codes(self):
        store("gameplay.json", gameplay({}, {}))
        store("candidate.json", gameplay({}, {}))
        store("viewer.json", viewer())
        for command in (
            "aggregate --gameplay-json gameplay.json --role attack --metrics win,plant --output pooled.json",
            "tactical --gameplay-json gameplay.json --format both --output tactics",
            "card gameplay.json --format html --lang ko --output card.html",
            "export-formats --gameplay-json gameplay.json --format sqlite --output rounds.sqlite",
            "map viewer.json --bin-cm 200 --top-k 5 --format both --output locations",
            "session --gameplay-json gameplay.json --lang en --csv --ndjson --output session",
        ):
            self.example(command)
        with closing(sqlite3.connect("rounds.sqlite")) as database:
            self.assertEqual(database.execute("SELECT count(*) FROM rounds").fetchone(), (2,))
            views = database.execute("SELECT name FROM sqlite_master WHERE type='view'")
            self.assertTrue({"v_player_kda", "v_site_outcomes", "v_round_summary"} <= {n for n, in views})
        for name in ("pooled.json", "card.html", "locations.svg", "locations.json", "session/manifest.json"):
            self.assertGreater(Path(name).stat().st_size, 0)
        diff = "diff gameplay.json candidate.json --kind gameplay --format json"
        self.assertTrue(json.loads(self.example(diff))["equivalent"])
        store("candidate.json", gameplay({}))
        self.assertFalse(json.loads(self.example(diff, expected=1))["equivalent"])
        Path("candidate.json").unlink()
        self.example(diff, expected=2)

    def test_documented_exit_codes_for_failed_checks_and_input_errors(self):
        store("damaged.json", {})
        examples = (
            ("--help", 0),
            ("review damaged.json", 1),
            ("review damaged.json --inspect --round-trip", 2),
            ("aggregate --gameplay-json damaged.json --output summary.json", 3),
            ("aggregate --gameplay-json missing.json --output summary.json", 4),
        )
        for command, expected in examples:
            with self.subTest(command=command):
                self.assertEqual(run(*shlex.split(command))[0], expected)
                self.assertIn(f"| Python tools | {expected} |", self.usage)
        cancelled = BatchResult(exported=0, skipped=0, failed=0, cancelled=1, scope=Scope(1, 0, 0))
        self.assertIn(f"| `export-replays` | {cancelled.status} |", self.usage)
        self.assertFalse(Path("summary.json").exists())

    def test_profile_controls_strict_and_quarantine(self):
        bundle = complete()
        store("viewer.json", core())
        store("enriched.json", bundle)
        store("core.json", core())
        store("main-review.json", independent(bundle))
        result = json.loads(self.example("review viewer.json --profile AUTO --round-trip"))
        self.assertFalse(result["review"])
        self.example("review enriched.json --profile V1_20_BRIDGE --require-review")
        page = (docs.ROOT / "docs/REVIEW_V1.md").read_text(encoding="utf-8")
        verified = self.example("review enriched.json --core core.json --main-only main-review.json --round-trip",
                                page=page)
        self.assertFalse(json.loads(verified)["warnings"])
        bundle["review"]["lastSeen"][0]["yaw"] = 360
        store("enriched.json", bundle)
        self.example("review enriched.json --profile V1_20_BRIDGE --require-review", expected=1)
        self.assertTrue(json.loads(self.example("review enriched.json --inspect"))["warnings"])

    def test_disabled_patch_and_mode_proposals(self):
        for name, label in (("before", "13.10"), ("after", "13.11")):
            store(name + ".json", {
                "replay_build": "++Ares-Core+release-" + label,
                "net_field_export_groups": [],
                "checkpoint_export_groups": [],
            })
        self.example("patch onboard --baseline before.json --target after.json --out proposal.json")
        report = json.loads(Path("proposal.json").read_bytes())
        self.assertEqual(report["decision"], "HOLD")
        self.assertFalse(report["scaffold"]["admit"])
        self.example("patch drift before.json after.json --jobs 2 --format both --out drift")
        self.assertEqual(json.loads(Path("drift.json").read_bytes())["samples"], 2)
        self.assertTrue(Path("drift.md").is_file())
        store("dossier.json", proposal())
        result = json.loads(self.example("mode verify dossier.json"))
        self.assertEqual(result["status"], "ready_for_review")
        self.assertFalse(result["profile_enabled"])
