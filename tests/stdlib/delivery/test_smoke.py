"""Synthetic CLI, network, manifest and independent wire controls."""

from __future__ import annotations

import argparse
import gzip
import hashlib
import io
import json
import os
import struct
import subprocess
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from dataclasses import replace
from http.client import IncompleteRead
from pathlib import Path
from unittest.mock import patch

from dev.ci import interop
from vrfkit_tools.ops import audit, release, smoke

BRANCH = "++Ares-Core+release-12.10"
PAYLOAD = b"synthetic replay"
ORACLE = (
    f"  Branch: {BRANCH}\n"
    "  ORACLE PASS RATE: 100.000000% (23 / 23 blocks passed)\n"
    "  Total content blocks: 13680\n  Fields emitted: 7928\n  RPCs emitted: 9613\n"
    "  Malformed framing: 0\n  Skipped bits: 12628\n"
).encode()


def json_bytes(data):
    return json.dumps(data, allow_nan=False).encode() + b"\n"


def gzip_member(data):
    # Python 3.11 may use the native OS field with mtime=0.
    artifact = bytearray(gzip.compress(data, mtime=0))
    artifact[9] = 255
    return bytes(artifact)


def viewer(rate=12):
    return {
        "format": "vrfview", "version": 1,
        "provenance": {"sampleHz": rate, "vrfkitVersion": release.workspace_version(),
                       "source": "vrfkit", "projection": "native", "redacted": True},
        "players": [{"id": 1, "label": "Player 1"}],
        "tracks": [{"p": 1, "samples": [0, 1, 2, 3, 4, 5]}],
    }


def manifest(saved=True):
    net = dict.fromkeys(smoke._NET_ZERO.split(), 0)
    net.update(content_blocks=23, rpcs=2, actor_opens=1, actor_closes=0,
               rpc_stream_failures=1, unresolved_rpc_payloads_preserved=1, skipped_bits=3)
    sink = dict.fromkeys(smoke._SINK_ZERO.split(), 0)
    sink.update(sink_content_blocks=23, sink_rpcs_emitted=2, sink_actor_opens=1, sink_actor_closes=0,
                fields_emitted=1, overlay_decoded_ok=1, overlay_raw_or_skip=0, overlay_not_in_table=0,
                overlay_no_field_name=0, movement_component_streams=1, movement_component_complete=1,
                movement_component_empty=0, movement_component_envelopes=1, movement_component_payload_bytes=2,
                movement_component_unused_bits=0, movement_component_input_headers=1,
                movement_component_discrepancy_headers=0, rpc_suffix_bits_dropped=0,
                movement_fast_forward_flags=0, struct_blobs_decoded=1,
                overlay_handle_conflicts_refused=0, cnc_bruteforce_payloads_attempted=0)
    quality = dict.fromkeys(smoke._QUALITY_ZERO.split(), 0)
    quality.update(net=net, sink=sink, checkpoints_enabled=saved, checkpoints=None, partial_rows=0,
                   event_rows=1, net_guid_rows=1, movement_rows=1)
    if saved:
        checkpoint = dict.fromkeys(smoke._CHECKPOINT_ZERO.split(), 0)
        checkpoint.update(net=net.copy(), sink=sink.copy(), checkpoint_chunks=1, checkpoint_indexed_paths=1,
                          checkpoint_literal_paths=1, checkpoint_guid_entries=2, checkpoint_resolved_path_indices=1,
                          checkpoint_path_resolution_mode="preceding_literal_zero_based",
                          checkpoint_partial_rows=0, checkpoint_actor_rows_written=1,
                          checkpoint_net_guid_rows_written=1, checkpoint_block_rows_written=1,
                          checkpoint_guid_entry_rows_written=2, checkpoint_export_group_rows_written=1,
                          checkpoint_export_field_rows_written=1, checkpoint_group_records=1,
                          checkpoint_exported_fields=1)
        quality["checkpoints"] = checkpoint
    return {**dict.fromkeys(smoke._MANIFEST_ZERO.split(), 0), "quality": quality,
            "source_size_bytes": len(PAYLOAD), "replay_build": BRANCH}


def synthetic_export(destination, saved):
    destination.mkdir()
    tables = smoke.MAIN_TABLES + (smoke.SAVED_TABLES if saved else ())
    for table in tables:
        (destination / (table + ".parquet")).write_bytes(b"PAR1dataPAR1")
    (destination / "manifest.json").write_bytes(json_bytes(manifest(saved)))
    tally = b"1 fields / 2 RPCs / 1 opens / 0 closes / 23 content blocks\n"
    return (b"  Sink tally: " + tally + (b"  Checkpoint sink: " + tally if saved else b"")
            + b"  Decoded OK: 1\n  Decode errors: 0\n  Raw/Skip: 0\n  Not in table: 0\n"
            + b"  No field name: 0\n  Rows offered: 1\n")


def synthetic_cli(exe, verb, *args, code=0, **options):
    if verb == "--version":
        return f"vrfkit {release.workspace_version()}\n".encode()
    if verb == "--help" or "--help" in args:
        return "".join(f"  vrfkit {name} {'[DIR]' if name == 'scan' else '<file.vrf>'}\n"
                       for name in smoke.COMMANDS).encode()
    if code:
        if not args:
            return f"error: {verb} requires <file.vrf>\n".encode()
        if "1001" in args:
            return b"--sample-hz requires an integer in 0..=1000"
        if options.get("encoding") != "cp949":
            raise AssertionError("missing cp949 control")
        return b"surplus argument" if args[-1] == "vrfkit-canary" else b"I/O error"
    if "--" not in args or not Path(args[-1]).is_absolute():
        raise AssertionError("expect a delimited absolute replay path")
    if verb == "scan":
        if args[:-1] != ("--recursive", "--json", "--redact", "--"):
            raise AssertionError("expected an explicit redacted directory scan")
        return json_bytes({"schema_version": 1, "files": [{"path": "#1", "status": "invalid"}]})
    if verb == "inspect":
        return json_bytes({"replay_info": {"friendly_name": None, "timestamp_ticks": None}, "header": {"guid": None}})
    if verb == "validate":
        return ORACLE if "--redact-identifiers" not in args else b"[redacted]"
    if verb == "diag":
        return b'{"file":"[redacted]"}'
    if verb == "gameplay":
        return json_bytes({"schema_version": 1, "coverage": {"block_verdict": "passed"}, "players": [{}]})
    if verb == "export":
        return synthetic_export(Path(args[args.index("--out") + 1]), "--checkpoints" in args)
    if verb == "vrfview":
        rate = int(args[args.index("--sample-hz") + 1]) if "--sample-hz" in args else 12
        plain = json_bytes(viewer(rate))
        return gzip_member(plain) if "--gzip" in args else plain
    raise AssertionError("unknown CLI call")


class Smoke(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        self.exe = Path(sys.executable)
        self.fixture = replace(smoke.FIXTURES["12.10"], sha256=hashlib.sha256(PAYLOAD).hexdigest())

    def test_all_three_pins_are_immutable(self):
        self.assertEqual(tuple(smoke.FIXTURES), ("12.10", "12.11", "13.00"))
        self.assertIn("b51d67423b7b4952d59051cf91e55efa1c42da05", smoke.PUBLIC_REPLAYS)
        names = [item.filename + ":" + item.sha256 for item in smoke.FIXTURES.values()]
        self.assertEqual(hashlib.sha256("\n".join(names).encode()).hexdigest(),
                         "204eeb29ca2d7d18f2c02d66c86ffb4eb88790d2d4849ec9a985051d78d184d0")

    def test_public_download_retries_and_cleanup_on_failure(self):
        values = [IncompleteRead(b"short"), OSError(), io.BytesIO(PAYLOAD)]
        with patch.dict(smoke.FIXTURES, {"12.10": self.fixture}), \
                patch.object(smoke.urllib.request, "urlopen", side_effect=values) as fetch, \
                patch.object(smoke.time, "sleep") as delay:
            with self.assertRaisesRegex(ValueError, "changed"), smoke.public_fixture("12.10", parent=self.root) as path:
                self.assertEqual(path.name, self.fixture.filename)
                self.assertFalse(path.parent.name.isascii())
                self.assertEqual(path.read_bytes(), PAYLOAD)
                path.write_bytes(b"changed")
            self.assertEqual(fetch.call_count, 3)
            self.assertEqual(delay.call_count, 2)
            self.assertEqual(fetch.call_args.args[0], smoke.PUBLIC_REPLAYS + "/" + self.fixture.filename)
        self.assertFalse(list(self.root.iterdir()))

    def test_digest_failure_never_retries_or_runs_the_binary(self):
        with patch.object(smoke.urllib.request, "urlopen", return_value=io.BytesIO(PAYLOAD)) as fetch, \
                patch.object(smoke, "_run", side_effect=AssertionError):
            with self.assertRaisesRegex(ValueError, "checksum"), smoke.public_fixture("12.10", parent=self.root):
                self.fail("unexpected unverified replay")
            self.assertEqual(fetch.call_count, 1)
        self.assertFalse(list(self.root.iterdir()))

    def test_both_console_modes_and_real_subprocess_argument_boundaries(self):
        argument = "space $ value & \ud55c\uae00"
        for encoding in ("cp949", "utf-8"):
            program = "import sys;print(sys.stdout.encoding);print(sys.argv[1].encode().hex())"
            data = smoke._run(self.exe, "-S", "-B", "-c", program, argument, encoding=encoding)
            observed, payload = data.decode().splitlines()
            self.assertEqual(observed, encoding)
            self.assertEqual(bytes.fromhex(payload).decode(), argument)
        with self.assertRaises(ValueError):
            smoke._run(self.exe, "-I", "-B", "-c", "print('wrong');raise SystemExit(1)", code=1)
        with self.assertRaises(ValueError):
            smoke._run(self.exe, "-I", "-B", "-c", "import sys;sys.stderr.write('diagnostic')")

    def test_help_reports_and_redaction_failures(self):
        with patch.object(smoke, "_run", side_effect=synthetic_cli):
            smoke.smoke_executable(self.exe, release.workspace_version())
        for command in ("--help", "--version", "scan", "diag", "vrfview"):
            def broken(exe, verb, *args, command=command, **opts):
                if verb == command:
                    return b"vrfkit-canary"
                return synthetic_cli(exe, verb, *args, **opts)

            with self.subTest(command=command), patch.object(smoke, "_run", side_effect=broken), \
                    self.assertRaises(ValueError):
                smoke.smoke_executable(self.exe, release.workspace_version())

    def test_directory_smoke_rejects_unredacted_or_incomplete_inventories(self):
        for row in ({"path": "vrfkit-canary", "status": "invalid"}, {"path": "#1", "status": "ok"},
                    {"path": "#1", "status": "invalid", "detail": "vrfkit-canary"}):
            def broken(exe, verb, *args, **opts):
                if verb == "scan" and "--json" in args:
                    return json_bytes({"schema_version": 1, "files": [row]})
                return synthetic_cli(exe, verb, *args, **opts)

            with self.subTest(row=row), patch.object(smoke, "_run", side_effect=broken), \
                    self.assertRaisesRegex(ValueError, "scan inventory"):
                smoke.smoke_executable(self.exe, release.workspace_version())

    def test_public_runner_checks_both_passes_all_rates_and_cleanup(self):
        directories = []

        def inspect(path, *, public):
            self.assertIs(public, True)
            directories.append(path)
            self.assertEqual((path / "viewer.json").read_bytes(), json_bytes(viewer()))
            self.assertEqual(len(list((path / "main").glob("*.parquet"))), 6)
            self.assertEqual(len(list((path / "export").glob("*.parquet"))), 13)
            return {"evidence_mask": 1}

        with patch.dict(smoke.FIXTURES, {"12.10": self.fixture}), \
                patch.object(smoke.urllib.request, "urlopen", return_value=io.BytesIO(PAYLOAD)), \
                patch.object(smoke, "_run", side_effect=synthetic_cli) as runner, \
                patch.object(smoke, "_interop", side_effect=inspect), redirect_stdout(io.StringIO()):
            hashes = smoke.public_smoke(self.exe, builds=["12.10"], interop=True)
        self.assertEqual(hashes, {"12.10": hashlib.sha256(json_bytes(viewer())).hexdigest()})
        rates = {c.args[c.args.index("--sample-hz") + 1] for c in runner.call_args_list if "--sample-hz" in c.args}
        self.assertEqual(rates, {"0", "4", "12", "1000", "1001"})
        self.assertFalse(directories[0].exists())

    def test_public_receipt_exposes_only_the_12_10_native_digest(self):
        parser = argparse.ArgumentParser()
        smoke.register(parser.add_subparsers())
        args = parser.parse_args(["smoke", "public", "--all-builds", "--exe", sys.executable, "--ci-output"])
        digests = {"12.10": "a" * 64, "12.11": "b" * 64, "13.00": "c" * 64}
        file = self.root / "outputs"
        with patch.object(smoke, "public_smoke", return_value=digests), \
                patch.dict(os.environ, {"GITHUB_OUTPUT": str(file)}):
            self.assertEqual(args.func(args), 0)
        self.assertEqual(file.read_bytes(), b"viewer_sha256=" + b"a" * 64 + b"\n")

    def test_strict_json_viewer_and_gzip(self):
        raw = json_bytes(viewer())
        self.assertEqual(smoke.check_viewer(raw, 12, release.workspace_version()), 1)
        for bad in (b'{"v":1,"v":2}', b'{"v":1e999}', b'{"v":NaN}', b'{"v":Infinity}', b"[]", b"\xff"):
            with self.assertRaises((ValueError, TypeError)):
                smoke._object(bad)
        for key, value in (("version", True), ("tracks", []), ("players", [{"id": 1, "label": "hidden"}]),
                           ("subject", "hidden"), ("tracks", [{"p": 1, "samples": [0, 1, 2, 3, 4, False]}])):
            with self.assertRaises(ValueError):
                smoke.check_viewer(json_bytes({**viewer(), key: value}), 12, release.workspace_version())
        member = gzip_member(raw)
        smoke.check_gzip(raw, member)
        for bad in (member * 2, member + b"\0", member[:-2], member[:3] + b"\x08" + member[4:],
                    member[:9] + b"\x03" + member[10:], gzip_member(raw + b"\n")):
            with self.assertRaises(ValueError):
                smoke.check_gzip(raw, bad)

    def test_oracle_has_one_complete_positive_rate(self):
        valid = ORACLE.decode()
        self.assertEqual(smoke.validation_counts(valid)[0], BRANCH)
        for bad in (valid + valid, valid.replace("23 / 23", "22 / 23"), valid.replace("23 / 23", "0 / 0"),
                    valid.replace("100.000000", "99"), valid.replace(BRANCH, "untrusted"),
                    valid.replace("Branch:", "branch:")):
            with self.assertRaises(ValueError):
                smoke.validation_counts(bad)
        with self.assertRaises(ValueError):
            smoke.validation_counts(valid, 1)

    def test_manifest_requires_full_lossless_evidence_for_both_passes(self):
        self.assertFalse(smoke.manifest_counts(manifest())[1])
        self.assertFalse(smoke.manifest_counts(manifest(False), checkpoints=False)[1])
        for layer, key in (("sink", "array_leaf_refusals"), ("net", "malformed_packets"),
                           ("sink", "movement_rpc_errors"), ("sink", "sink_content_blocks"),
                           ("net", "rpc_stream_failures")):
            for checkpoint in (False, True):
                doc = manifest()
                scope = doc["quality"]["checkpoints"] if checkpoint else doc["quality"]
                scope[layer][key] += 1
                self.assertTrue(smoke.manifest_counts(doc)[1])
        for invalid in (True, -1, 2**64, "0", 0.0):
            doc = manifest()
            doc["quality"]["checkpoints"]["sink"]["array_errors"] = invalid
            with self.assertRaises(ValueError):
                smoke.manifest_counts(doc)
        doc = manifest()
        del doc["quality"]["sink"]["overlay_decoded_err"]
        with self.assertRaises(KeyError):
            smoke.manifest_counts(doc)
        doc = manifest()
        doc["quality"]["sink"]["movement_component_unused_bits"] = 8
        with self.assertRaises(ValueError):
            smoke.manifest_counts(doc)

    def test_export_cannot_hide_missing_table_or_ambiguous_counters(self):
        replay = self.root / "match.vrf"
        replay.write_bytes(PAYLOAD)
        for index, corrupt in enumerate(("missing", "extra", "duplicate", "mismatch", "bad-header")):
            dest = self.root / str(index)

            def run(*args, dest=dest, corrupt=corrupt, **kwargs):
                summary = synthetic_export(dest, True)
                if corrupt == "missing":
                    (dest / "events.parquet").unlink()
                elif corrupt == "extra":
                    (dest / "foreign").touch()
                elif corrupt == "duplicate":
                    return summary * 2
                elif corrupt == "mismatch":
                    return summary.replace(b"Rows offered: 1", b"Rows offered: 2")
                else:
                    (dest / "actors.parquet").write_bytes(b"corrupt")
                return summary

            with patch.object(smoke, "_run", side_effect=run), self.assertRaises(ValueError):
                smoke._export(self.exe, replay, dest, BRANCH, checkpoints=True)

    def test_verify_corpus_deduplicates_and_preserves_private_report_boundary(self):
        corpus = self.root / "source"
        corpus.mkdir()
        (corpus / "match.vrf").write_bytes(PAYLOAD)
        (corpus / "other.vrf").write_bytes(PAYLOAD)
        output = self.root / "audit.json"
        work = self.root / "work"
        with patch.object(smoke, "_run", side_effect=synthetic_cli), \
                patch.object(smoke, "_interop", return_value={"typed_values_compared": 2, "indexed_joined": 1}):
            detail = smoke.verify_build_corpus([corpus], exe=self.exe, output=output, work_dir=work)
        self.assertEqual(detail["provenance"]["duplicates"], 1)
        self.assertEqual(detail["builds"][BRANCH]["passed"], 1)
        self.assertEqual(detail["failures"], [])
        self.assertEqual(json.loads(output.read_bytes()), detail)
        self.assertNotIn(str(corpus), output.read_text())
        self.assertNotIn("match.vrf", output.read_text())
        with self.assertRaises(ValueError):
            smoke.verify_build_corpus([corpus], exe=self.exe, output=output, work_dir=work)
        with patch.object(smoke, "_run", side_effect=OSError("private diagnostic")):
            failed = smoke.verify_build_corpus([corpus], exe=self.exe, output=self.root / "failed.json",
                                               work_dir=self.root / "second")
        self.assertTrue(failed["failures"])
        self.assertNotIn("private diagnostic", repr(failed))

    def test_unsafe_or_empty_corpus_destinations_refused(self):
        corpus = self.root / "inputs"
        corpus.mkdir()
        for directory, output in (("new", "empty.json"), ("inputs/work", "report.json"),
                                  ("work", "inputs/output.json"), ("overlap", "overlap")):
            with self.assertRaises(ValueError):
                smoke.verify_build_corpus([corpus], exe=self.exe, work_dir=self.root / directory,
                                          output=self.root / output)

    def test_corpus_reports_cannot_collide_or_replace_files(self):
        corpus = self.root / "inputs"
        corpus.mkdir()
        (corpus / "input.vrf").write_bytes(PAYLOAD)
        work = self.root / "work"
        for reserved in ("progress.json", "INPUTS.JSON", "result.json", "a" * 64, "a" * 64 + "/report"):
            with self.assertRaises(ValueError):
                smoke.verify_build_corpus([corpus], exe=self.exe, work_dir=work, output=work / reserved)
        self.assertFalse(work.exists())
        report = work / "reports/report.json"

        def publish(*_):
            report.parent.mkdir()
            report.write_bytes(b"existing")
            raise ValueError("invalid")

        with patch.object(smoke, "_audit_one", side_effect=publish), self.assertRaises(FileExistsError):
            smoke.verify_build_corpus([corpus], exe=self.exe, work_dir=work, output=report)
        self.assertEqual(report.read_bytes(), b"existing")
        self.assertEqual(json.loads((work / "progress.json").read_bytes()), {"completed": 1, "total": 1, "failed": 1})

    def test_worker_failure_does_not_discard_evidence_or_sum_masks(self):
        source = self.root / "inputs"
        source.mkdir()
        for index, replay in enumerate(("match.vrf", "other.vrf", "example.vrf")):
            (source / replay).write_bytes(bytes([index]))
        work = self.root / "work"

        def audit_case(job):
            if job[1].read_bytes() == b"\0":
                raise RuntimeError("private diagnostic")
            return {"sha256": job[3], "branch": BRANCH, "failures": [],
                    "counts": {"checkpoint_content_blocks": 2, "checkpoint_overlay_decoded_ok": 3, "evidence_mask": 5}}

        with patch.object(smoke, "_audit_one", side_effect=audit_case):
            result = smoke.verify_build_corpus([source], exe=self.exe, output=work / "audit.json", work_dir=work)
        self.assertEqual(result["builds"][BRANCH]["counts"]["evidence_mask"], 5)
        self.assertEqual(result["builds"][BRANCH]["counts"]["checkpoint_content_blocks"], 4)
        self.assertEqual(len(result["failures"]), 1)
        self.assertNotIn("private diagnostic", repr(result))
        self.assertEqual(json.loads((work / "progress.json").read_bytes()), {"completed": 3, "total": 3, "failed": 1})

    def test_spawn_executor_still_reports_an_invalid_binary(self):
        corpus = self.root / "inputs"
        corpus.mkdir()
        (corpus / "test.vrf").write_bytes(PAYLOAD)
        invalid = self.root / "empty.exe"
        invalid.touch()
        result = smoke.verify_build_corpus([corpus], exe=invalid, work_dir=self.root / "work",
                                           output=self.root / "out.json", executor="process", jobs=1)
        self.assertEqual(len(result["failures"]), 1)
        self.assertEqual(result["builds"]["unidentified"]["failed"], 1)
        self.assertNotIn("test.vrf", repr(result))

    def test_public_comparison_requires_viewer_and_both_exports(self):
        with self.assertRaisesRegex(ValueError, "viewer"):
            interop.verify(self.root, public=True, strict=False, evidence=None)
        (self.root / "viewer.json").write_bytes(json_bytes(viewer()))
        (self.root / "export").mkdir()
        with self.assertRaises(FileNotFoundError):
            interop.verify(self.root, public=True, strict=False, evidence=None)
        with patch.object(smoke, "_export", side_effect=[{"main": 1}, {"main": 2}]), self.assertRaises(ValueError):
            smoke.smoke_exports(self.exe, self.root / "match.vrf", "12.10")

    def test_shared_cli_registration_from_an_inert_interpreter(self):
        parser = argparse.ArgumentParser()
        subparsers = parser.add_subparsers()
        for module in (audit, release, smoke):
            module.register(subparsers)
        with patch.object(smoke, "public_smoke") as public:
            args = parser.parse_args(["smoke", "public", "--all-builds", "--exe", sys.executable, "--interop"])
            self.assertEqual(args.func(args), 0)
            public.assert_called_once_with(self.exe, builds=("12.10", "12.11", "13.00"), interop=True)
        with patch.object(smoke, "smoke_executable", side_effect=subprocess.TimeoutExpired("hidden", 2)), \
                redirect_stderr(io.StringIO()) as errors:
            command = parser.parse_args(["smoke", "cli", "--exe", sys.executable])
            self.assertEqual(command.func(command), 1)
        self.assertNotIn("hidden", errors.getvalue())


class Interoperability(unittest.TestCase):
    def test_raw_and_typed_comparison_rejects_extra_values_or_bad_bits(self):
        self.assertEqual(len(interop.public_specs()), 16)
        row = {"group_path": "group", "field_name": "field", "handle": 1, "compatible_checksum": 3, "bit_count": 1,
               "raw_bits": b"\x01", "value_bool": True, "value_str": None, "value_i64": None, "value_f64": None}
        key = ("group", "field", 3)
        specs = {key: "Bool"}
        self.assertEqual(interop.compare_typed([row], specs)[key], 1)
        for change in ({"raw_bits": b"\x03"}, {"value_i64": 1}, {"value_bool": 1}, {"bit_count": 2},
                       {"handle": True}, {"handle": 2**32}):
            with self.assertRaises(ValueError):
                interop.compare_typed([{**row, **change}], specs)
        self.assertEqual(interop.decode("Int32", struct.pack("<i", -7), 32), -7)
        self.assertEqual(interop.decode("Float", struct.pack("<f", 1.25), 32), 1.25)
        self.assertEqual(interop.decode("ObjectNetGuid", b"\x01\x02", 16), 128)
        self.assertEqual(interop.decode("EnumByte", b"\x03", 2), 3)
        self.assertEqual(interop.decode("FName", b"\x0d\x00", 9), "3")
        name = struct.pack("<i", 3) + b"hi\x00" + struct.pack("<i", 2)
        body = (int.from_bytes(name, "little") << 1).to_bytes(len(name) + 1, "little")
        self.assertEqual(interop.decode("FName", body, len(name) * 8 + 1), "hi_1")
        for raw in (b"\x01", b"\x02\x04", b"\xff" * 5, b"\xff" * 4 + b"\x20"):
            with self.assertRaises(ValueError):
                interop.decode("ObjectNetGuid", raw, 8 * len(raw))

    def test_guid_join_requires_preceding_donor_and_independent_outer(self):
        main = [{"net_guid": 1, "outer_net_guid": 7, "path": "Scope"},
                {"net_guid": 2, "outer_net_guid": 9, "path": "scope"}]
        literal = {"net_guid": 1, "outer_net_guid": 7, "checkpoint_index": 0, "ordinal": 0,
                   "path_is_string": True, "literal_path": "Scope", "name_index": None}
        index = {"net_guid": 2, "outer_net_guid": 9, "checkpoint_index": 0, "ordinal": 1,
                 "path_is_string": False, "literal_path": None, "name_index": 0}
        self.assertEqual(interop.compare_guids(main, [literal, index], strict=False)["indexed_case_alias"], 1)
        with self.assertRaises(ValueError):
            interop.compare_guids(main, [literal, index], strict=True)
        for change in ({"ordinal": 2}, {"outer_net_guid": 7}, {"name_index": 4},
                       {"checkpoint_index": 1, "ordinal": 0}, {"path_is_string": True}):
            with self.assertRaises(ValueError):
                interop.compare_guids(main, [literal, {**index, **change}], strict=False)
        with self.assertRaises(ValueError):
            interop.compare_guids(main * 2, [literal, index], strict=False)

    def test_table_rows_match_manifest_both_scopes(self):
        for saved, expected in ((True, 13), (False, 6)):
            self.assertEqual(len(interop._counts(manifest(saved)["quality"])), expected)
        bad = manifest()
        bad["quality"]["checkpoints"]["checkpoint_guid_entries"] = 3
        with self.assertRaises(ValueError):
            interop._counts(bad["quality"])
