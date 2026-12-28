"""Required controls for the release measurement path. No performance threshold in CI."""

from __future__ import annotations

import json
import subprocess
import sys
from copy import deepcopy
from pathlib import Path
from types import SimpleNamespace

from oracles import check

SUITE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(SUITE))
import benchmark as bench
from measure import measured


def invalid(function, *args):
    try:
        function(*args)
    except (ValueError, KeyError):
        return
    raise AssertionError("invalid work accepted")


def fake_samples(values):
    samples = []
    for i, ratio in enumerate(values):
        for name, wall in (("baseline", 1.0), ("candidate", ratio)):
            samples.append(
                {
                    "phase": "measured",
                    "round": i,
                    "variant": name,
                    "measurements": {"wall_seconds": wall},
                }
            )
    return samples


def units():
    check(
        "bench/rates",
        bench.throughput(50_000_000, 2, 200_000, 350_000),
        {"input_MB_s": 25, "movement_rows_s": 100000, "rpc_invocations_s": 175000},
    )
    check(
        "bench/union",
        [len(bench.indices(n, 12)) * 10 for n in (1, 5, 10, 20)],
        [3790, 18950, 37900, 75810],
    )
    usage = SimpleNamespace(ru_utime=1.0, ru_stime=0.5, ru_maxrss=12288, ru_inblock=1, ru_oublock=2)
    check(
        "bench/platform-peak",
        [
            bench.resources.resource_metrics(usage, 2, os)["peak_rss_bytes"]
            for os in ("Linux", "Darwin", "Windows", "unknown")
        ],
        [12 * 1024**2, 12288, 12288, None],
    )
    check(
        "bench/lost-final-query",
        bench.resources.resource_metrics(None, 2, "Windows")["peak_rss_bytes"],
        None,
    )
    for key, values, aa, want in [
        ("slowdown", [1.12] * 7, False, "regression_candidate"),
        ("outlier", [1.0] * 6 + [100.0], False, "clear"),
        ("noise", [0.75, 0.8, 1, 1.12, 1.22], True, "noisy"),
        ("drift", [1.04] * 5, True, "noisy"),
        ("control", [1.0] * 5, True, "calibrated"),
        ("unqualified", [1.1] * 2, False, "insufficient_pairs"),
    ]:
        result = bench.paired(fake_samples(values), aa)
        check("bench/" + key, result["wall_seconds"]["assessment"], want)
        if result["peak_rss_bytes"] is not None:
            raise AssertionError("published a ratio on a missing measurement")


def comparison_controls(report):
    """A/A bookkeeping with equal durations must yield one ratio of exactly one."""
    data = deepcopy(report)
    identity = data["identity"]
    identity["candidate_first"] = True
    identity["binary_sha256"]["candidate"] = identity["binary_sha256"]["baseline"]
    data["samples"] = []
    for item in report["samples"]:
        samples = []
        for variant in ("candidate", "baseline"):
            sample = deepcopy(item)
            sample.update(order=len(data["samples"]), variant=variant)
            data["samples"].append(sample)
            samples.append(sample)
        data["comparison"].append(bench.comparison_for(item["mode"], samples, True))
    data["performance_status"] = "inconclusive"
    bench.validate(data, 1, 0, 1, True, True)
    check(
        "bench/reverse",
        list(bench.schedule(0, 2, True, True)),
        [
            ("measured", 0, "candidate"),
            ("measured", 0, "baseline"),
            ("measured", 1, "baseline"),
            ("measured", 1, "candidate"),
        ],
    )
    invalid(bench.validate, data, 1, 0, 1, True)
    tampered = deepcopy(data)
    tampered["comparison"][0]["ratios"]["wall_seconds"]["mad"] = 0.10
    invalid(bench.validate, tampered, 1, 0, 1, True, True)
    data["samples"][0]["retained"]["sha256"] = "0" * 64
    invalid(bench.validate, data, 1, 0, 1, True, True)


def run_smoke(bin_dir, work):
    """Exercise the precise driver path, including process isolation and validation."""
    args = [
        sys.executable,
        "-B",
        str(SUITE / "benchmark.py"),
        "--bin-dir",
        str(bin_dir),
        "--blocks",
        "1",
    ]
    result = subprocess.run(args, cwd=work, capture_output=True, timeout=300, check=False)
    if result.returncode:
        raise AssertionError("smoke benchmark failed")
    report = json.loads(result.stdout)

    def validate(data):
        bench.validate(data, 1, 0, 1, False)

    validate(report)
    comparison_controls(report)
    check(
        "bench/observed",
        [report["work"][k] for k in ("motion", "rpcs", "checkpoints", "poses_at_12_hz")],
        [10000, 17500, 1, 3790],
    )
    check(
        "bench/modes", [s["mode"] for s in report["samples"]], ["E0", "EC", "ES", "G", "N0", "N12"]
    )
    for key in ("motion", "rpcs", "checkpoints"):
        data = deepcopy(report)
        del data["work"][key]
        invalid(validate, data)
    data = deepcopy(report)
    data["work"]["rpcs"] -= 1
    invalid(validate, data)
    data = deepcopy(report)
    data["samples"][-1]["retained"]["retained_poses"] -= 1
    invalid(validate, data)
    data = deepcopy(report)
    data["samples"][0]["measurements"]["peak_rss_bytes"] = None
    invalid(validate, data)
    data = deepcopy(report)
    data["samples"][0]["status"] = "timeout"
    invalid(validate, data)
    data = deepcopy(report)
    data["samples"][0]["retained"]["rows"]["actors"] += 1
    invalid(validate, data)
    for key, value in (("duration_ms", 32251), ("checkpoints", True), ("input_sha256", "Z" * 64)):
        data = deepcopy(report)
        data["work"][key] = value
        invalid(validate, data)
    for i, group, key, value in [
        (0, "rates", "input_MB_s", 0),
        (0, "rates", "snapshot_rows_s", 0),
        (3, "retained", "rows", {"rounds": 1}),
        (-1, "retained", "compression_ratio", 1),
        (-1, "retained", "events", 99),
    ]:
        data = deepcopy(report)
        data["samples"][i][group][key] = value
        invalid(validate, data)
    # This command produces a valid prefix, then times out. A partial file
    # cannot be classified as a successful run by looking at its contents.
    temp = work / "timed"
    temp.mkdir()
    source = "import sys,time; print('ready',flush=True); print('diagnostic',file=sys.stderr,flush=True); time.sleep(30)"
    timed = measured([sys.executable, "-B", "-c", source], temp, 2)
    check(
        "bench/timeout",
        [
            timed["status"],
            (temp / "stdout").read_bytes().strip().decode(),
            (temp / "stderr").read_bytes().strip().decode(),
        ],
        ["timeout", "ready", "diagnostic"],
    )
    # Each process has its own peak. There is no shared RUSAGE_CHILDREN history.
    peaks = []
    for size in (48, 1):
        dest = work / f"peak-{size}"
        dest.mkdir()
        child = measured(
            [sys.executable, "-B", "-c", f"print(len(b'X'*({size}*1024**2)))"], dest, 15
        )
        if child["status"] != "completed" or child["exit_code"] != 0:
            raise AssertionError("peak isolation worker failed")
        peaks.append(child["measurements"]["peak_rss_bytes"])
    check("bench/fresh-worker", peaks[0] > peaks[1] + 16 * 1024**2, True)
    units()
