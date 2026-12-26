"""Apply one validation, checkpoint export and typed/raw check to every replay.

Recursively scan each --corpus root, deduplicate by SHA-256, and retain private
logs/exports under a new --work-dir. The JSON report contains aggregate build
counts and content hashes, never source filenames or player identifiers.
Missing counters and failed checks are errors, not implicit zeros. Absent
evidence fields are reported separately from mismatching observed values.
Each export also runs `check_export_baseline.checkpoint_guid_crosscheck`, and
its counts reach the report as `guid_crosscheck_*`.
"""
from __future__ import annotations

import argparse
from collections import Counter
from concurrent.futures import BrokenExecutor, ProcessPoolExecutor, ThreadPoolExecutor, as_completed
from datetime import datetime, timezone
import hashlib
import json
from multiprocessing import get_context
from pathlib import Path
import re
import subprocess
import sys
import time

from atomic_io import (InvalidOutputError, atomic_write_text, file_stamp, is_dir, is_link,
                       load_manifest, path_exists, sha256_file, strict_json_loads)
import check_decode_errors_corpus as overlay
import check_export_baseline as baseline
from corpus_scan import find_replays
from package_release import crate_sources
import summary_counters
from validate_corpus import parse_oracle_output
import validate_type_evidence as evidence

REPO = Path(__file__).resolve().parents[1]
DEFAULT_EVIDENCE = REPO / "tools/fixtures/public_fixture_type_evidence.json"
NET_ZERO, SINK_ZERO = summary_counters.NET_ZERO, summary_counters.SINK_ZERO
CHECKPOINT_SINK_ZERO = summary_counters.CHECKPOINT_SINK_ZERO
SINK_NET_EQUAL = summary_counters.SINK_NET_EQUAL


def require_count(obj, key):
    value = obj[key]
    if not summary_counters.is_u64_count(value):
        raise ValueError(f"invalid counter: {key}")
    return value


def manifest_counts(manifest):
    """Measure both passes, preserving raw RPC and suffix counts as limitations."""
    if not isinstance(manifest, dict):
        raise ValueError("manifest must be a JSON object")
    quality = manifest["quality"]
    if not isinstance(quality, dict):
        raise ValueError("manifest quality must be a JSON object")
    if quality["checkpoints_enabled"] is not True:
        raise ValueError("checkpoint decoding was not enabled")
    checkpoints = quality["checkpoints"]
    if not isinstance(checkpoints, dict):
        raise ValueError("manifest checkpoint quality must be a JSON object")
    counts, failures = {}, []
    for source, required in (
        (manifest, summary_counters.MANIFEST_ZERO),
        (quality, summary_counters.QUALITY_ZERO),
        (checkpoints, summary_counters.CHECKPOINT_ZERO),
    ):
        for key in required:
            counts[key] = require_count(source, key)
            if counts[key]:
                failures.append(f"{key}={counts[key]}")
    for prefix, scope in (("main", quality), ("checkpoint", checkpoints)):
        if not isinstance(scope["net"], dict) or not isinstance(scope["sink"], dict):
            raise ValueError(f"manifest {prefix} net and sink must be JSON objects")
        failures.extend(f"{prefix}: {error}" for error in summary_counters.movement_contract_errors(
            scope["sink"], require_work=prefix == "main"))
        if summary_counters.obsolete_movement_contract(scope["sink"]):
            raise ValueError(summary_counters.OBSOLETE_MOVEMENT_CONTRACT)
        for category, zero_keys in (("net", NET_ZERO), ("sink", SINK_ZERO)):
            source = scope[category]
            keys = set(zero_keys)
            if category == "net":
                keys.update(("content_blocks", "skipped_bits", "rpc_stream_failures",
                             "unresolved_rpc_payloads_preserved"))
            else:
                keys.update(("overlay_decoded_ok", "overlay_raw_or_skip",
                             "overlay_not_in_table", "overlay_no_field_name",
                             "struct_blobs_decoded", "rpc_suffix_bits_dropped",
                             "overlay_handle_conflicts_refused",
                             "cnc_bruteforce_payloads_attempted",
                             *summary_counters.MOVEMENT_COUNTERS, "movement_fast_forward_flags",
                             "active_blinds_empty_trailers",
                             "visible_character_overrides_empty_trailers",
                             *summary_counters.ROUTES,
                             *summary_counters.FOCUS_PROJECTILES_COUNTERS,
                             *summary_counters.ABILITY_EFFECT_LOCATIONS_COUNTERS,
                             *summary_counters.SINGLE_OBJECT_ARRAY_COUNTERS))
            if category == "sink" and prefix == "checkpoint":
                zero_keys = zero_keys + CHECKPOINT_SINK_ZERO
            for key in sorted(keys):
                name = f"{prefix}_{key}"
                counts[name] = require_count(source, key)
                if key in zero_keys and counts[name]:
                    failures.append(f"{name}={counts[name]}")
        for sink_key, net_key in SINK_NET_EQUAL:
            tally = counts[f"{prefix}_{sink_key}"] = require_count(scope["sink"], sink_key)
            framed = counts[f"{prefix}_{net_key}"] = require_count(scope["net"], net_key)
            if tally != framed:
                failures.append(f"{prefix}_{sink_key}={tally} != {prefix}_{net_key}={framed}")
        lost = counts[f"{prefix}_rpc_stream_failures"] - counts[f"{prefix}_unresolved_rpc_payloads_preserved"]
        counts[f"{prefix}_rpc_loss"] = lost
        if lost != 0:
            failures.append(f"{prefix}_rpc_loss={lost}")
        counts[f"{prefix}_overlay_offered"] = sum(
            counts[f"{prefix}_{key}"] for key in
            ("overlay_decoded_ok", "overlay_decoded_err", "overlay_raw_or_skip",
             "overlay_not_in_table", "overlay_no_field_name"))
    counts["checkpoint_chunks"] = require_count(checkpoints, "checkpoint_chunks")
    if not counts["main_content_blocks"]:
        failures.append("no main content blocks")
    return counts, failures


def validation_counts(text, returncode):
    if returncode:
        raise ValueError(f"validate exit {returncode}")
    matches, error = parse_oracle_output(text)
    if (error or matches["rate"][2] is None
            or not re.fullmatch(r"\+\+Ares-Core\+release-(?:china-)?[0-9]+\.[0-9]+", matches["branch"][1])):
        raise ValueError("validation omits branch or oracle counters")
    passed, total = map(int, matches["rate"].group(2, 3))
    if total == 0 or passed != total:
        raise ValueError(f"oracle passed {passed}/{total}")
    return matches["branch"][1], {"oracle_passed_blocks": passed, "oracle_scored_blocks": total}


class ExportMismatch(ValueError):
    def __init__(self, errors, counts):
        self.counts = counts
        super().__init__("; ".join([*errors, baseline.format_guid_crosscheck(counts)]))


def check_export(text, directory, *, manifest=None):
    printed = summary_counters.read(text, summary_counters.WHERE)
    missing = [key for key, value in printed.items() if value is None]
    if missing:
        raise ValueError(f"export omits counter {missing[0]}")
    if mismatch := overlay.reconcile(printed):
        raise ValueError(mismatch)
    tables = baseline.parquet_shape(
        directory, baseline.PARQUET_FILES + baseline.CHECKPOINT_PARQUET_FILES)
    errors, guid_counts = baseline.export_errors(directory, printed, True, manifest=manifest)
    errors = baseline.cross_checks(printed, tables) + errors
    if errors:
        raise ExportMismatch(errors, guid_counts)
    return tables, guid_counts


def checkout_commit():
    """`git rev-parse HEAD` of this checkout, or None for a copy without .git
    (a source archive): provenance then records the absence, not a crash after
    the hashing and before any replay is audited."""
    try:
        return subprocess.check_output(
            ["git", "rev-parse", "HEAD"], cwd=REPO, text=True, encoding="utf-8",
            errors="strict", stderr=subprocess.DEVNULL, timeout=60).strip()
    except (OSError, UnicodeError, subprocess.CalledProcessError, subprocess.TimeoutExpired):
        return None


def audit_one(entry, exe, work, specifications, strict_guid_case=False):
    digest, replay = entry
    directory = work / digest
    result = {"sha256": digest, "bytes": None,
              "branch": None, "failures": [], "counts": {}}

    try:
        directory.mkdir()
    except OSError as exc:
        result["failures"].append(f"{type(exc).__name__}: cannot create private directory")
        return result

    def fail(exc):
        try:
            with (directory / "error.txt").open("a", encoding="utf-8") as stream:
                stream.write(str(exc) + "\n")
            detail = "see private error.txt"
        except (OSError, UnicodeError):
            detail = "private error.txt unavailable"
        result["failures"].append(f"{type(exc).__name__}: {detail}")

    try:
        result["bytes"] = replay.stat().st_size
        code, text = summary_counters.vrfkit(exe, "validate", replay, timeout=1800)
        (directory / "validate.log").write_text(text, encoding="utf-8")
        branch, counts = validation_counts(text, code)
        result.update(branch=branch, counts=counts)
        export = directory / "export"
        code, text = summary_counters.vrfkit(exe, "export", replay, export, True, timeout=1800)
        (directory / "export.log").write_text(text, encoding="utf-8")
        if code:
            raise ValueError(f"export exit {code}")
        manifest_path = export / "manifest.json"
        before = file_stamp(manifest_path)
        manifest = load_manifest(export)
        if manifest["replay_build"] != branch:
            raise ValueError("validate/export branches disagree")
        counts, failures = manifest_counts(manifest)
        result["counts"].update(counts)
        result["failures"].extend(failures)
        try:
            result["tables"], guid_counts = check_export(text, export, manifest=manifest)
        except ExportMismatch as exc:
            result["counts"].update({f"guid_crosscheck_{key}": value for key, value in exc.counts.items()})
            raise
        # Every count, zeros included, so the report shows how many entries
        # each build actually compared rather than only that nothing failed.
        result["counts"].update({f"guid_crosscheck_{key}": value
                                 for key, value in guid_counts.items()})
        if strict_guid_case and guid_counts["indexed_case_alias"]:
            result["failures"].append(f"indexed GUID case aliases={guid_counts['indexed_case_alias']}")
        checked = evidence.validate(export, specifications, compare_typed=True)
        atomic_write_text(directory / "type-evidence.json", json.dumps(checked, indent=2, allow_nan=False))
        result["evidence_fields"] = {name: value["rows"] for name, value in checked["fields"].items()}
        result["counts"]["typed_values_compared"] = sum(result["evidence_fields"].values())
        result["counts"]["type_width_failures"] = checked["failure_count"]
        result["counts"]["typed_mismatches"] = checked["typed_mismatch_count"]
        result["absent_evidence_fields"] = checked["missing"]
        if checked["failure_count"] or checked["typed_mismatch_count"]:
            result["failures"].append("typed/raw comparison failed")
        if not result["counts"]["typed_values_compared"]:
            result["failures"].append("no observed evidence values to compare")
        if before != file_stamp(manifest_path):
            result["failures"].append("manifest changed during verification")
        if sha256_file(replay) != digest:
            result["failures"].append("input changed during verification")
    except Exception as exc:
        # Any failure, expected or not, is this replay's failure: one unforeseen
        # error (a malformed manifest shape, an unforeseen decode error) must not
        # abort a multi-hour audit before --output is written. Details and paths
        # remain private. Public reports identify this input by digest.
        fail(exc)
    try:
        atomic_write_text(directory / "result.json", json.dumps(result, indent=2) + "\n")
    except (OSError, ValueError) as exc:
        fail(exc)
    return result


def summarize(rows):
    builds = {}
    for row in rows:
        branch = row["branch"] or "unidentified"
        build = builds.setdefault(branch, {"replays": 0, "passed": 0, "failed": 0,
                                          "counts": Counter(), "evidence_fields": Counter(),
                                          "tables": {}, "input_sha256": []})
        build["replays"] += 1
        aliases = row["counts"].get("guid_crosscheck_indexed_case_alias")
        cases = build.setdefault("guid_case", dict(exact_pass=0, alias_pass=0, affected_replays=0,
                                                   unmeasured=0))
        if aliases is None:
            cases["unmeasured"] += 1
        else:
            cases["affected_replays"] += int(aliases > 0)
            if not row["failures"]:
                cases["alias_pass" if aliases else "exact_pass"] += 1
        build["failed" if row["failures"] else "passed"] += 1
        build["counts"].update(row["counts"])
        build["evidence_fields"].update(row.get("evidence_fields", {}))
        build["input_sha256"].append(row["sha256"])
        for name, table in row.get("tables", {}).items():
            aggregate = build["tables"].setdefault(name, Counter())
            aggregate.update(table)
    for build in builds.values():
        build["input_sha256"].sort()
        if (not build["counts"].get("checkpoint_content_blocks")
                or not build["counts"].get("checkpoint_overlay_decoded_ok")):
            build["checkpoint_evidence"] = "absent"
        else:
            build["checkpoint_evidence"] = "observed"
    return dict(sorted(builds.items()))


class ProgressThrottle:
    """Decide when summarize(rows) is worth rewriting: re-summarizing after
    every replay is quadratic over a corpus. The first replay, then at most
    every `seconds` or `rows` completions; the caller writes the final file."""

    def __init__(self, seconds: float = 2.0, rows: int = 25, clock=time.monotonic):
        self.seconds, self.rows, self.clock = seconds, rows, clock
        self.written, self.last_time = 0, None

    def due(self, completed: int) -> bool:
        return (self.last_time is None or completed - self.written >= self.rows
                or self.clock() - self.last_time >= self.seconds)

    def wrote(self, completed: int) -> None:
        self.written, self.last_time = completed, self.clock()


def _write_progress(path: Path, rows: list) -> bool:
    """Progress is advisory: a failed write warns and the audit goes on."""
    try:
        atomic_write_text(path, json.dumps(summarize(rows), indent=2) + "\n")
    except (OSError, InvalidOutputError) as exc:
        print(f"warning: cannot write progress.json: {type(exc).__name__}", file=sys.stderr)
        return False
    return True


def _new_path(parser, path):
    # Check the canonical name too: missing/../existing can fail exists()
    # until the parent is created, then alias a replay or the executable.
    resolved = path.resolve()
    if (is_link(path) or path_exists(resolved) or is_link(resolved)
            or any(path_exists(parent) and not is_dir(parent) for parent in resolved.parents)):
        parser.error("work directory and report must be new paths")
    return resolved


def _check_report_location(parser, work, report):
    if work.is_relative_to(report):
        parser.error("report cannot be the work directory or its ancestor")
    if report.is_relative_to(work):
        # Reserve all replay subtrees before hashing. Ordinary report names
        # inside the work directory remain valid. Include Windows aliases.
        first = report.relative_to(work).parts[0].partition(":")[0].rstrip(". ").casefold()
        if first in {"inputs.json", "progress.json"} or re.fullmatch(r"[0-9a-f]{64}", first):
            parser.error("report conflicts with a reserved work path")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", type=Path, required=True)
    parser.add_argument("--parser-commit", help="full build commit from the executable's build record")
    parser.add_argument("--corpus", type=Path, action="append", required=True)
    parser.add_argument("--work-dir", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--evidence", type=Path, default=DEFAULT_EVIDENCE)
    parser.add_argument("--jobs", type=int, default=4)
    parser.add_argument("--executor", choices=("thread", "process"), default="thread",
                        help="spawn separate Python processes for concurrent per-replay checks "
                             "(process uses more memory, default: thread)")
    parser.add_argument("--strict-guid-case", action="store_true",
                        help="also fail corroborated indexed FName case aliases")
    args = parser.parse_args(argv)
    if args.executor == "process" and sys.platform == "win32" and args.jobs > 61:
        parser.error("process mode supports at most 61 workers on Windows")
    if args.parser_commit is not None and not re.fullmatch("[0-9a-fA-F]{40}", args.parser_commit):
        parser.error("--parser-commit must be a full Git commit hash")
    if args.jobs < 1 or not args.exe.is_file() or any(not p.is_dir() for p in args.corpus):
        parser.error("positive jobs, an executable and existing corpus directories are required")
    if not args.evidence.is_file():
        parser.error("an existing evidence file is required")
    try:
        return _verify(args, parser)
    except (OSError, InvalidOutputError):
        parser.error("cannot read verification inputs or write audit files")
    except BrokenExecutor:
        parser.error("a verification worker could not start")


def _verify(args, parser):
    args.work_dir = _new_path(parser, args.work_dir)
    args.output = _new_path(parser, args.output)
    _check_report_location(parser, args.work_dir, args.output)
    files = sorted({p.resolve() for root in args.corpus for p in find_replays(root, True)})
    if not files:
        parser.error("no replay files found")
    try:
        evidence_bytes = args.evidence.read_bytes()
        specifications = strict_json_loads(evidence_bytes.decode("utf-8"))
        evidence.check_specifications(specifications)
    except OSError:
        parser.error("cannot read evidence file")
    except ValueError:
        parser.error("invalid evidence file")
    unique = {}
    try:
        with ThreadPoolExecutor(max_workers=args.jobs) as pool:
            for path, digest in zip(files, pool.map(sha256_file, files)):
                unique.setdefault(digest, path)
    except OSError:
        parser.error("cannot read replay file")
    print(f"{len(files)} paths; {len(unique)} unique replays; {len(files)-len(unique)} duplicates", flush=True)
    tracked_sources = crate_sources(REPO) + [REPO / "Cargo.lock", REPO / "Cargo.toml"]
    source_digest = hashlib.sha256("\n".join(
        f"{p.relative_to(REPO).as_posix()} {sha256_file(p)}" for p in tracked_sources).encode()).hexdigest()
    args.work_dir.mkdir(parents=True, mode=0o700)
    atomic_write_text(args.work_dir / "inputs.json", json.dumps(
        {digest: str(path) for digest, path in unique.items()}, indent=2) + "\n")
    exe_hash = sha256_file(args.exe)
    provenance = {"date_utc": datetime.now(timezone.utc).isoformat(),
                  "parser_commit": args.parser_commit,
                  "checkout_commit": checkout_commit(),
                  "checkout_sources_sha256": source_digest, "exe_sha256": exe_hash,
                  "runner_sha256": sha256_file(Path(__file__)),
                  "evidence_sha256": hashlib.sha256(evidence_bytes).hexdigest(),
                  "discovered_paths": len(files), "unique_replays": len(unique),
                  "duplicates": len(files)-len(unique),
                  "corpus_sha256": hashlib.sha256("\n".join(sorted(unique)).encode()).hexdigest()}
    rows = []
    _audit_all(args, unique, specifications, rows)
    changed = sha256_file(args.exe) != exe_hash
    rows.sort(key=lambda row: row["sha256"])
    builds = summarize(rows)
    build_errors = [f"{branch}: no observed checkpoint decoding"
                    for branch, build in builds.items()
                    if build["checkpoint_evidence"] != "observed"]
    report = {"provenance": provenance, "executable_changed": changed,
              "strict_guid_case": args.strict_guid_case,
              "builds": builds, "build_errors": build_errors,
              "failures": [{"sha256": row["sha256"], "branch": row["branch"], "errors": row["failures"]}
                           for row in rows if row["failures"]]}
    # An audit can run for hours. Refuse a report occupied during that time.
    if _new_path(parser, args.output) != args.output:
        parser.error("report path changed during verification")
    atomic_write_text(args.output, json.dumps(report, indent=2) + "\n")
    return int(changed or bool(report["failures"]) or bool(build_errors))


def _audit_pool(args):
    if args.executor == "process":
        # A fresh interpreter on every platform. Forking after Arrow and
        # the hashing pool have started native threads can deadlock.
        return ProcessPoolExecutor(max_workers=args.jobs, mp_context=get_context("spawn"))
    return ThreadPoolExecutor(max_workers=args.jobs)


def _audit_all(args, unique, specifications, rows):
    progress = ProgressThrottle()
    progress_path = args.work_dir / "progress.json"
    stale = False
    try:
        exe = args.exe.resolve()
        with _audit_pool(args) as pool:
            tasks = {pool.submit(audit_one, entry, exe, args.work_dir, specifications,
                                 args.strict_guid_case): entry[0] for entry in sorted(unique.items())}
            try:
                for task in as_completed(tasks):
                    try:
                        row = task.result()
                    except BrokenExecutor:
                        row = {"sha256": tasks[task], "branch": None, "counts": {},
                               "failures": ["verification worker stopped unexpectedly"]}
                    rows.append(row)
                    if len(rows) % 10 == 0 or len(rows) == len(unique):
                        print(f"{len(rows)}/{len(unique)} checked; {sum(bool(r['failures']) for r in rows)} failed", flush=True)
                    if progress.due(len(rows)):
                        stale = not _write_progress(progress_path, rows)
                        progress.wrote(len(rows))
            except BaseException:
                # Leaving the pool would otherwise run every queued replay first.
                pool.shutdown(wait=False, cancel_futures=True)
                raise
    finally:
        # Throttled writes can leave the file behind the last completed
        # replay; a finished or aborted sweep must never leave it stale.
        if rows and (stale or progress.written != len(rows)):
            _write_progress(progress_path, rows)


if __name__ == "__main__":
    raise SystemExit(main())
