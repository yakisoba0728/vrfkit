#!/usr/bin/env python3
"""Compare complete exports with paired timings and checked output equivalence.

Each export runs in a fresh measurement worker. Private command lines, parser
logs and manifests stay in --work-dir; the JSON report contains only hashes,
fixed counter names and aggregate measurements. See docs/RESOURCE_BENCHMARKS.md.
"""

from __future__ import annotations

import argparse
from contextlib import suppress
from datetime import datetime, timezone
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import shutil
import statistics
import subprocess
import sys
import threading
import time
from types import SimpleNamespace

from atomic_io import (atomic_write_json, is_dir, output_entry, path_exists, path_lexists,
                       sha256_file, strict_json_loads)
import summary_counters as sc


MAIN_TABLES = ("actors", "events", "fields", "movement", "net_guids", "partials")
CHECKPOINT_TABLES = ("checkpoint_actors", "checkpoint_blocks", "checkpoint_export_fields",
                     "checkpoint_export_groups", "checkpoint_fields",
                     "checkpoint_guid_entries", "checkpoint_net_guids")
# Same zero-error contract as verify_build_corpus, without its PyArrow dependency.
NET_ZERO, SINK_ZERO = sc.NET_ZERO, sc.SINK_ZERO
QUALITY_ZERO = sc.QUALITY_ZERO + ("frame_non_finite_times",)
TALLIES = sc.SINK_NET_EQUAL
METRICS = ("wall_seconds", "cpu_user_seconds", "cpu_system_seconds", "cpu_total_seconds",
           "cpu_utilization_percent", "peak_rss_bytes", "input_mib_per_second",
           "io_input_blocks", "io_output_blocks", "output_bytes", "parquet_bytes")


def strict_json(text: str):
    return strict_json_loads(text)


def json_hash(value) -> str:
    return hashlib.sha256(json.dumps(value, sort_keys=True, separators=(",", ":"),
                                    allow_nan=False).encode("utf-8")).hexdigest()


def count(obj, key: str) -> int:
    value = obj[key]
    if not sc.is_u64_count(value):
        raise ValueError("invalid required counter")
    return value


def quality_check(manifest: dict, checkpoints: bool) -> None:
    """Require observed work and the existing zero-error preservation contract."""
    quality = manifest["quality"]
    if quality["checkpoints_enabled"] is not checkpoints:
        raise ValueError("checkpoint mode differs")
    if any(count(quality, key) for key in QUALITY_ZERO):
        raise ValueError("quality error counter is nonzero")
    scopes = [quality]
    if checkpoints:
        cp = quality["checkpoints"]
        if (count(cp, "checkpoint_trailing_bytes") or count(cp, "checkpoint_frame_non_finite_times")
                or count(cp, "checkpoint_actor_rows_dropped")
                or any(count(cp["sink"], key) for key in sc.CHECKPOINT_SINK_ZERO)):
            raise ValueError("checkpoint error counter is nonzero")
        if not count(cp, "checkpoint_chunks"):
            raise ValueError("no checkpoint work observed")
        scopes.append(cp)
    elif quality["checkpoints"] is not None:
        raise ValueError("unexpected checkpoint scope")
    for scope in scopes:
        net, sink = scope["net"], scope["sink"]
        movement_errors = sc.movement_contract_errors(sink, require_work=scope is quality)
        if movement_errors:
            raise ValueError("; ".join(movement_errors))
        if any(count(net, key) for key in NET_ZERO) or any(count(sink, key) for key in SINK_ZERO):
            raise ValueError("decoder error counter is nonzero")
        if count(net, "rpc_stream_failures") != count(net, "unresolved_rpc_payloads_preserved"):
            raise ValueError("RPC preservation counters differ")
        if any(count(sink, a) != count(net, b) for a, b in TALLIES):
            raise ValueError("sink and parser counters differ")
        if not count(net, "content_blocks") or not count(sink, "overlay_decoded_ok"):
            raise ValueError("no positive decoding evidence")


def fingerprint(directory: Path, log: Path, checkpoints: bool, input_size: int) -> dict:
    """Hash tables and all nonvolatile manifest data outside the timed interval."""
    names = tuple(name + ".parquet" for name in MAIN_TABLES + (CHECKPOINT_TABLES if checkpoints else ()))
    expected = set(names) | {"manifest.json"}
    entries = list(directory.iterdir())
    if ({p.name for p in entries} != expected
            or any(p.is_symlink() or not p.is_file() for p in entries)):
        raise ValueError("export table set differs")
    manifest = strict_json((directory / "manifest.json").read_text(encoding="utf-8"))
    if count(manifest, "source_size_bytes") != input_size:
        raise ValueError("manifest input size differs")
    quality_check(manifest, checkpoints)
    wanted = [key for key in sc.WHERE if checkpoints or not key.startswith("cp_")]
    text = log.read_text(encoding="utf-8", errors="replace")
    counters = sc.read(text, wanted)
    if any(value is None for value in counters.values()):
        raise ValueError("summary counter is missing, duplicated or out of range")
    if counters["overlay_rows_offered"] != sum(counters[key] for key in (
            "overlay_decoded_ok", "overlay_decode_errors", "overlay_raw_skip",
            "overlay_not_in_table", "overlay_no_field_name")):
        raise ValueError("summary overlay counters do not reconcile")
    zero_summary = (*QUALITY_ZERO, *NET_ZERO, *SINK_ZERO, "overlay_decode_errors", "rpc_payloads_lost")
    if any(counters[key] for prefix in ("", "cp_") for name in zero_summary
           if (key := prefix + name) in counters):
        raise ValueError("summary error counter is nonzero")
    # Source path is private, elapsed time is inherently different. Everything
    # else, including players and raw header metadata, participates in equality
    # without its values being copied into the shareable report.
    normalized = {key: value for key, value in manifest.items()
                  if key not in ("source_file", "elapsed_ms")}
    tables = {}
    for name in names:
        path = directory / name
        with path.open("rb") as stream:
            if path.stat().st_size < 12 or stream.read(4) != b"PAR1":
                raise ValueError("invalid Parquet envelope")
            stream.seek(-4, os.SEEK_END)
            if stream.read(4) != b"PAR1":
                raise ValueError("invalid Parquet envelope")
        tables[name] = {"bytes": path.stat().st_size, "sha256": sha256_file(path)}
    return {"tables": tables, "manifest_sha256": json_hash(normalized),
            "counters": counters, "output_bytes": sum(p.stat().st_size for p in entries),
            "parquet_bytes": sum(row["bytes"] for row in tables.values())}


def resource_metrics(usage, wall: float, system: str) -> dict:
    """Normalize known getrusage units; unsupported metrics remain null."""
    result = {key: None for key in ("cpu_user_seconds", "cpu_system_seconds", "cpu_total_seconds",
                                  "cpu_utilization_percent", "peak_rss_bytes",
                                  "io_input_blocks", "io_output_blocks")}
    if usage is None:
        return result
    result.update(cpu_user_seconds=usage.ru_utime, cpu_system_seconds=usage.ru_stime,
                  cpu_total_seconds=usage.ru_utime + usage.ru_stime,
                  cpu_utilization_percent=100 * (usage.ru_utime + usage.ru_stime) / wall,
                  io_input_blocks=usage.ru_inblock, io_output_blocks=usage.ru_oublock)
    scale = {"Linux": 1024, "Darwin": 1, "Windows": 1}.get(system)
    if scale is not None and usage.ru_maxrss > 0:
        result["peak_rss_bytes"] = int(usage.ru_maxrss * scale)
    return result


def windows_usage(process):
    """CPU times and peak working set of one exited child, as a getrusage-shaped
    object (maxrss in bytes, block counters unmeasured), or None.

    The process handle must still be open: GetProcessTimes on a recycled or
    closed handle is not evidence. Only that process is counted, not
    descendants. A failed Win32 call yields None, never zeros.
    """
    import ctypes
    from ctypes import wintypes

    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    handle = wintypes.HANDLE(int(process._handle))
    filetimes = [wintypes.FILETIME() for _ in range(4)]
    kernel32.GetProcessTimes.argtypes = [wintypes.HANDLE] + [ctypes.POINTER(wintypes.FILETIME)] * 4
    kernel32.GetProcessTimes.restype = wintypes.BOOL
    if not kernel32.GetProcessTimes(handle, *(ctypes.byref(t) for t in filetimes)):
        return None
    kernel, user = (((t.dwHighDateTime << 32) | t.dwLowDateTime) / 1e7 for t in filetimes[2:])

    class Counters(ctypes.Structure):
        _fields_ = [("cb", wintypes.DWORD), ("PageFaultCount", wintypes.DWORD),
                    ("PeakWorkingSetSize", ctypes.c_size_t), ("WorkingSetSize", ctypes.c_size_t),
                    ("QuotaPeakPagedPoolUsage", ctypes.c_size_t), ("QuotaPagedPoolUsage", ctypes.c_size_t),
                    ("QuotaPeakNonPagedPoolUsage", ctypes.c_size_t),
                    ("QuotaNonPagedPoolUsage", ctypes.c_size_t),
                    ("PagefileUsage", ctypes.c_size_t), ("PeakPagefileUsage", ctypes.c_size_t)]

    counters = Counters(cb=ctypes.sizeof(Counters))
    query = getattr(kernel32, "K32GetProcessMemoryInfo", None)
    if query is None:
        query = ctypes.WinDLL("psapi", use_last_error=True).GetProcessMemoryInfo
    query.argtypes = [wintypes.HANDLE, ctypes.POINTER(Counters), wintypes.DWORD]
    query.restype = wintypes.BOOL
    peak = counters.PeakWorkingSetSize if query(handle, ctypes.byref(counters), counters.cb) else 0
    # A zero peak is reported as unmeasured by resource_metrics, never as 0 bytes.
    return SimpleNamespace(ru_utime=user, ru_stime=kernel, ru_maxrss=peak,
                           ru_inblock=None, ru_oublock=None)


def measure(command: list[str], log: Path, timeout: float) -> dict:
    """Called only in a fresh worker: its only child is the measured command."""
    try:
        import resource
    except ImportError:
        resource = None
    usage = None
    start = time.perf_counter()
    with log.open("xb") as stream:
        try:
            with sc.managed_process(command, stdout=stream, stderr=subprocess.STDOUT) as process:
                expired = threading.Event()

                def stop():
                    if process.poll() is None:
                        expired.set()
                        sc.kill_tree(process)

                # wait(timeout) polls with increasing sleeps on POSIX, adding up
                # to 50 ms to short runs. A watchdog permits a blocking wait.
                timer = threading.Timer(timeout, stop)
                timer.daemon = True
                try:
                    timer.start()
                    code = process.wait()
                    elapsed = time.perf_counter() - start
                finally:
                    timer.cancel()
                    if timer.ident is not None:
                        timer.join()
                status = "timeout" if expired.is_set() else "completed"
                if sys.platform == "win32":
                    # Before the context exit can release the process handle.
                    try:
                        usage = windows_usage(process)
                    except (OSError, AttributeError, ValueError, TypeError):
                        usage = None
        except OSError:
            status, code = "launch_error", None
            elapsed = time.perf_counter() - start
    if sys.platform != "win32" and resource:
        usage = resource.getrusage(resource.RUSAGE_CHILDREN)
    values = {"wall_seconds": elapsed, **resource_metrics(usage, elapsed, platform.system())}
    return {"status": status, "exit_code": code, "measurements": values}


def _stop_worker(worker):
    """Give the worker time to stop its own child before a forced exit."""
    # Windows console signals reach both processes. terminate() would
    # stop the worker without running its cleanup.
    if sys.platform != "win32":
        with suppress(OSError):
            worker.terminate()
    try:
        worker.wait(timeout=20)  # covers taskkill (10 s) and reap (5 s)
    except (OSError, subprocess.SubprocessError):
        with suppress(OSError, subprocess.SubprocessError):
            worker.kill()
        with suppress(OSError, subprocess.SubprocessError):
            worker.wait(timeout=5)


def run_worker(command: list[str], directory: Path, timeout: float) -> dict:
    request, result, log = (directory / name for name in ("request.json", "measurement.json", "parser.log"))
    request.write_text(json.dumps({"command": command, "timeout": timeout}), encoding="utf-8")
    args = [sys.executable, str(Path(__file__).resolve()), "--worker", str(request), str(result), str(log)]
    with (directory / "worker.log").open("xb") as errors:
        with sc.managed_process(args, stop=_stop_worker, stdout=errors, stderr=subprocess.STDOUT) as process:
            process.wait()
    if process.returncode or not result.is_file():
        return {"status": "worker_error", "exit_code": None, "measurements": {}}
    return strict_json(result.read_text(encoding="utf-8"))


def validate_measurements(values: dict) -> None:
    required = METRICS[:6] + ("io_input_blocks", "io_output_blocks")
    for name in required:
        value = values[name]
        if value is None and name != "wall_seconds":
            continue
        if (type(value) not in (int, float) or not 0 <= value <= sys.float_info.max
                or (name in ("wall_seconds", "peak_rss_bytes") and value == 0)):
            raise ValueError("invalid resource measurement")
    cpu = [values[key] for key in ("cpu_user_seconds", "cpu_system_seconds", "cpu_total_seconds",
                                   "cpu_utilization_percent")]
    if any(value is None for value in cpu) and not all(value is None for value in cpu):
        raise ValueError("partial CPU measurement")


def plan(warmups: int, repeats: int):
    for phase, rounds in (("warmup", warmups), ("measured", repeats)):
        for round_number in range(rounds):
            order = ("baseline", "candidate") if round_number % 2 == 0 else ("candidate", "baseline")
            for variant in order:
                yield phase, round_number, variant


def summarize(samples: list[dict]) -> dict:
    result = {}
    for variant in ("baseline", "candidate"):
        measured = [s["measurements"] for s in samples if s["phase"] == "measured" and s["variant"] == variant]
        result[variant] = {}
        for metric in METRICS:
            values = [s.get(metric) for s in measured]
            if not values or any(value is None for value in values):
                result[variant][metric] = None
                continue
            median = statistics.median(values)
            result[variant][metric] = {"samples": len(values), "median": median,
                                       "min": min(values), "max": max(values),
                                       "sample_stdev": statistics.stdev(values) if len(values) > 1 else None,
                                       "median_absolute_deviation": statistics.median(abs(x - median) for x in values)}
    return result


def paired_ratios(samples: list[dict]) -> dict:
    pairs = {}
    for sample in samples:
        if sample["phase"] == "measured":
            pairs.setdefault(sample["round"], {})[sample["variant"]] = sample["measurements"]
    result = {}
    for metric in ("wall_seconds", "cpu_total_seconds", "peak_rss_bytes"):
        ratios = []
        for pair in pairs.values():
            baseline, candidate = pair["baseline"].get(metric), pair["candidate"].get(metric)
            if baseline is None or candidate is None or baseline <= 0:
                ratios = []
                break
            ratios.append(candidate / baseline)
        result[metric] = ({"candidate_over_baseline": ratios,
                           "median_candidate_over_baseline": statistics.median(ratios)} if ratios else None)
    return result


def same_output(left: dict, right: dict) -> bool:
    return all(left[key] == right[key] for key in ("tables", "manifest_sha256", "counters"))


def provenance(paths: dict[str, Path]) -> dict:
    return {role: {"sha256": sha256_file(path), "bytes": path.stat().st_size} for role, path in paths.items()}


def _parse_arguments(argv) -> tuple:
    """(arguments, the input files by role), refusing unsafe output paths."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline-exe", type=Path, required=True)
    parser.add_argument("--candidate-exe", type=Path, required=True)
    parser.add_argument("--replay", type=Path, required=True)
    parser.add_argument("--work-dir", type=Path, required=True, help="new private directory for per-run logs")
    parser.add_argument("--output", type=Path, required=True, help="new JSON report, without private paths or raw values")
    parser.add_argument("--warmups", type=int, default=1)
    parser.add_argument("--repeats", type=int, default=5)
    parser.add_argument("--timeout", type=float, default=1800)
    parser.add_argument("--checkpoints", action="store_true")
    parser.add_argument("--low-resource", action="store_true",
                        help="run both exporters in serial mode, with or without checkpoints")
    parser.add_argument("--keep-exports", action="store_true", help="retain private Parquet and manifests for independent checks")
    args = parser.parse_args(argv)
    if args.warmups < 0 or args.repeats < 1 or not math.isfinite(args.timeout) or args.timeout <= 0:
        parser.error("nonnegative warmups, positive repeats and a positive finite timeout are required")
    paths = {"baseline": args.baseline_exe.resolve(), "candidate": args.candidate_exe.resolve(),
             "input": args.replay.resolve(), "harness": Path(__file__).resolve(),
             "summary_schema": Path(sc.__file__).resolve(),
             "file_helpers": Path(__file__).resolve().with_name("atomic_io.py")}
    if any(not path.is_file() for path in paths.values()):
        parser.error("input and both executables must be existing files")
    parent_error = "work directory and report parents must be directories"
    try:
        args.work_dir = output_entry(args.work_dir)
        args.output = output_entry(args.output)
    except NotADirectoryError:
        parser.error(parent_error)
    for path in (args.work_dir, args.output):
        if any(path_exists(parent) and not is_dir(parent) for parent in path.parents):
            parser.error(parent_error)
    if (path_lexists(args.work_dir) or path_lexists(args.output) or args.output in paths.values()
            or args.output.is_relative_to(args.work_dir)
            or args.work_dir.is_relative_to(args.output)):
        parser.error("work directory and report must be new paths, outside each other, and must not alias inputs")
    return args, paths


def _new_report(args, before: dict) -> dict:
    return {
        "schema_version": 1, "status": "running", "equivalent": False, "comparison": None,
        "created_utc": datetime.now(timezone.utc).isoformat(), "provenance_before": before,
        "environment": {"system": platform.system(), "release": platform.release(),
                        "machine": platform.machine(), "python": platform.python_version(),
                        "logical_cpu_count": os.cpu_count()},
        "configuration": {"warmup_pairs": args.warmups, "measured_pairs": args.repeats,
                          "checkpoints": args.checkpoints, "low_resource": args.low_resource,
                          "timeout_seconds": args.timeout},
        "equivalence_scope": "exact Parquet bytes, all nonvolatile manifest values and required summary counters",
        "unmeasured": ["allocation_count", "allocated_bytes", "io_time_seconds", "independent_semantic_correctness"],
        "resource_scope": ("CPU and peak working set of the launched process only, so a launcher stub hides its child; descendants and block I/O are unmeasured"
                           if sys.platform == "win32" else
                           "child CPU includes waited descendants; RSS is the largest reaped process peak, not summed process-tree memory"),
        "samples": [], "failures": [],
    }


def _run_sample(args, paths: dict, input_bytes: int, step: tuple, expected) -> tuple:
    """One export of the plan: (sample, failure or None, the output others must match)."""
    phase, number, variant = step
    # One extra byte in an output path can change allocator behavior
    # enough to shift peak RSS even on two runs of the same executable.
    stage = "warmup" if phase == "warmup" else "sample"
    tag = "base" if variant == "baseline" else "test"
    directory = args.work_dir / f"{stage}-{number:03d}-{tag}"
    directory.mkdir(mode=0o700)
    export = directory / "export"
    command = [str(paths[variant]), "export", str(paths["input"]), "--out", str(export)]
    if args.checkpoints:
        command.append("--checkpoints")
    if args.low_resource:
        command.append("--low-resource")
    sample = {"phase": phase, "round": number, "variant": variant, "valid": False,
              "measurements": {}}
    failure = None
    try:
        measurement = run_worker(command, directory, args.timeout)
        sample.update(status=measurement["status"], exit_code=measurement["exit_code"])
        values = measurement["measurements"]
        if values:
            validate_measurements(values)
            sample["measurements"] = values
        if measurement["status"] != "completed" or measurement["exit_code"] != 0:
            raise ValueError("export process failed")
        if not values:
            raise ValueError("worker returned no measurements")
        output = fingerprint(export, directory / "parser.log", args.checkpoints, input_bytes)
        values.update(output_bytes=output["output_bytes"], parquet_bytes=output["parquet_bytes"],
                      input_mib_per_second=input_bytes / (1024 ** 2) / values["wall_seconds"])
        sample["output_fingerprint"] = json_hash({key: output[key] for key in ("tables", "manifest_sha256", "counters")})
        if expected is not None and not same_output(expected, output):
            raise ValueError("export outputs or counters differ")
        expected = output
        sample["valid"] = True
    except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError) as exc:
        # Raw exception messages can contain source paths or decoder output.
        (directory / "error.txt").write_text(str(exc), encoding="utf-8")
        failure = {"phase": phase, "round": number, "variant": variant,
                   "reason": "export failed validation; inspect private run logs"}
    if not args.keep_exports and export.is_dir() and not export.is_symlink():
        shutil.rmtree(export)
    return sample, failure, expected


def _finish_report(report: dict, paths: dict, expected) -> None:
    try:
        after = provenance(paths)
        report["provenance_after"] = after
        if report["provenance_before"] != after:
            report["failures"].append({"reason": "input, executable or harness changed during measurement"})
    except OSError:
        report["failures"].append({"reason": "input, executable or harness unavailable after measurement"})
    report["equivalent"] = not report["failures"]
    report["status"] = "completed" if report["equivalent"] else "invalid"
    report["summary"] = summarize([s for s in report["samples"] if s["valid"]])
    if report["equivalent"]:
        report["comparison"] = paired_ratios(report["samples"])
        report["reference_output"] = expected


def benchmark(argv=None) -> int:
    args, paths = _parse_arguments(argv)
    args.work_dir.mkdir(parents=True, mode=0o700)
    before = provenance(paths)
    report = _new_report(args, before)

    def publish():
        atomic_write_json(args.output, report, indent=2, ensure_ascii=True, allow_nan=False)

    expected = None
    for step in plan(args.warmups, args.repeats):
        sample, failure, expected = _run_sample(args, paths, before["input"]["bytes"], step, expected)
        if failure:
            report["failures"].append(failure)
        report["samples"].append(sample)
        publish()
        phase, number, variant = step
        print(f"{phase} {number + 1} {variant}: {'valid' if sample['valid'] else 'INVALID'}", flush=True)
        if not sample["valid"]:
            break
    _finish_report(report, paths, expected)
    publish()
    print("COMPLETE: equivalent exports" if report["equivalent"] else "INVALID: no performance comparison")
    return 0 if report["equivalent"] else 1


def main(argv=None) -> int:
    try:
        return benchmark(argv)
    except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError):
        # Filesystem and JSON exceptions can embed private paths. Any earlier
        # checkpoint still says running/invalid and never offers a comparison.
        print("FAILED: benchmark could not finish; no completed comparison", file=sys.stderr)
        return 1


def cli():
    if len(sys.argv) == 5 and sys.argv[1] == "--worker":
        request = strict_json(Path(sys.argv[2]).read_text(encoding="utf-8"))
        result = measure(request["command"], Path(sys.argv[4]), request["timeout"])
        atomic_write_json(Path(sys.argv[3]), result, indent=None, ensure_ascii=True, allow_nan=False)
        return 0
    return main()


if __name__ == "__main__":
    with sc.termination_signals():
        raise SystemExit(cli())
