"""Mode admission evidence must remain scoped, independent, and manual."""

from __future__ import annotations

import io
import json
import unittest
from contextlib import redirect_stderr, redirect_stdout
from copy import deepcopy
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

from tests.stdlib.mode_fixture import BUILD, proposal
from vrfkit_tools import cli, ops
from vrfkit_tools.core.mode_evidence import (
    CANDIDATES,
    OBSERVED,
    STATE_SLOTS,
    exact_reference,
    require_profile,
)


def modify(stream, op, *, both=True, last=False, **changes):
    rows = [r for r in stream["rust"]["windows"] if r["op"] == op]
    rows[-int(last)].update(changes)
    if both:
        stream["python"] = deepcopy(stream["rust"])


class ModeProposal(unittest.TestCase):
    def test_five_candidates_are_only_manual(self):
        for mode in CANDIDATES:
            with self.subTest(mode=mode):
                data = proposal(mode)
                original = deepcopy(data)
                result = ops.verify_mode(data)
                self.assertEqual(data, original)
                self.assertEqual(result["status"], "ready_for_review")
                self.assertIs(result["profile_enabled"], False)
                self.assertEqual(result["main"]["streams"], 2)
                self.assertEqual(result["checkpoints"]["verifier_refusals"], 16)
                self.assertEqual(result["control"]["main"]["negative_refusals"], 8)
                self.assertNotIn("CANARY", json.dumps(result))
                with self.assertRaisesRegex(ops.Refusal, "unverified_profile"):
                    require_profile(mode, BUILD)
        self.assertEqual(len(STATE_SLOTS), 29)
        self.assertEqual(sum(map(len, OBSERVED.values())), 37)

    def test_exact_guid_and_zero_extension(self):
        self.assertEqual(exact_reference(b"\xff\xff\xff\xff\x1e", 40), (1 << 32) - 1)
        self.assertEqual(exact_reference(b"\x01\x02", 16, 128), 128)
        for raw, width in ((b"\x0b\x00", 16), (b"\xff" * 4 + b"\x20", 40), (b"\x02", 7), (b"\x03", 8)):
            with self.subTest(width=width), self.assertRaises(ops.Refusal):
                exact_reference(raw, width)

    def test_negative_controls_must_be_positive_integers(self):
        for reader in ("rust", "python"):
            for count in (True, 0, -1, 1.0, None):
                data = proposal()
                stream = data["captures"][2]["streams"][1]
                stream[reader]["refusals"]["truncated_body"] = count
                with self.assertRaisesRegex(ops.Refusal, "number"):
                    ops.verify_mode(data)

    def test_missing_and_copied_holdout(self):
        data = proposal()
        _, holdout, source = data["captures"]
        holdout["streams"] = deepcopy(source["streams"])
        with self.assertRaisesRegex(ops.Refusal, "duplicate_capture"):
            ops.verify_mode(data)
        data = proposal()
        holdout = data["captures"][1]
        holdout["inventory"]["checkpoints"].clear()
        holdout["streams"].pop()
        with self.assertRaisesRegex(ops.Refusal, "checkpoint_coverage"):
            ops.verify_mode(data)

    def test_snapshots_cannot_borrow_scores_or_codes(self):
        data = proposal()
        stream = data["captures"][1]["streams"][1]
        stream["truth"]["scores"][0] = 0
        with self.assertRaisesRegex(ops.Refusal, "holdout"):
            ops.verify_mode(data)
        data = proposal()
        stream = data["captures"][1]["streams"][1]
        modify(stream, "score", code=2)
        with self.assertRaisesRegex(ops.Refusal, "unwitnessed_code") as error:
            ops.verify_mode(data)
        self.assertEqual(error.exception.codes, (2,))
        modify(stream, "score", code=8)
        with self.assertRaisesRegex(ops.Refusal, "unknown_code"):
            ops.verify_mode(data)

    def test_parity_is_type_exact_and_truth_is_independent(self):
        for change in ({"used": 6.0}, {"code": True}, {"t": -0.0}, {"raw": "00"}):
            data = proposal()
            stream = data["captures"][1]["streams"][0]
            modify(stream, "live", both=False, **change)
            with self.assertRaisesRegex(ops.Refusal, "parity"):
                ops.verify_mode(data)
        data = proposal("Deathmatch")
        stream = data["captures"][1]["streams"][0]
        stream["truth"]["ranking"] = [1, 2, 3]
        with self.assertRaisesRegex(ops.Refusal, "holdout"):
            ops.verify_mode(data)

    def test_canonical_window_and_declaration_mutations(self):
        for change in (
            {"actor": 2},
            {"channel": 7},
            {"packet": 90},
            {"t": -1},
            {"width": 7},
            {"raw": "80"},
            {"used": 7},
            {"shape": 2},
            {"args": [1]},
            {"delta": 0},
            {"used": False},
        ):
            data = proposal()
            modify(data["captures"][2]["streams"][1], "score", **change)
            with self.subTest(key=list(change)), self.assertRaises(ops.Refusal):
                ops.verify_mode(data)
        data = proposal()
        stream = data["captures"][1]["streams"][1]
        stream["declarations"]["score"]["codes"].append(3)
        with self.assertRaisesRegex(ops.Refusal, "unwitnessed_layout"):
            ops.verify_mode(data)

    def test_unsupported_rules_lifetime_and_registry(self):
        for section, change in (
            ("provenance", {"queue": "custom"}),
            ("provenance", {"source": "parser"}),
            ("provenance", {"region": "china"}),
            ("provenance", {"units": [1, 2]}),
            ("inventory", {"event_bytes": 1}),
            ("inventory", {"chunks": 1}),
        ):
            data = proposal()
            data["captures"][2][section].update(change)
            with self.assertRaises(ops.Refusal):
                ops.verify_mode(data)
        for key, value in (("actor", False), ("raw", "ff"), ("packet", -1), ("handle", 1), ("objects", [])):
            data = proposal()
            data["captures"][2]["streams"][1]["identity"][key] = value
            with self.assertRaises(ops.Refusal):
                ops.verify_mode(data)
        data = proposal()
        actors = data["captures"][1]["streams"][1]["actors"]
        actors.append([18, "Example", 4, 90, None])
        self.assertFalse(ops.verify_mode(data)["profile_enabled"])
        actors[-1][3] -= 1
        with self.assertRaisesRegex(ops.Refusal, "lifetime"):
            ops.verify_mode(data)

    def test_required_evidence_is_per_capture(self):
        for mode, operation, change, reason in (
            ("Team Deathmatch", "death", [2, 204, 0, None], "mode_evidence"),
            ("Deathmatch", "spawn", [0, 200], "spawn"),
            ("Custom", "modifiers", [1, 0, 0], "modifier_baseline"),
            ("Escalation", "credit", [0, 9], "threshold"),
            ("Skirmish", "equip", [0, 4], "loadout"),
        ):
            data = proposal(mode, snapshots=False)
            stream = data["captures"][2]["streams"][0]
            modify(stream, operation, args=change, last=operation == "spawn")
            with self.subTest(mode=mode), self.assertRaisesRegex(ops.Refusal, reason):
                ops.verify_mode(data)

    def test_modifier_effect_and_phase_clock(self):
        data = proposal("Custom")
        result = ops.verify_mode(data)
        self.assertEqual(result["main"]["modified_pause"], 2)
        self.assertEqual(result["control"]["main"]["modified_pause"], 0)
        modify(data["captures"][1]["streams"][0], "clock", last=True, args=[1])
        with self.assertRaisesRegex(ops.Refusal, "paused_clock"):
            ops.verify_mode(data)

    def test_path_input_strict_json_limit_and_private_cli(self):
        root = Path(self.enterContext(TemporaryDirectory()))
        path = root / "CANARY"
        content = json.dumps(proposal("Custom", snapshots=False))
        path.write_text(content, encoding="utf-8")
        self.assertEqual(ops.verify_mode(str(path))["checkpoints"], {})
        with patch("vrfkit_tools.ops.mode.MAX_TRACE_BYTES", 20), self.assertRaisesRegex(ops.Refusal, "limit"):
            ops.verify_mode(path)
        for raw, code in (
            (content, 0),
            (content.replace('"schema": 1', '"schema": 1, "schema": 1'), 1),
            (content.replace('"schema": 1', '"schema": -0'), 1),
            ('{"CANARY":NaN}', 1),
        ):
            path.write_text(raw, encoding="utf-8")
            out, err = io.StringIO(), io.StringIO()
            with redirect_stdout(out), redirect_stderr(err):
                self.assertEqual(cli.main(["mode", "verify", str(path)]), code)
            report = err.getvalue() if code else out.getvalue()
            self.assertIs(json.loads(report)["profile_enabled"], False)
            self.assertNotIn(str(root), report)
            self.assertNotIn("CANARY", report)
