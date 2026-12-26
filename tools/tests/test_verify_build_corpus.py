"""Ensure a uniform audit cannot turn missing work or preserved loss into a pass."""
from copy import deepcopy
import hashlib
import os
from pathlib import Path
import unittest
from unittest.mock import patch
import json
import subprocess
import tempfile
import time
from contextlib import ExitStack, redirect_stderr
from io import StringIO

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase, denied_listing, denied_stat
import verify_build_corpus as audit


#: Each sink event tally and the NetStats counter it must equal.
SINK_NET_PAIRS = (("sink_rpcs_emitted", "rpcs"), ("sink_actor_opens", "actor_opens"),
                  ("sink_actor_closes", "actor_closes"),
                  ("sink_content_blocks", "content_blocks"))


def guid_counts(**changes):
    counts = dict.fromkeys(audit.baseline.GUID_CROSSCHECK_KEYS, 0)
    counts.update(changes)
    return counts


def manifest():
    net = dict.fromkeys(audit.NET_ZERO, 0)
    net.update(content_blocks=100, skipped_bits=20, rpc_stream_failures=2,
               unresolved_rpc_payloads_preserved=2, rpcs=40, actor_opens=7,
               actor_closes=5)
    sink = dict.fromkeys(audit.SINK_ZERO, 0)
    sink.update(dict.fromkeys(audit.summary_counters.ROUTES, 0))
    sink.update(dict.fromkeys(audit.summary_counters.SINGLE_OBJECT_ARRAY_COUNTERS, 0))
    sink.update(overlay_decoded_ok=80, overlay_raw_or_skip=3, overlay_not_in_table=12,
                overlay_no_field_name=5, struct_blobs_decoded=2,
                rpc_suffix_bits_dropped=4, overlay_handle_conflicts_refused=1,
                cnc_bruteforce_payloads_attempted=6, cnc_bruteforce_payloads_unwalked=0,
                movement_component_streams=3, movement_component_complete=3,
                movement_component_errors=0, movement_component_empty=0, movement_fast_forward_flags=2,
                movement_component_envelopes=3, movement_component_payload_bytes=90,
                movement_component_unused_bits=5, movement_component_input_headers=3,
                movement_component_discrepancy_headers=2,
                active_blinds_empty_trailers=1, visible_character_overrides_empty_trailers=2,
                route_children_focus_projectiles=2, focus_projectiles_empty_trailers=3,
                focus_projectiles_declaration_refusals=4,
                ability_effect_locations_empty_trailers=5,
                sink_rpcs_emitted=40, sink_actor_opens=7, sink_actor_closes=5,
                sink_content_blocks=100)
    quality = dict.fromkeys(("content_blocks_lost", "event_trailing_bytes",
                            "replay_data_trailing_bytes", "event_layout_mismatches",
                            "overlay_error_buckets", "overlay_errors_reported",
                            "overlay_errors_unattributed", "unknown_chunks", "frame_non_finite_times"), 0)
    quality.update(checkpoints_enabled=True, net=net, sink=sink,
                   checkpoints={"net": deepcopy(net),
                                "sink": dict(deepcopy(sink), rpc_suffix_bits_dropped=0),
                                "checkpoint_chunks": 1, "checkpoint_trailing_bytes": 0,
                                "checkpoint_frame_non_finite_times": 0,
                                "checkpoint_dropped_field_exports": 0,
                                "checkpoint_replaced_export_groups": 0,
                                "checkpoint_renamed_field_exports": 0,
                                "checkpoint_actor_rows_dropped": 0})
    return {"quality": quality, "header_trailing_bytes": 0, "dropped_field_exports": 0,
            "replaced_export_groups": 0, "renamed_field_exports": 0}


def assert_no_private_root(case, text, root):
    rendered = text if isinstance(text, str) else json.dumps(text)
    for form in {str(root), json.dumps(str(root))[1:-1]}:
        case.assertNotIn(form, rendered)


class ManifestTests(unittest.TestCase):
    def test_network_zero_contract_is_independent_of_the_implementation(self):
        expected = {
            "malformed_packets", "partial_errors", "unfinished_partials", "unfinished_partial_bits",
            "bunch_header_failures", "content_block_framing_failures", "malformed_content_blocks",
            "transform_failures", "field_stream_failures", "channel_reopens_while_open",
            "actor_opens_missing_spawn", "channel_state_limit_failures", "partial_resource_limit_failures",
            "failed_reopens_while_open", "bunches_on_unopened_channel", "unopened_channel_bits",
            "package_map_exports", "rep_layout_export_bunches",
        }
        self.assertCountEqual(audit.NET_ZERO, expected)

    def test_sink_zero_contract_is_independent_of_the_implementation(self):
        self.assertCountEqual(audit.SINK_ZERO, {
            "overlay_decoded_err", "struct_blobs_failed", "movement_rpc_errors",
            "array_truncations", "array_errors", "array_unconsumed_nested_bits",
            "array_unconsumed_root_bits", "array_implicit_terminations", "array_leaf_decode_errors",
            "array_leaf_refusals", "truncated_rpcs", "cnc_bruteforce_payloads_unwalked",
            "movement_component_errors", "movement_skipped_properties", "movement_skipped_property_bits",
        })

    def test_schema_frame_header_and_checkpoint_losses_are_required_and_zero(self):
        data = manifest()
        for scope, names in (
            (data, ("header_trailing_bytes", "dropped_field_exports", "replaced_export_groups",
                    "renamed_field_exports")),
            (data["quality"], (
                "frame_non_finite_times", "content_blocks_lost", "event_trailing_bytes",
                "replay_data_trailing_bytes", "event_layout_mismatches", "overlay_error_buckets",
                "overlay_errors_reported", "overlay_errors_unattributed", "unknown_chunks")),
            (data["quality"]["checkpoints"], (
                "checkpoint_frame_non_finite_times", "checkpoint_trailing_bytes",
                "checkpoint_dropped_field_exports", "checkpoint_replaced_export_groups",
                "checkpoint_renamed_field_exports", "checkpoint_actor_rows_dropped")),
        ):
            for name in names:
                with self.subTest(name=name):
                    scope[name] = 9
                    counts, failures = audit.manifest_counts(data)
                    self.assertEqual(counts[name], 9)
                    self.assertEqual(failures, [f"{name}=9"])
                    scope[name] = True
                    with self.assertRaisesRegex(ValueError, name):
                        audit.manifest_counts(data)
                    del scope[name]
                    with self.assertRaises(KeyError):
                        audit.manifest_counts(data)
                    scope[name] = 0

    def test_obsolete_movement_contract_is_refused_in_each_pass(self):
        for scope in ("main", "checkpoint"):
            for key in audit.summary_counters.LEGACY_MOVEMENT_COUNTERS:
                with self.subTest(scope=scope, key=key):
                    data = manifest()
                    target = data["quality"] if scope == "main" else data["quality"]["checkpoints"]
                    target["sink"][key] = 0
                    with self.assertRaisesRegex(ValueError, "obsolete movement counter contract"):
                        audit.manifest_counts(data)

    def test_preserved_unknown_rpc_is_not_loss(self):
        counts, failures = audit.manifest_counts(manifest())
        self.assertEqual(failures, [])
        self.assertEqual(counts["main_rpc_loss"], 0)
        self.assertEqual(counts["main_overlay_offered"], 100)
        self.assertEqual(counts["main_skipped_bits"], 20)
        self.assertEqual(counts["main_rpc_suffix_bits_dropped"], 4)
        self.assertEqual(counts["checkpoint_rpc_suffix_bits_dropped"], 0)
        self.assertEqual(counts["main_route_children_focus_projectiles"], 2)
        self.assertEqual(counts["checkpoint_focus_projectiles_empty_trailers"], 3)
        self.assertEqual(counts["main_focus_projectiles_declaration_refusals"], 4)
        self.assertEqual(counts["main_ability_effect_locations_empty_trailers"], 5)
        self.assertEqual(counts["checkpoint_ability_effect_locations_empty_trailers"], 5)

    def test_each_failure_counter_is_observed_in_each_pass(self):
        for scope in ("main", "checkpoint"):
            for category, keys in (("net", audit.NET_ZERO), ("sink", audit.SINK_ZERO)):
                for key in keys:
                    with self.subTest(scope=scope, category=category, key=key):
                        data = manifest()
                        target = data["quality"] if scope == "main" else data["quality"]["checkpoints"]
                        target[category][key] = 1
                        self.assertIn(f"{scope}_{key}=1", audit.manifest_counts(data)[1])

    def test_rpc_suffix_bits_fail_the_checkpoint_pass_only(self):
        """Main-pass suffix bits are a measured delta shape, recorded; a
        checkpoint suffix has never been seen, so it fails."""
        for scope, failing in (("main", False), ("checkpoint", True)):
            with self.subTest(scope=scope):
                data = manifest()
                target = data["quality"] if scope == "main" else data["quality"]["checkpoints"]
                target["sink"]["rpc_suffix_bits_dropped"] = 9
                counts, failures = audit.manifest_counts(data)
                self.assertEqual(counts[f"{scope}_rpc_suffix_bits_dropped"], 9)
                self.assertEqual(f"{scope}_rpc_suffix_bits_dropped=9" in failures, failing,
                                 failures)

    def test_package_map_export_bunches_fail_each_pass(self):
        """Named here, not read from NET_ZERO, so dropping either term fails."""
        for scope in ("main", "checkpoint"):
            for key in ("package_map_exports", "rep_layout_export_bunches"):
                with self.subTest(scope=scope, key=key):
                    data = manifest()
                    target = data["quality"] if scope == "main" else data["quality"]["checkpoints"]
                    target["net"][key] = 1
                    self.assertIn(f"{scope}_{key}=1", audit.manifest_counts(data)[1])

    def test_each_run_level_count_must_be_zero(self):
        for key in ("content_blocks_lost", "unknown_chunks", "overlay_errors_reported",
                    "overlay_errors_unattributed"):
            with self.subTest(key=key):
                data = manifest()
                data["quality"][key] = 2
                self.assertIn(f"{key}=2", audit.manifest_counts(data)[1])

    def test_invalid_counters_are_not_zero(self):
        for bad in (None, -1, True, "0"):
            with self.subTest(bad=bad):
                data = manifest()
                data["quality"]["checkpoints"]["net"]["transform_failures"] = bad
                with self.assertRaises(ValueError):
                    audit.manifest_counts(data)

    def test_counters_above_u64_are_rejected(self):
        max_u64 = audit.summary_counters.U64_MAX
        self.assertEqual(audit.require_count({"count": max_u64}, "count"), max_u64)
        with self.assertRaises(ValueError):
            audit.require_count({"count": max_u64 + 1}, "count")

    def test_native_movement_counter_above_u64_is_invalid(self):
        counters = manifest()["quality"]["sink"]
        self.assertEqual(audit.summary_counters.movement_contract_errors(counters), [])
        counters["movement_component_payload_bytes"] = audit.summary_counters.U64_MAX + 1
        self.assertIn("movement_component_payload_bytes",
                      " ".join(audit.summary_counters.movement_contract_errors(counters)))

    def test_every_counter_the_manifest_carries_is_recorded_and_required(self):
        """Each is recorded under its pass's prefix, and deleting any one raises
        rather than reading as 0."""
        counts, failures = audit.manifest_counts(manifest())
        self.assertEqual(failures, [])
        quality = manifest()["quality"]
        places = [((), key) for key in quality if key not in ("checkpoints_enabled", "net",
                                                                "sink", "checkpoints")]
        places += [(("checkpoints",), key) for key in ("checkpoint_chunks",
                                                          "checkpoint_trailing_bytes")]
        for scope, path in (("main", ()), ("checkpoint", ("checkpoints",))):
            for category in ("net", "sink"):
                block = quality["checkpoints"] if path else quality
                for key, value in block[category].items():
                    self.assertEqual(counts[f"{scope}_{key}"], value, f"{scope}_{key}")
                    places.append((path + (category,), key))
        for path, key in places:
            with self.subTest(path=path, key=key):
                data = manifest()
                target = data["quality"]
                for part in path:
                    target = target[part]
                target[key] = 2**64
                with self.assertRaises(ValueError):
                    audit.manifest_counts(data)
                del target[key]
                with self.assertRaises(KeyError):
                    audit.manifest_counts(data)

    def test_native_counter_contract_and_positive_work_are_required_in_each_pass(self):
        for scope in ("main", "checkpoint"):
            for key, value in (("movement_component_streams", 4),
                               ("movement_component_envelopes", 2),
                               ("movement_component_unused_bits", 22),
                               ("movement_component_input_headers", 2),
                               ("movement_component_discrepancy_headers", 4)):
                with self.subTest(scope=scope, key=key):
                    data = manifest()
                    target = data["quality"] if scope == "main" else data["quality"]["checkpoints"]
                    target["sink"][key] = value
                    self.assertTrue(audit.manifest_counts(data)[1])
            data = manifest()
            target = data["quality"] if scope == "main" else data["quality"]["checkpoints"]
            target["sink"].update(dict.fromkeys(audit.summary_counters.MOVEMENT_COUNTERS, 0))
            self.assertEqual(audit.manifest_counts(data)[1],
                             ["main: native movement counters: no movement component decoding evidence"]
                             if scope == "main" else [], scope)

    def test_sink_event_tallies_must_equal_the_framing_counts(self):
        """The sink counts RPCs, actor opens and closes and content blocks in
        callbacks vrf-net invokes beside its own counters, so the two must be
        equal; a difference means the sink's bookkeeping is broken."""
        counts, failures = audit.manifest_counts(manifest())
        self.assertEqual(failures, [])
        self.assertEqual(counts["checkpoint_sink_content_blocks"], 100)
        for scope in ("main", "checkpoint"):
            for sink_key, net_key in SINK_NET_PAIRS:
                for delta in (-1, 1):
                    with self.subTest(scope=scope, key=sink_key, delta=delta):
                        data = manifest()
                        target = data["quality"] if scope == "main" else data["quality"]["checkpoints"]
                        target["sink"][sink_key] += delta
                        failures = audit.manifest_counts(data)[1]
                        self.assertTrue(
                            any(f.startswith(f"{scope}_{sink_key}=") and net_key in f
                                for f in failures), failures)

    def test_checkpoint_trailing_bytes_must_be_zero(self):
        """The checkpoint twin of replay_data_trailing_bytes: a failure when
        nonzero or not a count."""
        counts, failures = audit.manifest_counts(manifest())
        self.assertEqual((counts["checkpoint_trailing_bytes"], failures), (0, []))
        data = manifest()
        data["quality"]["checkpoints"]["checkpoint_trailing_bytes"] = 7
        self.assertIn("checkpoint_trailing_bytes=7", audit.manifest_counts(data)[1])
        for bad in (None, -1, True, "0"):
            with self.subTest(bad=bad):
                data = manifest()
                data["quality"]["checkpoints"]["checkpoint_trailing_bytes"] = bad
                with self.assertRaises(ValueError):
                    audit.manifest_counts(data)

    def test_lost_or_overcounted_rpc_fails(self):
        for preserved in (1, 3):
            data = manifest()
            data["quality"]["checkpoints"]["net"]["unresolved_rpc_payloads_preserved"] = preserved
            self.assertTrue(audit.manifest_counts(data)[1])

    def test_checkpoint_flag_cannot_be_omitted(self):
        data = manifest()
        data["quality"]["checkpoints_enabled"] = False
        with self.assertRaises(ValueError):
            audit.manifest_counts(data)

    def test_malformed_manifest_shapes_raise_value_error(self):
        bad_net, bad_sink = manifest(), manifest()
        bad_net["quality"]["net"] = []
        bad_sink["quality"]["checkpoints"]["sink"] = None
        for bad in (None, [], {"quality": []}, bad_net, bad_sink,
                    {"quality": {"checkpoints_enabled": True, "checkpoints": []}}):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                audit.manifest_counts(bad)


class ValidationTests(unittest.TestCase):
    TEXT = "Branch: ++Ares-Core+release-11.06\nORACLE PASS RATE: 100.000000% (10 / 10 blocks passed)"

    def test_valid_run_has_positive_exact_oracle_counts(self):
        branch, counts = audit.validation_counts(self.TEXT, 0)
        self.assertEqual(branch, "++Ares-Core+release-11.06")
        self.assertEqual(counts["oracle_scored_blocks"], 10)

    def test_exit_code_missing_counts_and_rounded_rate_cannot_pass(self):
        for text, code in ((self.TEXT, 1), ("", 0),
                           (self.TEXT.replace("10 / 10", "9 / 10"), 0),
                           (self.TEXT.replace("10 / 10", "0 / 0"), 0)):
            with self.subTest(text=text, code=code), self.assertRaises(ValueError):
                audit.validation_counts(text, code)

    def test_malformed_branch_or_pass_line_cannot_certify_a_build(self):
        for old, new in (("11.06", "11.06suffix"), ("Branch: ", "Branch:\n"),
                         ("100.000000", "1.2.3"), ("100.000000", "101"), ("100.000000", "99"),
                         ("100.000000", "99.999999999999999999"),
                         ("RATE: ", "RATE:\n"), ("passed)", "passed) trailing")):
            with self.subTest(new=new), self.assertRaises(ValueError):
                audit.validation_counts(self.TEXT.replace(old, new), 0)
        branch, _ = audit.validation_counts(self.TEXT.replace("\n", "\r\n"), 0)
        self.assertEqual(branch, "++Ares-Core+release-11.06")

    def test_repeated_or_ambiguous_branch_and_rate_claims_cannot_certify_a_build(self):
        cases = (self.TEXT + "\nBranch: ++Ares-Core+release-11.06",
                 self.TEXT + "\nBranch: ++Ares-Core+release-99.99",
                 self.TEXT + "\nORACLE PASS RATE: 100.000000% (10 / 10 blocks passed)",
                 self.TEXT.replace("Branch: ", "Branch: \nBranch: "))
        for text in cases:
            with self.subTest(text=text), self.assertRaises(ValueError):
                audit.validation_counts(text, 0)

    def test_summary_retains_failures_and_absent_checkpoint_evidence(self):
        rows = [dict(branch="a", sha256="x", failures=[], counts={"typed_values_compared": 4}),
                dict(branch="a", sha256="y", failures=["bad"], counts={})]
        build = audit.summarize(rows)["a"]
        self.assertEqual((build["replays"], build["passed"], build["failed"]), (2, 1, 1))
        self.assertEqual(build["checkpoint_evidence"], "absent")


class AuditExecutionTests(TempDirTestCase):
    """Exercise the orchestration seam with controlled external process outputs."""
    def setUp(self):
        self.root = self.tmp()
        self.replay = self.root / "private.vrf"
        self.replay.write_bytes(b"replay fixture")
        self.digest = audit.sha256_file(self.replay)
        self.work = self.root / "work"
        self.work.mkdir()
        self.data = manifest()
        self.data["replay_build"] = "++Ares-Core+release-11.06"
        self.evidence = {"fields": {"test field": {"rows": 4}}, "failure_count": 0,
                         "typed_mismatch_count": 0, "missing": []}
        self.codes = [0, 0]
        self.write_manifest = True
        self.manifest_text = None
        self.guid_counts = guid_counts(indexed_joined=5, indexed_path_equal=5)

    def process(self, args, **kwargs):
        command = args[1]
        if command == "export":
            self.assertIn("--checkpoints", args)
            output = Path(args[args.index("--out") + 1])
            output.mkdir()
            if self.write_manifest:
                text = self.manifest_text if self.manifest_text is not None else json.dumps(self.data)
                (output / "manifest.json").write_text(text, encoding="utf-8")
        return subprocess.CompletedProcess(args, self.codes[command == "export"],
                                           stdout=ValidationTests.TEXT if command == "validate" else "export", stderr="")

    def run_audit(self, *, error=None, compare_error=None, mutate_input=False, strict=False):
        def evidence_result(*args, **kwargs):
            self.assertTrue(kwargs["compare_typed"])
            if mutate_input:
                self.replay.write_bytes(b"changed")
            return self.evidence
        with ExitStack() as stack:
            run = stack.enter_context(patch.object(audit.subprocess, "run", side_effect=error or self.process))
            stack.enter_context(patch.object(audit, "check_export", side_effect=compare_error,
                                            return_value=({"fields": {"rows": 4, "bytes": 80}},
                                                          self.guid_counts)))
            stack.enter_context(patch.object(audit.evidence, "validate", side_effect=evidence_result))
            result = audit.audit_one((self.digest, self.replay), Path("vrfkit.exe"), self.work, [],
                                     strict_guid_case=strict)
        saved = json.loads((self.work / self.digest / "result.json").read_text(encoding="utf-8"))
        self.assertEqual(result, saved)
        return result, run

    def test_success_runs_validation_checkpoint_export_and_independent_comparison(self):
        result, run = self.run_audit()
        self.assertEqual(result["failures"], [])
        self.assertEqual(result["counts"]["typed_values_compared"], 4)
        self.assertEqual([call.args[0][1] for call in run.call_args_list], ["validate", "export"])

    def test_export_reconciliation_uses_the_same_manifest_as_the_build_gate(self):
        with patch.object(audit, "check_export", return_value=({}, self.guid_counts)) as checked, \
                patch.object(audit.subprocess, "run", side_effect=self.process), \
                patch.object(audit.evidence, "validate", return_value=self.evidence):
            result = audit.audit_one((self.digest, self.replay), Path("vrfkit.exe"), self.work, [])
        self.assertFalse(result["failures"])
        self.assertEqual(checked.call_args.kwargs.get("manifest"), self.data)

    def test_a_manifest_swapped_after_the_build_gate_fails_the_replay(self):
        def swapped(*args, **kwargs):
            path = self.work / self.digest / "export" / "manifest.json"
            replacement = path.with_suffix(".swap")
            replacement.write_bytes(path.read_bytes())
            replacement.replace(path)
            return {}, self.guid_counts

        with patch.object(audit, "check_export", side_effect=swapped), \
                patch.object(audit.subprocess, "run", side_effect=self.process), \
                patch.object(audit.evidence, "validate", return_value=self.evidence):
            result = audit.audit_one((self.digest, self.replay), Path("vrfkit.exe"), self.work, [])
        self.assertIn("manifest changed during verification", result["failures"])

    def test_strict_case_keeps_the_evidence_and_fails_on_aliases(self):
        self.guid_counts.update(indexed_case_alias=1, indexed_path_equal=4)
        result, _ = self.run_audit(strict=True)
        self.assertEqual(result["failures"], ["indexed GUID case aliases=1"])
        self.assertEqual(result["counts"]["typed_values_compared"], 4)
        cases = audit.summarize([result])[result["branch"]]["guid_case"]
        self.assertEqual((cases["affected_replays"], cases["alias_pass"]), (1, 0))

    def test_failed_validation_does_not_continue_to_export(self):
        self.codes[0] = 1
        result, run = self.run_audit()
        self.assertTrue(result["failures"])
        self.assertEqual(run.call_count, 1)

    def test_failed_export_is_recorded(self):
        self.codes[1] = 1
        self.assertTrue(self.run_audit()[0]["failures"])

    def test_branch_mismatch_is_recorded(self):
        self.data["replay_build"] = "++Ares-Core+release-13.06"
        self.assertTrue(self.run_audit()[0]["failures"])

    def test_missing_manifest_cannot_pass(self):
        self.write_manifest = False
        self.assertTrue(self.run_audit()[0]["failures"])

    def test_duplicate_or_nonfinite_manifest_json_cannot_pass(self):
        valid = json.dumps(self.data)
        cases = {
            "duplicate": (valid.replace('"checkpoints_enabled": true',
                                        '"checkpoints_enabled": false, "checkpoints_enabled": true'),
                          "duplicate JSON key"),
            "nonfinite": (valid[:-1] + ', "extra": NaN}', "nonfinite JSON value"),
        }
        for name, (text, message) in cases.items():
            with self.subTest(name):
                self.work = self.root / f"work-{name}"
                self.work.mkdir()
                self.manifest_text = text
                result, _ = self.run_audit()
                self.assertTrue(result["failures"])
                self.assertIn(message, (self.work / self.digest / "error.txt").read_text(encoding="utf-8"))
                assert_no_private_root(self, result, self.root)

    def test_array_errors_survive_successful_processes(self):
        self.data["quality"]["sink"]["array_errors"] = 2
        self.data["quality"]["sink"]["array_leaf_refusals"] = 4
        self.data["quality"]["checkpoints"]["sink"]["array_leaf_refusals"] = 3
        self.data["quality"]["checkpoints"]["sink"]["array_leaf_decode_errors"] = 1
        result, _ = self.run_audit()
        self.assertIn("main_array_errors=2", result["failures"])
        self.assertIn("main_array_leaf_refusals=4", result["failures"])
        self.assertIn("checkpoint_array_leaf_refusals=3", result["failures"])
        self.assertIn("checkpoint_array_leaf_decode_errors=1", result["failures"])

    def test_a_sink_tally_mismatch_fails_the_replay(self):
        self.data["quality"]["checkpoints"]["sink"]["sink_actor_closes"] = 4
        result, _ = self.run_audit()
        self.assertTrue(any(f.startswith("checkpoint_sink_actor_closes=4")
                            for f in result["failures"]), result["failures"])

    def test_missing_counter_cannot_pass(self):
        del self.data["quality"]["sink"]["array_errors"]
        self.assertTrue(self.run_audit()[0]["failures"])

    def test_no_observed_values_cannot_pass(self):
        self.evidence["fields"] = {}
        self.assertIn("no observed evidence values to compare", self.run_audit()[0]["failures"])

    def test_mismatching_values_cannot_pass(self):
        self.evidence["typed_mismatch_count"] = 1
        self.assertIn("typed/raw comparison failed", self.run_audit()[0]["failures"])

    def test_invalid_evidence_width_cannot_pass(self):
        self.evidence["failure_count"] = 1
        self.assertIn("typed/raw comparison failed", self.run_audit()[0]["failures"])

    def test_input_mutation_cannot_pass(self):
        self.assertIn("input changed during verification", self.run_audit(mutate_input=True)[0]["failures"])

    def test_export_cross_check_failure_cannot_pass(self):
        self.assertTrue(self.run_audit(compare_error=ValueError("row mismatch"))[0]["failures"])

    def test_timeout_is_recorded_without_leaking_the_private_path(self):
        error = subprocess.TimeoutExpired([str(self.replay)], 1)
        result, _ = self.run_audit(error=error)
        self.assertTrue(result["failures"])
        assert_no_private_root(self, result, self.root)
        self.assertIn(repr(str(self.replay)), (self.work / self.digest / "error.txt").read_text(encoding="utf-8"))

    def test_an_unexpected_exception_is_this_replays_failure_not_the_audits(self):
        """An error nobody listed (here a RuntimeError) must still leave a
        recorded failure and result.json, or one replay aborts the whole audit
        before --output is written."""
        result, _ = self.run_audit(error=RuntimeError("secret " + str(self.replay)))
        self.assertEqual(result["failures"], ["RuntimeError: see private error.txt"])
        assert_no_private_root(self, result, self.root)
        self.assertIn(str(self.replay),
                      (self.work / self.digest / "error.txt").read_text(encoding="utf-8"))

    def test_replay_lost_after_hashing_still_gets_a_private_failure_record(self):
        digest = "ab" * 32
        missing = self.root / "gone.vrf"
        result = audit.audit_one((digest, missing), Path("vrfkit.exe"), self.work, [])
        self.assertEqual(result["failures"], ["FileNotFoundError: see private error.txt"])
        self.assertIsNone(result["bytes"])
        assert_no_private_root(self, result, self.root)
        self.assertIn(repr(str(missing)),
                      (self.work / digest / "error.txt").read_text(encoding="utf-8"))
        self.assertEqual(result, json.loads(
            (self.work / digest / "result.json").read_text(encoding="utf-8")))

    def test_work_directory_creation_failure_is_recorded_not_raised(self):
        work = self.root / "not-a-directory"
        work.write_bytes(b"file")
        digest = "cd" * 32
        result = audit.audit_one((digest, self.replay), Path("vrfkit.exe"), work, [])
        self.assertTrue(result["failures"])
        assert_no_private_root(self, result, self.root)

    def test_preexisting_digest_directory_is_never_written(self):
        directory = self.work / self.digest
        directory.mkdir()
        error = directory / "error.txt"
        error.write_bytes(b"older run")
        result = audit.audit_one((self.digest, self.replay), Path("vrfkit.exe"), self.work, [])
        self.assertTrue(result["failures"])
        self.assertEqual(error.read_bytes(), b"older run")
        self.assertEqual(list(directory.iterdir()), [error])

    def test_result_write_failure_is_recorded_not_raised(self):
        error = OSError("disk full " + str(self.root))
        with (patch.object(audit.summary_counters, "vrfkit", return_value=(1, "")),
              patch.object(audit, "atomic_write_text", side_effect=error)):
            result = audit.audit_one((self.digest, self.replay), Path("vrfkit.exe"), self.work, [])
        self.assertIn("OSError: see private error.txt", result["failures"])
        assert_no_private_root(self, result, self.root)
        self.assertIn(str(error), (self.work / self.digest / "error.txt").read_text(encoding="utf-8"))

    def test_an_interrupt_still_stops_the_audit(self):
        with self.assertRaises(KeyboardInterrupt):
            self.run_audit(error=KeyboardInterrupt())

    def test_guid_crosscheck_counts_reach_the_result_zeros_included(self):
        result, _ = self.run_audit()
        self.assertEqual(result["failures"], [])
        self.assertEqual(result["tables"], {"fields": {"rows": 4, "bytes": 80}})
        self.assertEqual(result["counts"]["guid_crosscheck_indexed_joined"], 5)
        self.assertEqual(result["counts"]["guid_crosscheck_indexed_path_differs"], 0)
        self.assertEqual(
            {key for key in result["counts"] if key.startswith("guid_crosscheck_")},
            {f"guid_crosscheck_{key}" for key in audit.baseline.GUID_CROSSCHECK_KEYS})


class CheckExportTests(unittest.TestCase):
    """`check_export` runs every export check with checkpoints on and surfaces
    the GUID cross-check's counts; the checks are the baseline guard's."""

    def test_a_clean_manifest_cannot_excuse_printed_parser_loss(self):
        sc = audit.summary_counters
        for key in ("unknown_chunks", "event_layout_mismatches", "frame_non_finite_times",
                    "rpc_payloads_lost", "array_leaf_refusals", "cp_partial_errors",
                    "cp_trailing_bytes", "cp_rpc_suffix_bits_dropped", "cp_movement_component_streams",
                    "cp_sink_actor_opens", "rpcs_emitted"):
            printed = dict.fromkeys(sc.WHERE, 0) | {key: 1}
            text = "\n".join(sc.render(line, printed) for line in sc.SPEC)
            with (self.subTest(key=key), patch.object(audit.baseline, "parquet_shape") as shape,
                  patch.object(audit.baseline, "cross_checks", return_value=[]),
                  patch.object(audit.baseline, "export_errors", return_value=([], {}))):
                with self.assertRaises(ValueError):
                    audit.check_export(text, Path("."), manifest=manifest())
                shape.assert_not_called()

    def test_missing_summary_and_inconsistent_overlay_fail_before_parquet(self):
        sc = audit.summary_counters
        counters = dict.fromkeys(sc.WHERE, 0)
        counters["overlay_rows_offered"] = 1
        text = "\n".join(sc.render(line, counters) for line in sc.SPEC)
        with tempfile.TemporaryDirectory() as temp:
            with self.assertRaisesRegex(ValueError, "export omits counter"):
                audit.check_export("\n".join(text.splitlines()[1:]), Path(temp))
            with self.assertRaisesRegex(ValueError, "rows offered = 1"):
                audit.check_export(text, Path(temp))

    def run_check_export(self, counts, errors=(), lies=()):
        with tempfile.TemporaryDirectory() as temp, ExitStack() as stack:
            directory = Path(temp)
            printed = dict.fromkeys(audit.summary_counters.WHERE, 0)
            printed["overlay_decoded_ok"] = printed["overlay_rows_offered"] = 1
            printed["cp_content_blocks"] = printed["cp_sink_content_blocks"] = 7
            text = "\n".join(audit.summary_counters.render(line, printed)
                             for line in audit.summary_counters.SPEC)
            for name in audit.baseline.PARQUET_FILES + audit.baseline.CHECKPOINT_PARQUET_FILES:
                pq.write_table(pa.table({"value": [1]}), directory / f"{name}.parquet")
            stack.enter_context(patch.object(audit.baseline, "cross_checks",
                                             return_value=list(lies)))
            checks = stack.enter_context(patch.object(
                audit.baseline, "export_errors", return_value=(list(errors), counts)))
            try:
                return audit.check_export(text, directory)
            finally:
                checks.assert_called_once_with(directory, printed, True, manifest=None)

    def test_passing_checks_return_the_crosscheck_counts_with_the_tables(self):
        counts = guid_counts(indexed_joined=7, indexed_path_equal=7)
        tables, returned = self.run_check_export(counts)
        self.assertEqual(returned, counts)
        self.assertEqual(tables["checkpoint_guid_entries"]["rows"], 1)

    def test_a_failing_check_fails_the_export_and_keeps_the_counts(self):
        counts = guid_counts(indexed_joined=7, indexed_path_equal=5, indexed_path_differs=2)
        for errors, lies in ((["2 indexed entries differ"], []), ([], ["2 indexed entries differ"])):
            with self.subTest(lies=lies), self.assertRaises(ValueError) as raised:
                self.run_check_export(counts, errors, lies)
            self.assertIn("2 indexed entries differ", str(raised.exception))
            self.assertIn("indexed path differs 2", str(raised.exception))


class CheckoutCommitTests(unittest.TestCase):
    def test_the_shared_zero_counters_are_the_one_definition(self):
        self.assertIs(audit.NET_ZERO, audit.summary_counters.NET_ZERO)
        self.assertIs(audit.SINK_ZERO, audit.summary_counters.SINK_ZERO)

    def test_a_checkout_without_git_records_none_instead_of_crashing(self):
        for error in (FileNotFoundError("git"),
                      UnicodeDecodeError("utf-8", b"\xff", 0, 1, "invalid output"),
                      subprocess.CalledProcessError(128, ["git"]),
                      subprocess.TimeoutExpired(["git"], 60)):
            with self.subTest(error=type(error).__name__), \
                    patch.object(audit.subprocess, "check_output", side_effect=error):
                self.assertIsNone(audit.checkout_commit())

    def test_a_git_checkout_records_its_commit(self):
        with patch.object(audit.subprocess, "check_output", return_value="abc123\n"):
            self.assertEqual(audit.checkout_commit(), "abc123")


class AuditCommandTests(TempDirTestCase):
    def setUp(self):
        self.root = self.tmp()
        self.corpus = self.root / "corpus"
        self.corpus.mkdir()
        (self.corpus / "a.vrf").write_bytes(b"sample")
        self.exe = self.root / "parser.exe"
        self.exe.write_bytes(b"executable")
        self.output = self.root / "report.json"
        self.args = ["--exe", str(self.exe), "--corpus", str(self.corpus),
                     "--work-dir", str(self.root / "work"), "--output", str(self.output)]

    def run_command(self, *, checkpoint=True, failure=False, mutate_exe=False, remove_exe=False):
        def inspect(entry, *args):
            if remove_exe:
                self.exe.unlink()
            if mutate_exe:
                self.exe.write_bytes(b"changed executable")
            return {"sha256": entry[0], "branch": "++Ares-Core+release-11.06",
                    "failures": ["array error"] if failure else [],
                    "counts": {"checkpoint_content_blocks": int(checkpoint),
                               "checkpoint_overlay_decoded_ok": int(checkpoint)}}
        with patch.object(audit, "audit_one", side_effect=inspect):
            code = audit.main(self.args)
        return code, json.loads(self.output.read_text(encoding="utf-8"))

    def test_each_checkpoint_work_counter_is_required_independently(self):
        for blocks, decoded in ((0, 1), (1, 0), (1, 1)):
            row = {"branch": "test", "sha256": "a" * 64, "failures": [],
                   "counts": {"checkpoint_content_blocks": blocks,
                              "checkpoint_overlay_decoded_ok": decoded}}
            expected = "observed" if blocks and decoded else "absent"
            self.assertEqual(audit.summarize([row])["test"]["checkpoint_evidence"], expected)

    def test_content_duplicates_are_checked_once_including_nested_uppercase_vrf(self):
        nested = self.corpus / "nested"
        nested.mkdir()
        (nested / "duplicate.VRF").write_bytes(b"sample")
        (nested / "ignored.txt").write_bytes(b"other")
        code, report = self.run_command()
        self.assertEqual(code, 0)
        self.assertEqual(report["provenance"]["unique_replays"], 1)
        self.assertEqual(report["provenance"]["duplicates"], 1)
        self.assertIsNone(report["provenance"]["parser_commit"])
        self.assertIn("checkout_commit", report["provenance"])
        self.assertEqual(report["build_errors"], [])

    def test_explicit_empty_parser_commit_is_not_a_valid_provenance_value(self):
        with patch.object(audit, "audit_one", return_value={"sha256": "test", "branch": None,
                                                        "failures": [], "counts": {}}) as worker, \
                redirect_stderr(StringIO()), \
                self.assertRaises(SystemExit) as stopped:
            audit.main([*self.args, "--parser-commit", ""])
        self.assertEqual(stopped.exception.code, 2)
        worker.assert_not_called()
        self.assertFalse(self.output.exists())

    def test_spawned_worker_returns_a_private_per_replay_error(self):
        # A real spawned Python worker runs against the non-executable fixture.
        code = audit.main([*self.args, "--executor", "process", "--jobs", "1"])
        self.assertEqual(code, 1)
        data = self.output.read_text(encoding="utf-8")
        message, = json.loads(data)["failures"]
        self.assertNotIn(str(self.exe), data)
        self.assertNotIn("a.vrf", data)
        self.assertIn("see private error.txt", message["errors"][0])
        self.assertTrue((self.root / "work" / message["sha256"] / "error.txt").is_file())

    def test_worker_pool_failure_is_reported_by_digest_without_private_details(self):
        from concurrent.futures import BrokenExecutor

        with patch.object(audit, "audit_one", side_effect=BrokenExecutor("private-path")):
            code = audit.main(self.args)
        report = self.output.read_text(encoding="utf-8")
        self.assertEqual(code, 1)
        self.assertNotIn("private-path", report)
        self.assertEqual(json.loads(report)["failures"][0]["errors"],
                         ["verification worker stopped unexpectedly"])

    def test_process_mode_has_explicit_windows_limits_before_creating_work(self):
        with patch.object(audit.sys, "platform", "win32"), redirect_stderr(StringIO()), \
                self.assertRaises(SystemExit) as stopped:
            audit.main([*self.args, "--executor", "process", "--jobs", "62"])
        self.assertEqual(stopped.exception.code, 2)
        self.assertFalse(self.output.exists())
        self.assertFalse((self.root / "work").exists())

    def test_a_source_copy_without_git_still_writes_the_report(self):
        with patch.object(audit, "checkout_commit", return_value=None):
            code, report = self.run_command()
        self.assertEqual(code, 0)
        self.assertIsNone(report["provenance"]["checkout_commit"])

    def test_provenance_hashes_the_evidence_bytes_that_were_actually_checked(self):
        source = self.root / "evidence.json"
        raw = audit.DEFAULT_EVIDENCE.read_bytes()
        source.write_bytes(raw)
        self.args += ["--evidence", str(source)]
        check = audit.evidence.check_specifications

        def replace(specs):
            check(specs)
            source.write_bytes(b"changed")

        with patch.object(audit.evidence, "check_specifications", side_effect=replace):
            code, report = self.run_command()
        self.assertEqual(code, 0)
        self.assertEqual(report["provenance"]["evidence_sha256"], hashlib.sha256(raw).hexdigest())

    def test_provenance_includes_the_vendored_decoder(self):
        sources = audit.crate_sources(audit.REPO)
        decoder = audit.REPO / "vendor" / "oozextract"
        self.assertIn(decoder / "Cargo.toml", sources)
        self.assertIn(decoder / "src" / "decoder" / "mod.rs", sources)

    def test_denied_crate_subfolder_cannot_omit_the_source_digest(self):
        repo = self.tmp()
        (repo / "Cargo.toml").write_bytes(b"[workspace]\n")
        (repo / "Cargo.lock").write_bytes(b"version = 3\n")
        blocked = repo / "crates" / "blocked"
        (blocked / "src").mkdir(parents=True)
        (blocked / "src" / "lib.rs").write_bytes(b"// crate\n")
        (blocked / "Cargo.toml").write_bytes(b"[package]\n")
        with (patch.object(audit, "REPO", repo),
              patch.object(audit, "checkout_commit", return_value=None),
              denied_listing(blocked),
              redirect_stderr(StringIO()) as errors,
              self.assertRaises(SystemExit) as raised):
            self.run_command()
        self.assertEqual(raised.exception.code, 2)
        self.assertNotIn("Traceback", errors.getvalue())
        self.assertFalse(self.output.exists())
        self.assertFalse((self.root / "work").exists())

    def test_work_directory_is_created_private(self):
        mkdir = Path.mkdir
        with patch.object(Path, "mkdir", autospec=True, side_effect=mkdir) as create:
            self.run_command()
        create.assert_any_call((self.root / "work").resolve(), parents=True, mode=0o700)
        if os.name != "nt":
            # The mode bits check POSIX permissions. Windows uses ACLs.
            self.assertEqual((self.root / "work").stat().st_mode & 0o077, 0)

    def test_private_work_write_error_never_echoes_an_input_path(self):
        with (patch.object(audit, "atomic_write_text", side_effect=OSError(str(self.root))),
              redirect_stderr(StringIO()) as errors, self.assertRaises(SystemExit) as raised):
            audit.main(self.args)
        self.assertEqual(raised.exception.code, 2)
        assert_no_private_root(self, errors.getvalue(), self.root)
        self.assertFalse(self.output.exists())

    def test_failure_order_is_independent_of_worker_completion(self):
        (self.corpus / "b.vrf").write_bytes(b"other")
        with patch.object(audit, "as_completed", side_effect=reversed):
            code, report = self.run_command(failure=True)
        self.assertEqual(code, 1)
        failed = [row["sha256"] for row in report["failures"]]
        self.assertEqual(len(failed), 2)
        self.assertEqual(failed, sorted(failed))

    def test_missing_checkpoint_work_fails_the_entire_command(self):
        code, report = self.run_command(checkpoint=False)
        self.assertEqual(code, 1)
        self.assertTrue(report["build_errors"])

    def test_failure_report_is_written_before_nonzero_exit(self):
        code, report = self.run_command(failure=True)
        self.assertEqual(code, 1)
        self.assertEqual(report["failures"][0]["errors"], ["array error"])

    def test_executable_mutation_fails_the_entire_command(self):
        code, report = self.run_command(mutate_exe=True)
        self.assertEqual(code, 1)
        self.assertTrue(report["executable_changed"])

    def test_executable_lost_during_final_provenance_hash_is_controlled(self):
        with redirect_stderr(StringIO()) as errors, self.assertRaises(SystemExit) as raised:
            self.run_command(remove_exe=True)
        self.assertEqual(raised.exception.code, 2)
        self.assertFalse(self.exe.exists())
        assert_no_private_root(self, errors.getvalue(), self.root)
        self.assertFalse(self.output.exists())

    def test_existing_output_is_never_overwritten(self):
        self.output.write_text("keep me", encoding="utf-8")
        with self.assertRaises(SystemExit) as raised:
            audit.main(self.args)
        self.assertEqual(raised.exception.code, 2)
        self.assertEqual(self.output.read_text(encoding="utf-8"), "keep me")

    def test_reserved_paths_are_rejected_before_hashing_or_writing(self):
        work = self.root / "work"
        digest = "ab" * 32
        for path in (work, work / "inputs.json", work / "PROGRESS.JSON",
                     work / "sub" / ".." / "Inputs.json", work / "progress.json" / "report",
                     work / digest, work / digest.upper() / "export" / "manifest.json"):
            with self.subTest(path=path), patch.object(audit, "sha256_file") as hash_file:
                self.args[-1] = str(path)
                with self.assertRaises(SystemExit) as raised:
                    audit.main(self.args)
                self.assertEqual(raised.exception.code, 2)
                hash_file.assert_not_called()
                self.assertFalse(work.exists())
        self.args[-1] = str(work)
        self.args[self.args.index("--work-dir") + 1] = str(work / "nested")
        with self.assertRaises(SystemExit):
            audit.main(self.args)
        self.assertFalse(work.exists())

    def test_report_cannot_alias_inputs_through_a_missing_parent(self):
        evidence = self.root / "evidence.json"
        evidence.write_bytes(b"{}")
        for path in (self.exe, evidence, self.corpus / "a.vrf"):
            with self.subTest(path=path):
                before = path.read_bytes()
                self.args[-1] = str(path.parent / "missing" / ".." / path.name)
                with self.assertRaises(SystemExit) as raised:
                    audit.main(self.args + ["--evidence", str(evidence)])
                self.assertEqual(raised.exception.code, 2)
                self.assertEqual(path.read_bytes(), before)
                self.assertFalse((self.root / "work").exists())

    def test_ordinary_report_inside_work_does_not_replace_private_files(self):
        work = self.root / "work"
        self.output = work / "report.json"
        self.args[-1] = str(self.output)
        code, report = self.run_command()
        self.assertEqual(code, 0)
        self.assertIn("provenance", report)
        for name in ("inputs.json", "progress.json"):
            self.assertNotIn("provenance", json.loads((work / name).read_bytes()))

    def test_report_created_during_audit_is_preserved(self):
        real_write = audit.atomic_write_text

        def write(path, text):
            if path.name == "progress.json":
                self.output.write_bytes(b"keep")
            real_write(path, text)

        with patch.object(audit, "atomic_write_text", side_effect=write), self.assertRaises(SystemExit):
            self.run_command()
        self.assertEqual(self.output.read_bytes(), b"keep")

    def test_denied_stat_on_existing_report_is_refused_without_overwrite(self):
        self.output.write_bytes(b"keep me")
        with (denied_stat(self.output),
              redirect_stderr(StringIO()) as errors,
              self.assertRaises(SystemExit) as raised):
            self.run_command()
        self.assertEqual(raised.exception.code, 2)
        self.assertNotIn("Traceback", errors.getvalue())
        self.assertEqual(self.output.read_bytes(), b"keep me")
        self.assertFalse((self.root / "work").exists())

    def test_denied_stat_on_existing_work_is_refused_without_replacement(self):
        work = self.root / "work"
        work.mkdir()
        keep = work / "inputs.json"
        keep.write_bytes(b"keep work")
        with (denied_stat(work),
              redirect_stderr(StringIO()) as errors,
              self.assertRaises(SystemExit) as raised):
            self.run_command()
        self.assertEqual(raised.exception.code, 2)
        self.assertNotIn("Traceback", errors.getvalue())
        self.assertEqual(keep.read_bytes(), b"keep work")
        self.assertEqual(list(work.iterdir()), [keep])
        self.assertFalse(self.output.exists())

    def progress_run(self, count, *, fail_at=None, fail_write=None, jobs=1):
        for number in range(count - 1):  # setUp already wrote a.vrf
            (self.corpus / f"r{number:03d}.vrf").write_bytes(f"sample-{number}".encode())
        calls = []
        real_write = audit.atomic_write_text

        def write(path, text):
            if path.name == "progress.json":
                calls.append(sum(b["replays"] for b in json.loads(text).values()))
                if len(calls) == fail_write:
                    raise OSError("disk full")
            real_write(path, text)

        def inspect(entry, *args):
            if fail_at is not None and len(calls_seen) == fail_at:
                raise RuntimeError("simulated audit crash")
            calls_seen.append(entry[0])
            return {"sha256": entry[0], "branch": "b", "failures": [],
                    "counts": {"checkpoint_content_blocks": 1, "checkpoint_overlay_decoded_ok": 1}}

        calls_seen = []
        with patch.object(audit, "atomic_write_text", side_effect=write), \
                patch.object(audit, "audit_one", side_effect=inspect), \
                patch.object(audit.time, "monotonic", return_value=100.0), \
                patch.object(audit, "as_completed", side_effect=iter):  # submission order
            try:
                code = audit.main(self.args + ["--jobs", str(jobs)])
            except RuntimeError:
                code = None
        written = json.loads((self.root / "work" / "progress.json").read_text(encoding="utf-8"))
        return code, calls, sum(b["replays"] for b in written.values())

    def test_progress_is_throttled_but_the_final_file_is_complete(self):
        # The clock is frozen, so only the first replay and every 25th rewrite.
        code, writes, final = self.progress_run(60)
        self.assertEqual(code, 0)
        self.assertEqual(writes, [1, 26, 51, 60])
        self.assertEqual(final, 60)

    def test_aborted_sweep_still_leaves_current_progress(self):
        # Replays 1-3 complete, the 4th raises: progress.json must say 3, not
        # the stale first write.
        code, writes, final = self.progress_run(6, fail_at=3)
        self.assertIsNone(code)
        self.assertEqual((writes, final), ([1, 3], 3))

    def test_a_failed_last_progress_write_is_retried(self):
        # The 26th replay is both the last one and a throttled rewrite.
        with redirect_stderr(StringIO()) as errors:
            code, writes, final = self.progress_run(26, fail_write=2)
        self.assertEqual((code, writes, final), (0, [1, 26, 26], 26))
        self.assertEqual(errors.getvalue().count("cannot write progress.json"), 1)

    def test_unusable_progress_destination_does_not_abort_the_audit(self):
        occupied = self.root / "progress.json"
        occupied.mkdir()
        with redirect_stderr(StringIO()) as errors:
            self.assertFalse(audit._write_progress(occupied, []))
        self.assertIn("warning: cannot write progress.json", errors.getvalue())
        self.assertTrue(occupied.is_dir())

    def test_a_progress_write_failure_is_a_warning_and_the_report_is_written(self):
        real_write = audit.atomic_write_text

        def write(path, text):
            if path.name == "progress.json":
                raise OSError("disk full")
            real_write(path, text)

        errors = StringIO()
        with patch.object(audit, "atomic_write_text", side_effect=write), redirect_stderr(errors):
            code, _ = self.run_command()
        self.assertEqual(code, 0, errors.getvalue())
        self.assertIn("warning: cannot write progress.json: OSError", errors.getvalue())
        self.assertEqual(json.loads(self.output.read_bytes())["failures"], [])

    def test_an_interrupted_sweep_cancels_the_queued_replays(self):
        for number in range(5):
            (self.corpus / f"r{number}.vrf").write_bytes(f"sample-{number}".encode())
        calls = []

        def inspect(entry, *args):
            calls.append(entry[0])
            if len(calls) == 1:
                raise KeyboardInterrupt
            time.sleep(0.2)
            return {"sha256": entry[0], "branch": "b", "failures": [], "counts": {}}

        with patch.object(audit, "audit_one", side_effect=inspect), \
                patch.object(audit, "as_completed", side_effect=iter), \
                self.assertRaises(KeyboardInterrupt):
            audit.main(self.args + ["--jobs", "1"])
        self.assertLessEqual(len(calls), 2)

    def test_progress_throttle_decisions(self):
        now = [0.0]
        throttle = audit.ProgressThrottle(seconds=2.0, rows=25, clock=lambda: now[0])
        self.assertTrue(throttle.due(1))
        throttle.wrote(1)
        self.assertFalse(throttle.due(2))
        now[0] = 1.9
        self.assertFalse(throttle.due(3))
        now[0] = 2.0
        self.assertTrue(throttle.due(4))
        throttle.wrote(4)
        self.assertFalse(throttle.due(28))
        self.assertTrue(throttle.due(29))

    def test_empty_corpus_is_an_error(self):
        empty = self.root / "empty"
        empty.mkdir()
        self.args[self.args.index("--corpus") + 1] = str(empty)
        with self.assertRaises(SystemExit) as raised:
            audit.main(self.args)
        self.assertEqual(raised.exception.code, 2)
        self.assertFalse(self.output.exists())

    def test_unreadable_replay_before_hashing_is_refused_without_a_fabricated_identity(self):
        with (patch.object(audit, "sha256_file", side_effect=OSError("denied " + str(self.root))),
              redirect_stderr(StringIO()) as errors,
              self.assertRaises(SystemExit) as raised):
            audit.main(self.args)
        self.assertEqual(raised.exception.code, 2)
        self.assertNotIn("Traceback", errors.getvalue())
        assert_no_private_root(self, errors.getvalue(), self.root)
        self.assertFalse((self.root / "work").exists())
        self.assertFalse(self.output.exists())

    def test_bad_evidence_is_refused_before_hashing_or_launching_work(self):
        evidence = self.root / "evidence.json"
        cases = {
            "malformed": "{not json",
            "duplicate key": '[{"group":"g","field":"f","type":"Int32","type":"Int32"}]',
            "nonfinite": '[{"group":"g","field":"f","type":"Int32","checksum":NaN}]',
            "empty": "[]",
            "wrong type": "{}",
            "bad entry": '[{"group":"g","field":"f"}]',
        }
        for name, text in cases.items():
            with self.subTest(name):
                evidence.write_text(text, encoding="utf-8")
                work, output = self.root / f"work-{name}", self.root / f"report-{name}.json"
                args = ["--exe", str(self.exe), "--corpus", str(self.corpus),
                        "--work-dir", str(work), "--output", str(output),
                        "--evidence", str(evidence)]
                with (patch.object(audit, "audit_one") as audit_one,
                      patch.object(audit, "sha256_file") as hash_file,
                      redirect_stderr(StringIO()) as errors,
                      self.assertRaises(SystemExit) as raised):
                    audit.main(args)
                self.assertEqual(raised.exception.code, 2)
                audit_one.assert_not_called()
                hash_file.assert_not_called()
                self.assertFalse(work.exists())
                self.assertFalse(output.exists())
                self.assertNotIn("Traceback", errors.getvalue())
                assert_no_private_root(self, errors.getvalue(), self.root)
