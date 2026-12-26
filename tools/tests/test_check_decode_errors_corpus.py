"""Guards for the corpus decode-error gate: every way it could print OK over
an export that failed, decoded nothing, or printed a line the gate never read.
The summary patterns themselves are test_summary_counters.py's.
"""
import contextlib
import io
import re
import subprocess
import sys
import unittest
from unittest import mock


from support import CONSOLE_CASES, TempDirTestCase, run_cli
import check_decode_errors_corpus as guard

#: The main-pass sink lines, failure counters at zero. Values from a real 13.02
#: `--checkpoints` export log, except synthetic CNC, movement, route, FocusProjectiles trailer and walk lines;
#: the network lines are the 13.01 reference replay's (tools/baselines/export_02d4d478.json).
CLEAN_SINK = """
Content blocks:   608080
RPCs:             342990
Actor opens:      2028
Bunches:          530401
Malformed pkts:   0
Partial bunches:  131 attempted / 0 errors / 131 accepted fragments / 56 completed
Bunch header fails: 0
Content failures: 0 malformed / 0 transform / 0 field / 0 RPC loss / 6490 unresolved RPC raw
Content framing fails: 0
Unfinished partials: 0 (0 bits)
Channel reopens:  0
Opens w/o spawn:  0
Failed reopens:   0
Unopened channel: 0 bunches / 0 bits
Resource limits:  0 channel / 0 partial reassembly
RepLayout exports: 0
GUID mapping:     0 package maps / 0 exported / 0 required
RPC suffix bits:  23581
Movement rows:     2407298
Movement errors:   0
Movement properties: 0 skipped / 0 skipped bits / 9 fast-forward flags
Array decode:      25052 elements / 96076 fields / 0 errors / 0 truncations
Array residual:    0 root bits / 0 nested bits / 0 implicit ends
Array leaf errs:   0
Array leaf refusals: 0
Route children:    41 player info / 12 rewards / 30 selected / 55 kills / 380 active effects / 21 ignore actors / 9 blinds / 144 projectile path / 0 focus projectiles / 0 visible overrides / 0 using characters / 0 spawned attributes / 0 spotted characters / 0 effect locations / 0 actor list actors / 0 playspace auth playspaces / 0 attach children / 0 attachment data assets
Truncated RPCs:    0
RPC param walks:   338107
CNC brute force:   454 attempted / 0 unwalked
Movement components: 3 attempted / 3 complete / 0 errors / 0 empty
Component envelopes: 3 validated / 90 payload bytes / 5 unused bits
Component headers: 3 input / 2 discrepancy
ActiveBlinds trailers: 3 empty deltas
VisibleOverrides trailers: 0 empty deltas
FocusProjectiles trailers: 0 empty deltas
EffectLocations trailers: 0 empty deltas
FocusProjectiles refused: 0 parent updates with a mismatched declaration
ActorListActors trailers: 0 empty deltas
PlayspaceAuthPlayspaces trailers: 0 empty deltas
ActorListActors refused: 0 parent updates with a mismatched declaration
PlayspaceAuthPlayspaces refused: 0 parent updates with a mismatched declaration
AttachChildren trailers: 0 empty deltas
AttachmentDataAssets trailers: 0 empty deltas
AttachChildren refused: 0 parent updates with a mismatched declaration
AttachmentDataAssets refused: 0 parent updates with a mismatched declaration
"""

#: Measured on a live export: 742738 + 0 + 72644 + 171605 + 1996 = 988983
#: matches "Rows offered" only with `No field name` in the sum.
LIVE_EXPORT = """
Rows offered:      988983
Decoded OK:        742738
Decode errors:     0
Raw/Skip:          72644
Not in table:      171605
No field name:     1996
Struct blobs:      63 decoded / 0 failed
Reward opaque:     4470 empty variants
""" + CLEAN_SINK

#: The `=== Checkpoints ===` block, as summary.rs's print_checkpoints prints it.
CLEAN_WITH_CHECKPOINTS = LIVE_EXPORT + """
=== Checkpoints ===
  Checkpoints:      12
  Checkpoint net:   3691 bunches / 22247 blocks / 101007 fields / 170 RPCs
  Checkpoint partial:970 attempted / 0 errors / 970 accepted fragments / 293 completed
  Checkpoint loss:  0 malformed packets / 0 bunch headers / 0 malformed blocks / 0 transform / 0 field / 0 RPC / 0 unfinished partials (0 bits) / 2416 skipped bits
  Checkpoint framing fails: 0
  Checkpoint life:  0 deleted / 3014 opens / 0 closes / 0 live reopens / 0 opens without spawn
  Checkpoint unopened: 0 bunches / 0 bits / 0 failed reopens
  Checkpoint limits: 0 channel / 0 partial reassembly
  Checkpoint GUIDs: 0 package maps / 0 RepLayout exports / 0 exported / 0 required
  Overlay:          500 decoded / 0 errors / 20 raw-skip / 5 not-in-table / 2 unnamed / 4 conflicts / 1 effect blobs
  Checkpoint blobs: 8 decoded / 0 failed
  Checkpoint fails: 0 array / 0 truncated RPC / 0 movement
  Checkpoint array: 44652 elements / 364594 fields / 0 truncations / 0 root bits / 0 nested bits / 0 implicit ends
  Checkpoint leaf:  0 typed decode errors
  Checkpoint leaf refusals: 0
  Checkpoint route children: 40 player info / 10 rewards / 30 selected / 0 kills / 99 active effects / 0 ignore actors / 0 blinds / 0 projectile path / 0 focus projectiles / 0 visible overrides / 0 using characters / 0 spawned attributes / 0 spotted characters / 0 effect locations / 0 actor list actors / 0 playspace auth playspaces / 0 attach children / 0 attachment data assets
  Checkpoint RPC walks: 0
  Checkpoint reward opaque: 7 empty variants
  Checkpoint movement: 0 failures
  Checkpoint movement properties: 0 skipped / 0 skipped bits / 0 fast-forward flags
  Checkpoint movement components: 0 attempted / 0 complete / 0 errors / 0 empty
  Checkpoint component envelopes: 0 validated / 0 payload bytes / 0 unused bits
  Checkpoint component headers: 0 input / 0 discrepancy
  Checkpoint ActiveBlinds trailers: 1 empty deltas
  Checkpoint VisibleOverrides trailers: 0 empty deltas
  Checkpoint FocusProjectiles trailers: 0 empty deltas
  Checkpoint EffectLocations trailers: 0 empty deltas
  Checkpoint FocusProjectiles refused: 0 parent updates with a mismatched declaration
  Checkpoint ActorListActors trailers: 0 empty deltas
  Checkpoint PlayspaceAuthPlayspaces trailers: 0 empty deltas
  Checkpoint ActorListActors refused: 0 parent updates with a mismatched declaration
  Checkpoint PlayspaceAuthPlayspaces refused: 0 parent updates with a mismatched declaration
  Checkpoint AttachChildren trailers: 0 empty deltas
  Checkpoint AttachmentDataAssets trailers: 0 empty deltas
  Checkpoint AttachChildren refused: 0 parent updates with a mismatched declaration
  Checkpoint AttachmentDataAssets refused: 0 parent updates with a mismatched declaration
  Checkpoint suffix:0 RPC bits
  Checkpoint CNC:   3 RPC rows
  Checkpoint CNC brute force: 0 attempted / 0 unwalked
"""


class ReadCountersTests(unittest.TestCase):
    def test_focus_counters_are_required_in_each_requested_pass(self):
        for prefix in ("", "Checkpoint "):
            for name in ("FocusProjectiles trailers:", "FocusProjectiles refused:", "EffectLocations trailers:", "ActorListActors trailers:", "PlayspaceAuthPlayspaces trailers:", "ActorListActors refused:", "PlayspaceAuthPlayspaces refused:", "AttachChildren trailers:", "AttachmentDataAssets trailers:", "AttachChildren refused:", "AttachmentDataAssets refused:"):
                with self.subTest(prefix=prefix, name=name):
                    label = prefix + name
                    text = "\n".join(line for line in CLEAN_WITH_CHECKPOINTS.splitlines()
                                     if not line.strip().startswith(label))
                    counters, error = guard.read_counters(text, 0, require_checkpoints=True)
                    self.assertIsNone(counters)
                    self.assertIn(label, error)
        text = CLEAN_WITH_CHECKPOINTS.replace(" / 0 focus projectiles / 0 visible overrides / 0 using characters / 0 spawned attributes / 0 spotted characters / 0 effect locations / 0 actor list actors / 0 playspace auth playspaces / 0 attach children / 0 attachment data assets", "", 1)
        counters, error = guard.read_counters(text, 0, require_checkpoints=True)
        self.assertIsNone(counters)
        self.assertIn("Route children:", error)

    def test_a_summary_reads_as_counters_and_the_checkpoint_block_only_when_asked(self):
        counters, err = guard.read_counters(LIVE_EXPORT, 0)
        self.assertEqual(err, "")
        self.assertEqual((counters["overlay_decoded_ok"], counters["overlay_no_field_name"],
                          counters["tracked_rewards_opaque_empty_variants"]), (742738, 1996, 4470))
        self.assertNotIn("cp_overlay_decoded_ok", counters)
        counters, err = guard.read_counters(CLEAN_WITH_CHECKPOINTS, 0, require_checkpoints=True)
        self.assertEqual(err, "")
        self.assertEqual((counters["cp_overlay_decoded_ok"],
                          counters["cp_overlay_handle_conflicts_refused"]), (500, 4))

    def test_a_nonzero_exit_is_not_a_clean_replay(self):
        """The summary prints before the Parquet files are finalised."""
        counters, err = guard.read_counters(LIVE_EXPORT, 1)
        self.assertIsNone(counters)
        self.assertIn("exit 1", err)

    def test_unreconciled_movement_component_accounting_is_unreadable_in_each_pass(self):
        """attempted = complete + errors: every count present and every
        failure counter zero, but the components do not add up."""
        for old, new, problem in (
                ("Movement components: 3 attempted", "Movement components: 4 attempted",
                 "native movement counters: attempted != complete + errors"),
                ("Checkpoint movement components: 0 attempted",
                 "Checkpoint movement components: 1 attempted",
                 "cp_native movement counters: attempted != complete + errors")):
            with self.subTest(line=old):
                text = CLEAN_WITH_CHECKPOINTS.replace(old, new, 1)
                self.assertNotEqual(text, CLEAN_WITH_CHECKPOINTS)
                counters, err = guard.read_counters(text, 0, require_checkpoints=True)
                self.assertIsNone(counters)
                self.assertIn(problem, err)

    def test_a_missing_line_makes_the_replay_unreadable_and_is_named(self):
        text = "\n".join(l for l in LIVE_EXPORT.splitlines() if "No field name" not in l)
        counters, err = guard.read_counters(text, 0)
        self.assertIsNone(counters)
        self.assertTrue(err.startswith("no 'No field name: {}' line"), err)
        counters, err = guard.read_counters(LIVE_EXPORT, 0, require_checkpoints=True)
        self.assertIsNone(counters)
        self.assertTrue(err.startswith("no 'Checkpoint net: "), err)


#: Corpus totals from a working run: every work counter moved.
WORKING_TOTALS = {"overlay_decoded_ok": 129000, "struct_blobs_decoded": 63,
                  "array_elements_decoded": 25052, "array_fields_emitted": 96076,
                  "movement_rows": 2407298, "rpc_param_walks": 338107,
                  "content_blocks": 608080, "rpcs": 342990, "actor_opens": 2028,
                  "bunches": 530401, "partial_fragments": 131,
                  "cp_overlay_decoded_ok": 500,
                  "cp_struct_blobs_decoded": 8, "cp_array_elements_decoded": 44652,
                  "cp_array_fields_emitted": 364594,
                  "cp_content_blocks": 22247, "cp_rpcs": 170, "cp_actor_opens": 3014,
                  "cp_bunches": 3691, "cp_partial_fragments": 970}

#: `(work counter, the label its failure must start with, a gate it must name)`.
WORK_CASES = (
    (False, "overlay_decoded_ok", "Decoded OK", "Decode errors"),
    (False, "struct_blobs_decoded", "Struct blobs decoded", "Struct blobs failed"),
    (False, "array_elements_decoded", "Array decode elements", "Array residual root bits"),
    (False, "array_fields_emitted", "Array decode fields", "Array leaf errs"),
    (False, "movement_rows", "Movement rows", "Movement errors"),
    (False, "rpc_param_walks", "RPC param walks", "Truncated RPCs"),
    (False, "content_blocks", "Content blocks", "Content failures transform"),
    (False, "rpcs", "RPCs", "Content failures RPC loss"),
    (False, "actor_opens", "Actor opens", "Failed reopens"),
    (False, "bunches", "Bunches", "Unopened channel bits"),
    (False, "partial_fragments", "Partial bunches accepted fragments", "Partial bunches errors"),
    (True, "cp_overlay_decoded_ok", "Checkpoint Overlay decoded", "Checkpoint Overlay errors"),
    (True, "cp_struct_blobs_decoded", "Checkpoint blobs decoded", "Checkpoint blobs failed"),
    (True, "cp_array_elements_decoded", "Checkpoint array elements", "Checkpoint fails array"),
    (True, "cp_array_fields_emitted", "Checkpoint array fields",
     "Checkpoint leaf typed decode errors"),
    (True, "cp_content_blocks", "Checkpoint net blocks", "Checkpoint loss transform"),
    (True, "cp_rpcs", "Checkpoint net RPCs", "Checkpoint loss RPC"),
    (True, "cp_actor_opens", "Checkpoint life opens", "Checkpoint life opens without spawn"),
    (True, "cp_bunches", "Checkpoint net bunches", "Checkpoint loss bunch headers"),
    (True, "cp_partial_fragments", "Checkpoint partial accepted fragments",
     "Checkpoint loss unfinished partials"),
)


class DeadCounterTests(unittest.TestCase):
    """Corpus totals that must have moved, in both passes."""

    def test_each_work_counter_at_zero_or_absent_is_named_alone_with_its_gates(self):
        for checkpoint, key, label, gate in WORK_CASES:
            must_move = guard.PASSES[checkpoint][1]
            self.assertEqual(guard.dead_counters(WORKING_TOTALS, must_move), [])
            for totals in (dict(WORKING_TOTALS, **{key: 0}),
                           {k: v for k, v in WORKING_TOTALS.items() if k != key}):
                with self.subTest(counter=key, absent=key not in totals):
                    dead = guard.dead_counters(totals, must_move)
                    self.assertEqual(len(dead), 1, dead)
                    self.assertTrue(dead[0].startswith(f"{label} totalled 0"), dead)
                    self.assertIn(gate, dead[0])

    def test_a_pass_that_decoded_nothing_fails_on_every_work_counter(self):
        for checkpoint in (False, True):
            must_move = guard.PASSES[checkpoint][1]
            self.assertEqual(len(guard.dead_counters({}, must_move)), len(must_move))


class ReconcileTests(unittest.TestCase):
    """The five printed overlay buckets must add up to `Rows offered`."""

    def test_the_live_export_reconciles(self):
        counters, err = guard.read_counters(LIVE_EXPORT, 0)
        self.assertEqual(err, "")
        self.assertIsNone(guard.reconcile(counters))

    def test_a_mismatch_is_reported_with_both_numbers(self):
        counters, _ = guard.read_counters(LIVE_EXPORT, 0)
        problem = guard.reconcile(dict(counters, overlay_no_field_name=0))
        self.assertIn("988,983", problem)
        self.assertIn("986,987", problem)  # the wrong sum without no_field_name

    def test_an_absent_bucket_is_a_loud_error_not_a_silent_zero(self):
        counters, _ = guard.read_counters(LIVE_EXPORT, 0)
        del counters["overlay_no_field_name"]
        with self.assertRaises(KeyError):
            guard.reconcile(counters)


class ArgParsingTests(unittest.TestCase):
    def test_every_flag_is_opt_in(self):
        plain = guard.parse_args(["vrfkit.exe", "corpus"])
        for flag in ("recursive", "checkpoints", "redact_identifiers"):
            with self.subTest(flag=flag):
                self.assertFalse(getattr(plain, flag))
                given = guard.parse_args(["vrfkit.exe", "corpus", "--" + flag.replace("_", "-")])
                self.assertTrue(getattr(given, flag))

    def test_invalid_jobs_and_negative_limit_are_parser_errors(self):
        for flag, value in (("--jobs", "0"), ("--jobs", "-1"), ("--limit", "-1")):
            with self.subTest(flag=flag, value=value):
                err = io.StringIO()
                with contextlib.redirect_stderr(err), self.assertRaises(SystemExit) as raised:
                    guard.parse_args(["vrfkit.exe", "corpus", flag, value])
                self.assertEqual(raised.exception.code, 2)
                self.assertIn(flag, err.getvalue())

    def test_limit_zero_is_allowed(self):
        self.assertEqual(guard.parse_args(["vrfkit.exe", "corpus", "--limit", "0"]).limit, 0)


class FailureTests(unittest.TestCase):
    def test_each_failure_counter_fails_its_replay_in_its_pass(self):
        clean, err = guard.read_counters(CLEAN_WITH_CHECKPOINTS, 0, require_checkpoints=True)
        self.assertEqual(err, "")
        self.assertEqual(guard.replay_failures(clean, checkpoints=True), [])
        for key in guard.PASSES[False][0] + guard.PASSES[True][0]:
            with self.subTest(counter=key):
                self.assertEqual(guard.replay_failures(dict(clean, **{key: 7}), checkpoints=True),
                                 [(key, 7)])

    def test_a_handle_conflict_is_read_but_is_not_a_failure(self):
        """A conflict is the overlay refusing to type a renamed handle."""
        clean, _ = guard.read_counters(CLEAN_WITH_CHECKPOINTS, 0, require_checkpoints=True)
        counters = dict(clean, cp_overlay_handle_conflicts_refused=99)
        self.assertEqual(guard.replay_failures(counters, checkpoints=True), [])

    def test_an_absent_failure_counter_is_a_loud_error_not_a_silent_zero(self):
        counters, _ = guard.read_counters(LIVE_EXPORT, 0)
        del counters["array_leaf_decode_errors"]
        with self.assertRaises(KeyError):
            guard.replay_failures(counters, checkpoints=False)

    def test_the_gates_are_verify_build_corpus_sink_zero(self):
        """A counter added to the shared SINK_ZERO (summary_counters.py, which
        verify_build_corpus.py and benchmark_resources.py both import and which
        needs nothing beyond the standard library) must be gated here too."""
        sink_zero = guard.sc.SINK_ZERO
        self.assertEqual({"overlay_decoded_err" if k == "overlay_decode_errors" else k
                          for k in guard.FAILURES}, set(sink_zero))
        self.assertEqual(set(guard.CHECKPOINT_FAILURES), {"cp_" + k for k in guard.FAILURES}
                         | {"cp_" + k for k in guard.sc.CHECKPOINT_SINK_ZERO})

    def test_both_passes_gate_every_network_loss_the_other_audits_gate(self):
        """All of NET_ZERO, not the part of it that happens to be read, and the
        `rpc_loss` verify_build_corpus.py nets itself."""
        for prefix, checkpoint in (("", False), ("cp_", True)):
            with self.subTest(checkpoint=checkpoint):
                wanted = {prefix + key for key in (*guard.sc.NET_ZERO, "rpc_payloads_lost")}
                self.assertEqual(wanted - set(guard.PASSES[checkpoint][0]), set())
                self.assertEqual(wanted - set(guard.sc.keys("G", checkpoint)), set())

    def test_both_passes_gate_unknown_movement_properties_including_zero_width(self):
        counters, err = guard.read_counters(CLEAN_WITH_CHECKPOINTS, 0, require_checkpoints=True)
        self.assertEqual(err, "")
        self.assertEqual(counters["movement_fast_forward_flags"], 9)
        self.assertEqual(guard.replay_failures(counters, True), [])
        for prefix in ("", "cp_"):
            for suffix in ("skipped_properties", "skipped_property_bits"):
                key = prefix + "movement_" + suffix
                with self.subTest(key=key):
                    self.assertEqual(guard.replay_failures(counters | {key: 1}, True), [(key, 1)])

    def test_legitimately_nonzero_network_counters_are_read_but_never_gated(self):
        """Preserved RPC payloads and suffix bits are measured shapes: pinned
        by check_export_baseline.py, never zero gates here."""
        clean, err = guard.read_counters(CLEAN_WITH_CHECKPOINTS, 0, require_checkpoints=True)
        self.assertEqual(err, "")
        self.assertEqual((clean["unresolved_rpc_payloads_preserved"],
                          clean["rpc_suffix_bits_dropped"]), (6490, 23581))
        for key in ("unresolved_rpc_payloads_preserved", "rpc_suffix_bits_dropped"):
            with self.subTest(key=key):
                self.assertEqual(guard.replay_failures(dict(clean, **{key: 9}), True), [])
                self.assertIn(key, guard.sc.keys("P", False))
        self.assertEqual(clean["cp_skipped_bits"], 2416)  # preserved unresolved RPCs
        self.assertEqual(guard.replay_failures(clean, True), [])

    def test_each_network_line_is_required(self):
        for label in ("Content failures:", "Failed reopens:", "Unopened channel:",
                      "RPC suffix bits:", "Content blocks:", "Bunches:"):
            with self.subTest(label=label):
                text = "\n".join(line for line in LIVE_EXPORT.splitlines()
                                 if not line.startswith(label))
                counters, error = guard.read_counters(text, 0)
                self.assertIsNone(counters)
                self.assertIn(label, error)


class LivenessCoverageTests(unittest.TestCase):
    """Every failure gate is backed by a work counter that must move, or is
    declared unbacked with a reason -- never neither."""

    def test_every_gate_is_backed_or_declared_unbacked_exactly_once(self):
        for checkpoint, (failures, must_move, unbacked) in guard.PASSES.items():
            with self.subTest(checkpoint=checkpoint):
                claimed = [gate for _key, gates in must_move for gate in gates]
                claimed += [key for key, why in unbacked if why.strip()]
                self.assertEqual(sorted(claimed), sorted(failures))

    def test_every_work_counter_is_read_and_is_not_itself_a_failure(self):
        for checkpoint, (failures, must_move, _unbacked) in guard.PASSES.items():
            for key, gates in must_move:
                with self.subTest(work=key):
                    self.assertIn(key, guard.sc.keys("G", checkpoint))
                    self.assertNotIn(key, failures)
                    self.assertTrue(gates)


#: Stand-in for `vrfkit.exe` as `_export_one` invokes it: a file named `export`
#: run under `sys.executable`. Its output depends on the replay's filename.
FAKE_EXPORT_SCRIPT = '''\
import sys
from pathlib import Path

argv = sys.argv
out = Path(argv[argv.index("--out") + 1])
out.mkdir(parents=True, exist_ok=True)
name = Path(argv[1]).name

SINK = """
Content blocks:    50
RPCs:              30
Actor opens:       6
Bunches:           70
Malformed pkts:    0
Partial bunches:   8 attempted / 0 errors / 8 accepted fragments / 3 completed
Bunch header fails: 0
Content failures:  0 malformed / 0 transform / 0 field / 0 RPC loss / 3 unresolved RPC raw
Content framing fails: 0
Unfinished partials: 0 (0 bits)
Channel reopens:   0
Opens w/o spawn:   0
Failed reopens:    0
Unopened channel:  0 bunches / 0 bits
Resource limits:   0 channel / 0 partial reassembly
RepLayout exports: 0
GUID mapping:      0 package maps / 0 exported / 0 required
RPC suffix bits:   9
Movement rows:     100
Movement errors:   0
Movement properties: 0 skipped / 0 skipped bits / 9 fast-forward flags
Array decode:      10 elements / 40 fields / 0 errors / 0 truncations
Array residual:    0 root bits / 0 nested bits / 0 implicit ends
Array leaf errs:   0
Array leaf refusals: 0
Route children:    1 player info / 1 rewards / 1 selected / 1 kills / 1 active effects / 1 ignore actors / 1 blinds / 1 projectile path / 0 focus projectiles / 0 visible overrides / 0 using characters / 0 spawned attributes / 0 spotted characters / 0 effect locations / 0 actor list actors / 0 playspace auth playspaces / 0 attach children / 0 attachment data assets
Truncated RPCs:    0
RPC param walks:   20
CNC brute force:   4 attempted / 0 unwalked
Movement components: 5 attempted / 5 complete / 0 errors / 0 empty
Component envelopes: 5 validated / 150 payload bytes / 7 unused bits
Component headers: 5 input / 4 discrepancy
ActiveBlinds trailers: 2 empty deltas
VisibleOverrides trailers: 0 empty deltas
FocusProjectiles trailers: 0 empty deltas
EffectLocations trailers: 0 empty deltas
FocusProjectiles refused: 0 parent updates with a mismatched declaration
ActorListActors trailers: 0 empty deltas
PlayspaceAuthPlayspaces trailers: 0 empty deltas
ActorListActors refused: 0 parent updates with a mismatched declaration
PlayspaceAuthPlayspaces refused: 0 parent updates with a mismatched declaration
AttachChildren trailers: 0 empty deltas
AttachmentDataAssets trailers: 0 empty deltas
AttachChildren refused: 0 parent updates with a mismatched declaration
AttachmentDataAssets refused: 0 parent updates with a mismatched declaration
"""

# Printed only when the gate passed --checkpoints on, as vrfkit does.
CHECKPOINTS = """
=== Checkpoints ===
  Checkpoint net:   3691 bunches / 22247 blocks / 101007 fields / 170 RPCs
  Checkpoint partial:970 attempted / 0 errors / 970 accepted fragments / 293 completed
  Checkpoint loss:  0 malformed packets / 0 bunch headers / 0 malformed blocks / 0 transform / 0 field / 0 RPC / 0 unfinished partials (0 bits) / 2416 skipped bits
  Checkpoint framing fails: 0
  Checkpoint life:  0 deleted / 3014 opens / 0 closes / 0 live reopens / 0 opens without spawn
  Checkpoint unopened: 0 bunches / 0 bits / 0 failed reopens
  Checkpoint limits: 0 channel / 0 partial reassembly
  Checkpoint GUIDs: 0 package maps / 0 RepLayout exports / 0 exported / 0 required
  Overlay:          500 decoded / 0 errors / 20 raw-skip / 5 not-in-table / 2 unnamed / 4 conflicts / 1 effect blobs
  Checkpoint blobs: 8 decoded / 0 failed
  Checkpoint fails: 0 array / 0 truncated RPC / 0 movement
  Checkpoint array: 30 elements / 90 fields / 0 truncations / 0 root bits / 0 nested bits / 0 implicit ends
  Checkpoint leaf:  0 typed decode errors
  Checkpoint leaf refusals: 0
  Checkpoint route children: 0 player info / 0 rewards / 0 selected / 0 kills / 0 active effects / 0 ignore actors / 0 blinds / 0 projectile path / 0 focus projectiles / 0 visible overrides / 0 using characters / 0 spawned attributes / 0 spotted characters / 0 effect locations / 0 actor list actors / 0 playspace auth playspaces / 0 attach children / 0 attachment data assets
  Checkpoint RPC walks: 0
  Checkpoint reward opaque: 0 empty variants
  Checkpoint movement properties: 0 skipped / 0 skipped bits / 0 fast-forward flags
  Checkpoint movement components: 0 attempted / 0 complete / 0 errors / 0 empty
  Checkpoint component envelopes: 0 validated / 0 payload bytes / 0 unused bits
  Checkpoint component headers: 0 input / 0 discrepancy
  Checkpoint ActiveBlinds trailers: 1 empty deltas
  Checkpoint VisibleOverrides trailers: 0 empty deltas
  Checkpoint FocusProjectiles trailers: 0 empty deltas
  Checkpoint EffectLocations trailers: 0 empty deltas
  Checkpoint FocusProjectiles refused: 0 parent updates with a mismatched declaration
  Checkpoint ActorListActors trailers: 0 empty deltas
  Checkpoint PlayspaceAuthPlayspaces trailers: 0 empty deltas
  Checkpoint ActorListActors refused: 0 parent updates with a mismatched declaration
  Checkpoint PlayspaceAuthPlayspaces refused: 0 parent updates with a mismatched declaration
  Checkpoint AttachChildren trailers: 0 empty deltas
  Checkpoint AttachmentDataAssets trailers: 0 empty deltas
  Checkpoint AttachChildren refused: 0 parent updates with a mismatched declaration
  Checkpoint AttachmentDataAssets refused: 0 parent updates with a mismatched declaration
  Checkpoint suffix:0 RPC bits
  Checkpoint CNC brute force: 0 attempted / 0 unwalked
"""

CLEAN = """
Rows offered:      100
Decoded OK:        90
Decode errors:     0
Raw/Skip:          5
Not in table:      3
No field name:     2
Struct blobs:      5 decoded / 0 failed
Reward opaque:     0 empty variants
"""


def emit(summary=CLEAN, sink=SINK, checkpoints=CHECKPOINTS):
    print(summary + sink + (checkpoints if "--checkpoints" in argv else ""))
    raise SystemExit(0)


if "badexit" in name:
    print("exporter crashed", file=sys.stderr)
    raise SystemExit(9)
if "nothingran" in name:
    # Every counter a legitimate zero.
    emit(re.sub(r"\\d+", "0", CLEAN), SINK.replace("10 elements / 40 fields", "0 elements / 0 fields"))
if "decodeerr" in name:
    emit(CLEAN.replace("Decoded OK:        90", "Decoded OK:        80")
         .replace("Decode errors:     0", "Decode errors:     10"))
if "missingcounter" in name:
    emit(CLEAN.replace("No field name:     2", ""))
if "mismatch" in name:
    # Every line present, but the five buckets undercount Rows offered by one.
    emit(CLEAN.replace("No field name:     2", "No field name:     1"))
if "cploss" in name:
    emit(checkpoints=CHECKPOINTS.replace("0 malformed blocks / 0 transform", "0 malformed blocks / 5 transform"))
if "cpsuffix" in name:
    emit(checkpoints=CHECKPOINTS.replace("Checkpoint suffix:0", "Checkpoint suffix:6"))
if "cpleaf" in name:
    emit(checkpoints=CHECKPOINTS.replace("Checkpoint leaf:  0", "Checkpoint leaf:  4"))
# The array walker never reached; every other counter is what a good run
# prints. The checkpoint name is tested first because it contains the other.
if "cpnoarray" in name:
    emit(checkpoints=CHECKPOINTS.replace("30 elements / 90 fields", "0 elements / 0 fields"))
if "noarray" in name:
    emit(sink=SINK.replace("10 elements / 40 fields", "0 elements / 0 fields"))
if "nowalk" in name:
    emit(sink=SINK.replace("RPC param walks:   20", "RPC param walks:   0"))
if "noframe" in name:
    emit(sink=SINK.replace("Content blocks:    50", "Content blocks:    0"))
if "unopened" in name:
    emit(sink=SINK.replace("Unopened channel:  0 bunches / 0 bits",
                           "Unopened channel:  2 bunches / 96 bits"))
if "unknownloss" in name:
    emit(sink=SINK.replace("0 RPC loss", "? RPC loss"))
emit()
'''.replace("import sys\n", "import re\nimport sys\n", 1)


class MainWiringTests(TempDirTestCase):
    def setUp(self):
        self.root = self.tmp()
        (self.root / "export").write_text(FAKE_EXPORT_SCRIPT, encoding="utf-8")
        self.corpus = self.root / "corpus"
        self.corpus.mkdir()
        self.enterContext(contextlib.chdir(self.root))

    def run_main(self, *names, extra_args=(), encoding=None, corpus=None):
        root = self.corpus if corpus is None else corpus
        for name in names:
            (root / name).write_bytes(b"not a real replay")
        code, out, _ = run_cli(guard.main, sys.executable, root, "--jobs", "1", *extra_args,
                               prog="check_decode_errors_corpus.py", merged=True, encoding=encoding)
        return code, out

    def test_a_clean_checkpoint_run_prints_every_total_and_what_backs_its_zeros(self):
        """Every total prints, zeros included, and the OK line separates the
        gates work backs from the ones nothing does."""
        code, output = self.run_main("a.vrf", extra_args=["--checkpoints"])
        self.assertEqual(code, 0, output)
        for line in (
            "Decode errors: 0", "Movement rows: 100", "Movement errors: 0",
            "Array decode: 10 elements / 40 fields / 0 errors / 0 truncations",
            "Array residual: 0 root bits / 0 nested bits / 0 implicit ends",
            "Array leaf errs: 0", "Array leaf refusals: 0", "Truncated RPCs: 0", "RPC param walks: 20",
            "Route children: 1 player info / 1 rewards / 1 selected / 1 kills / "
            "1 active effects / 1 ignore actors / 1 blinds / 1 projectile path / 0 focus projectiles / 0 visible overrides / 0 using characters / 0 spawned attributes / 0 spotted characters / 0 effect locations / 0 actor list actors / 0 playspace auth playspaces / 0 attach children / 0 attachment data assets",
            "CNC brute force: 4 attempted / 0 unwalked",
            "Movement properties: 0 skipped / 0 skipped bits / 9 fast-forward flags",
            "Movement components: 5 attempted / 5 complete / 0 errors / 0 empty",
            "Component envelopes: 5 validated / 150 payload bytes / 7 unused bits",
            "Component headers: 5 input / 4 discrepancy", "ActiveBlinds trailers: 2 empty deltas",
            "Overlay: 500 decoded / 0 errors / 20 raw-skip / 5 not-in-table / 2 unnamed / "
            "4 conflicts / 1 effect blobs",
            "Checkpoint array: 30 elements / 90 fields / 0 truncations / "
            "0 root bits / 0 nested bits / 0 implicit ends",
            "Checkpoint leaf: 0 typed decode errors", "Checkpoint leaf refusals: 0",
            "Checkpoint CNC brute force: 0 attempted / 0 unwalked",
            "Checkpoint movement properties: 0 skipped / 0 skipped bits / 0 fast-forward flags",
            "Checkpoint movement components: 0 attempted / 0 complete / 0 errors / 0 empty",
            "Checkpoint component envelopes: 0 validated / 0 payload bytes / 0 unused bits",
            "Checkpoint component headers: 0 input / 0 discrepancy",
            "Checkpoint ActiveBlinds trailers: 1 empty deltas",
        ):
            with self.subTest(line=line):
                self.assertRegex(output, rf"(?m)^  {re.escape(line)}$")
        self.assertRegex(
            output, r"(?m)^  unbacked gates: CNC brute force unwalked \(.+\)$")
        self.assertRegex(
            output, r"(?m)^  checkpoint unbacked gates: Checkpoint fails movement \(.+\); "
                    r"Checkpoint fails truncated RPC \(.+\); Checkpoint movement components errors "
                    r"\(.+\); Checkpoint movement properties skipped \(.+\); "
                    r"Checkpoint movement properties skipped bits \(.+\); "
                    r"Checkpoint CNC brute force unwalked \(.+\)$")
        ok = [line for line in output.splitlines() if line.startswith("OK:")]
        self.assertEqual(len(ok), 1, output)
        self.assertIn("0 on all 34 failure counters: 33 backed by work that moved (Decoded OK "
                      "90, Struct blobs decoded 5, Array decode elements 10, Array decode fields "
                      "40, Movement rows 100, RPC param walks 20, Content blocks 50, RPCs 30, "
                      "Actor opens 6, Bunches 70, Partial bunches accepted fragments 8), 1 with "
                      "no work counter (CNC brute force unwalked)", ok[0])
        for line in ("Content failures: 0 malformed / 0 transform / 0 field / 0 RPC loss / "
                     "3 unresolved RPC raw", "Failed reopens: 0",
                     "Unopened channel: 0 bunches / 0 bits", "Malformed pkts: 0",
                     "Resource limits: 0 channel / 0 partial reassembly", "RPC suffix bits: 9",
                     "Checkpoint framing fails: 0",
                     "Checkpoint suffix:0 RPC bits"):
            with self.subTest(line=line):
                self.assertRegex(output, rf"(?m)^  {re.escape(line)}$")
        self.assertIn("0 on all 35 failure counters: 28 backed by work that moved (Checkpoint Overlay decoded 500, "
                      "Checkpoint blobs decoded 8, Checkpoint array elements 30, Checkpoint "
                      "array fields 90, Checkpoint net blocks 22,247, Checkpoint net RPCs 170, "
                      "Checkpoint life opens 3,014, Checkpoint net bunches 3,691, Checkpoint partial "
                      "accepted fragments 970), 7 with no work counter (Checkpoint fails movement, "
                      "Checkpoint fails truncated RPC, Checkpoint suffix RPC bits, Checkpoint movement components errors, "
                      "Checkpoint movement properties skipped, Checkpoint movement properties skipped bits, "
                      "Checkpoint CNC brute force unwalked)",
                      ok[0])

    def test_a_failure_counter_fails_the_run_in_each_pass(self):
        """Asserted on the failure block's line: the totals print `Decode
        errors` on every run."""
        for name, extra, line in (
                ("decodeerr.vrf", (), "decodeerr.vrf: Decode errors=10"),
                ("cpleaf.vrf", ("--checkpoints",),
                 "cpleaf.vrf: Checkpoint leaf typed decode errors=4"),
                ("cploss.vrf", ("--checkpoints",), "cploss.vrf: Checkpoint loss transform=5"),
                ("cpsuffix.vrf", ("--checkpoints",), "cpsuffix.vrf: Checkpoint suffix RPC bits=6"),
                ("unopened.vrf", (),
                 "unopened.vrf: Unopened channel bunches=2, Unopened channel bits=96")):
            with self.subTest(name):
                code, output = self.run_main(name, extra_args=extra)
                (self.corpus / name).unlink()
                self.assertEqual(code, 1, output)
                self.assertIn(line, output)
                self.assertIn("Struct blob err:", output)
                self.assertNotRegex(output, "(?m)^OK:")

    def test_a_work_counter_that_never_moved_fails_the_run_in_each_pass(self):
        for name, extra, dead in (
                ("nothingran.vrf", (), "Decoded OK totalled 0"),
                ("noarray.vrf", (), "Array decode elements totalled 0"),
                ("nowalk.vrf", (), "RPC param walks totalled 0"),
                ("noframe.vrf", (), "Content blocks totalled 0"),
                ("cpnoarray.vrf", ("--checkpoints",), "Checkpoint array elements totalled 0")):
            with self.subTest(name):
                code, output = self.run_main(name, extra_args=extra)
                (self.corpus / name).unlink()
                self.assertEqual(code, 1, output)
                self.assertIn(dead, output)
                self.assertIn("never moved", output)

    def test_one_replay_that_did_the_work_keeps_the_corpus_alive(self):
        """Corpus totals: a replay whose walker found no array beside one
        whose walker did is not a dead counter."""
        code, output = self.run_main("a.vrf", "noarray.vrf")
        self.assertEqual(code, 0, output)

    def test_two_opposite_overlay_errors_cannot_cancel_out_in_the_corpus_totals(self):
        outputs = [(0, LIVE_EXPORT.replace("988983", n)) for n in ("988982", "988984")]
        with mock.patch.object(guard.sc, "vrfkit", side_effect=outputs):
            code, output = self.run_main("a.vrf", "b.vrf")
        self.assertEqual(code, 1, output)
        self.assertIn("a.vrf: the overlay categories do not reconcile", output)
        self.assertIn("b.vrf: the overlay categories do not reconcile", output)
        self.assertNotRegex(output, "(?m)^OK:")

    def test_an_unreadable_or_unreconciled_replay_fails_the_run(self):
        for name, expected in (("missingcounter.vrf", "did not report the counter"),
                               ("badexit.vrf", "did not report the counter"),
                               ("unknownloss.vrf", "no 'Content failures: "),
                               ("mismatch.vrf", "do not reconcile")):
            with self.subTest(name):
                code, output = self.run_main(name)
                (self.corpus / name).unlink()
                self.assertEqual(code, 1, output)
                self.assertIn(expected, output)

    def test_absent_executable_redacts_its_path_and_keeps_exit_status(self):
        exe = self.root / "private-user-dir" / "vrfkit.exe"
        for redact in (False, True):
            args = ("--redact-identifiers",) if redact else ()
            code, out, err = run_cli(guard.main, exe, self.corpus, *args,
                                     prog="check_decode_errors_corpus.py")
            self.assertEqual((code, out), (2, ""))
            self.assertIn("executable not found", err)
            if redact:
                self.assertNotIn("private-user-dir", err)
            else:
                self.assertIn(str(exe), err)

    def test_redaction_keeps_a_complete_counter_name_and_drops_the_exporter_tail(self):
        text = LIVE_EXPORT.replace("No field name:", "Other:") + "\nprivate-replay.vrf"
        with mock.patch.object(guard.sc, "vrfkit", return_value=(0, text)):
            code, output = self.run_main("a.vrf", extra_args=["--redact-identifiers"])
        self.assertEqual(code, 1, output)
        self.assertIn("replay-0001: missing summary line 'No field name'", output)
        self.assertNotIn("private-replay.vrf", output)

    def test_a_spawn_oserror_is_a_per_replay_error_and_redacts_its_path(self):
        secret = "/private/player/session-identifier.vrf"
        with mock.patch.object(guard.sc, "vrfkit",
                               side_effect=OSError(13, "Permission denied", secret)):
            code, output = self.run_main("a.vrf", extra_args=["--redact-identifiers"])
        self.assertEqual(code, 1, output)
        self.assertIn("replay-0001: could not start process", output)
        self.assertNotIn(secret, output)
        self.assertNotIn("session-identifier", output)

    def test_a_timed_out_export_removes_its_staging_sibling_too(self):
        roots = []

        def timeout_export(_exe, _verb, _replay, out, checkpoints, *, timeout):
            self.assertEqual(out.name, "export")
            self.assertFalse(out.exists())
            roots.append(out.parent)
            (out.parent / "unfinished-staging").mkdir()
            raise subprocess.TimeoutExpired("export", timeout)

        with mock.patch.object(guard.sc, "vrfkit", side_effect=timeout_export):
            result = guard._export_one(self.root / "exe", self.root / "one.vrf")
        self.assertEqual(result, (None, "timeout"))
        self.assertEqual(len(roots), 1)
        self.assertFalse(roots[0].exists())

    def test_a_mkdtemp_oserror_is_a_per_replay_error_and_redacts_its_path(self):
        secret = "/private/player/session-identifier.vrf"
        with mock.patch.object(guard.tempfile, "mkdtemp",
                               side_effect=OSError(13, "Permission denied", secret)):
            code, output = self.run_main("a.vrf", extra_args=["--redact-identifiers"])
        self.assertEqual(code, 1, output)
        self.assertIn("replay-0001: could not create temporary directory", output)
        self.assertNotIn(secret, output)
        self.assertNotIn("session-identifier", output)

    def test_limit_zero_keeps_every_discovered_replay(self):
        code, output = self.run_main("a.vrf", extra_args=["--limit", "0"])
        self.assertEqual(code, 0, output)
        self.assertIn("exporting 1 replays", output)
        self.assertNotIn("limited to", output)

    def test_a_timeout_is_reported_as_a_timeout_not_a_spawn_error(self):
        with mock.patch.object(guard.sc, "vrfkit",
                               side_effect=subprocess.TimeoutExpired("vrfkit", 600)):
            code, output = self.run_main("a.vrf")
        self.assertEqual(code, 1, output)
        self.assertIn("a.vrf: timeout", output)
        self.assertNotIn("could not start process", output)

    def test_non_ascii_paths_and_labels_on_a_restricted_console(self):
        for encoding, name, escaped in CONSOLE_CASES:
            with self.subTest(encoding=encoding):
                root = self.root / encoding / name
                root.mkdir(parents=True)
                code, out = self.run_main(encoding=encoding, corpus=root)
                self.assertEqual(code, 2, out)
                self.assertIn(escaped, out)
                code, out = self.run_main(f"badexit-{name}.vrf", encoding=encoding, corpus=root)
                self.assertEqual(code, 1, out)
                self.assertIn("badexit-" + escaped, out)
                self.assertNotIn("Traceback", out)
                code, out = self.run_main(f"badexit-{name}.vrf", encoding=encoding, corpus=root,
                                          extra_args=["--redact-identifiers"])
                self.assertEqual(code, 1, out)
                self.assertIn("replay-0001", out)
                self.assertNotIn(escaped, out)

    def test_no_vrf_files_is_a_controlled_failure(self):
        code, output = self.run_main()
        self.assertEqual(code, 2, output)

    def test_discovery_permission_error_is_a_controlled_redacted_failure(self):
        for redact in (False, True):
            extra = ("--redact-identifiers",) if redact else ()
            with (self.subTest(redact=redact),
                  mock.patch.object(guard.corpus_scan, "discover",
                                    side_effect=PermissionError("private-A-IDENTIFIER"))):
                code, output = self.run_main(extra_args=extra)
                self.assertEqual(code, 2, output)
                self.assertIn("FAILED", output)
                self.assertIn("PermissionError", output)
                self.assertEqual("private-A-IDENTIFIER" in output, not redact)
