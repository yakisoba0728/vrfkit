"""Benchmark only generated replays. Emit one JSON report after verifying fixed work.

The preflight, plain JSON controls, decoding, fingerprints and all assertions
are outside the measured child. No input replay or corpus option is accepted.
"""

from __future__ import annotations

import argparse
import json
import math
import os
import platform
import subprocess
import sys
import tempfile
import zlib
from pathlib import Path
from statistics import median

import pyarrow
import pyarrow.parquet as pq
from measure import measured as measure_child

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[1] / "tools"))
import benchmark_resources as resources

MODES = ("E0", "EC", "ES", "G", "N0", "N12")
EXT = ".exe" if os.name == "nt" else ""
POSES = {1: 3790, 5: 18950, 10: 37900, 20: 75810}


class Invariant(ValueError):
    """Only constant labels are allowed to leave a failed run."""


def expect(got, wanted, label):
    if got != wanted:
        raise Invariant(label)


def gunzip(data):
    """The viewer publishes one complete gzip member with no trailing bytes."""
    stream = zlib.decompressobj(16 + zlib.MAX_WBITS)
    try:
        out = stream.decompress(data) + stream.flush()
    except zlib.error as exc:
        raise ValueError("corrupt gzip") from exc
    if not stream.eof or stream.unused_data or stream.unconsumed_tail:
        raise ValueError("incomplete gzip or extra member")
    return out


def clock(k):
    return 1000 + (125 * k + 2) // 4


def indices(blocks, hz):
    """Set union from the authoring specification, independent of consumer code."""
    n = blocks * 1000
    if not hz:
        return range(n)
    bins = {}
    chosen = {0, n - 1}
    for i in range(n):
        bins.setdefault(clock(i) * hz // 1000, i)
        if i and (i % 1000 in (0, 4, 64, 960) or i == 11992):
            chosen.update((i - 1, i))
    chosen.update(bins.values())
    if blocks in POSES:
        expect(len(chosen) * 10, POSES[blocks], "12 Hz clock")
    return sorted(chosen)


def expected_work(n):
    switch = int(n >= 12)
    return {
        "blocks": n,
        "ticks": n * 1000,
        "motion": n * 10000,
        "rpcs": n * 17500,
        "serials": n * 7383 - 2 * switch,
        "damage": n * 100,
        "life": n * 10,
        "actors": 56,
        "fields": 160 + n * 21635 + 2 * switch,
        "chunks": n * 4,
        "checkpoints": n,
        "saved_motion": n * 10,
        "saved_fields": n * 100,
    }


def table_counts(n, saved):
    work = expected_work(n)
    counts = {
        "actors": 56,
        "partials": 0,
        "net_guids": 124,
        "fields": work["fields"],
        "events": n + int(n >= 12),
        "movement": n * 10000,
    }
    if saved:
        fixed = {
            "actors": 25,
            "blocks": 54,
            "export_fields": 59,
            "export_groups": 13,
            "fields": 100,
            "guid_entries": 37,
            "net_guids": 37,
        }
        counts.update({"checkpoint_" + key: value * n for key, value in fixed.items()})
    return counts


def pose(i, p):
    def wave(u):
        u %= 128
        return min(u, 128 - u)

    return [
        clock(i),
        200 * p + 4 * wave(i + 7 * p),
        100 * (1 + p % 5) + 2 * wave(i + 17 * p),
        0,
        90 * (p % 2),
        0,
    ]


def gameplay(doc, n):
    coverage = doc["coverage"]
    expect(
        (coverage["block_verdict"], coverage["decode_errors"], coverage["skipped_checkpoints"]),
        ("passed", 0, n),
        "gameplay coverage",
    )
    expect(
        (len(doc["players"]), doc["deaths"], doc["awarded"], len(doc["rounds"])),
        (10, [], [], n),
        "gameplay population",
    )
    for i, row in enumerate(doc["rounds"]):
        origin = 1000 * i
        expect(
            [
                row[k]
                for k in (
                    "round_number",
                    "reset_ms",
                    "native_start_ms",
                    "buy_end_ms",
                    "post_round_ms",
                    "winning_team",
                    "result",
                )
            ],
            [
                i,
                clock(origin),
                clock(origin + 4),
                clock(origin + 64),
                clock(origin + 960),
                "Blue" if i < 12 else "Red",
                "time_expired",
            ],
            "gameplay round",
        )


def viewer(doc, blocks, hz):
    chosen = indices(blocks, hz)
    provenance = doc["provenance"]
    expect(
        (doc["format"], doc["version"], provenance["redacted"]),
        ("vrfview", 1, True),
        "viewer contract",
    )
    expect(
        [p["label"] for p in doc["players"]],
        [f"Player {p}" for p in range(1, 11)],
        "redacted roster",
    )
    work = expected_work(blocks)
    expect(
        provenance["tables"],
        {
            "fields": work["fields"],
            "actors": work["actors"],
            "movement": work["motion"],
            "events": blocks + int(blocks >= 12),
        },
        "native source census",
    )
    expect(
        [
            provenance["manifest"][key]
            for key in ("duration_ms", "frames", "replay_data_chunks", "decode_errors")
        ],
        [clock(1000 * blocks), work["ticks"], work["chunks"], 0],
        "native input quality",
    )
    expect([r["p"] for r in doc["tracks"]], list(range(1, 11)), "track owners")
    for p, track in enumerate(doc["tracks"]):
        expect(track.get("cuts", []) + track.get("gaps", []), [], "continuous track")
        expect(len(track["samples"]), 6 * len(chosen), "sample count")
        for j, i in enumerate(chosen):
            expect(track["samples"][6 * j : 6 * j + 6], pose(i, p), "sample coordinates")
    expect(len(doc["rounds"]), blocks, "native rounds")
    for i, row in enumerate(doc["rounds"]):
        expect(
            [row["sourceNumber"], row["start"], row["live"], row["post"], row["winner"]],
            [
                i,
                clock(1000 * i),
                clock(1000 * i + 64),
                clock(1000 * i + 960),
                "Blue" if i < 12 else "Red",
            ],
            "native round boundaries",
        )
        expect(
            row["loadouts"],
            [
                {"p": p, "primary": "Vandal", "sidearm": "Classic", "armorType": "Plasma"}
                for p in range(1, 11)
            ],
            "native loadouts",
        )
    expect(
        [e["kind"] for e in doc["events"] if e["kind"] != "damage"],
        ["switch"] if blocks >= 12 else [],
        "native other events",
    )
    expect(
        [e["t"] for e in doc["events"] if e["kind"] == "switch"],
        [clock(11992)] if blocks >= 12 else [],
        "switch clock",
    )
    expect(
        [(s["t"], s["p"], s["credits"]) for s in doc["states"] if "credits" in s],
        [(clock(1000 * b), p + 1, 800 + 100 * b + p) for b in range(blocks) for p in range(10)],
        "ten fresh balances every round",
    )
    hits = [e for e in doc["events"] if e["kind"] == "damage"]
    expect(len(hits), blocks * 100, "damage population")
    for i, hit in enumerate(hits):
        b, u = divmod(i, 100)
        expect(
            [hit[k] for k in ("t", "p", "target", "amount", "taken", "lethal", "at")],
            [
                clock(1000 * b + 96 + 8 * u),
                (u + 5) % 10 + 1,
                u % 10 + 1,
                1,
                1,
                False,
                [120, 100, 70],
            ],
            "damage witness",
        )
    expect(
        [(s["t"], s["p"], s["hp"]) for s in doc["states"] if "hp" in s and s["hp"] is not None],
        [
            (clock(1000 * b + j), p + 1, value)
            for b in range(blocks)
            for j, p, value in (
                [(1 + p // 5, p, 100) for p in range(10)]
                + [(96 + 8 * u, u % 10, 99 - u // 10) for u in range(100)]
            )
        ],
        "HP changes",
    )
    expect(doc["provenance"]["sampleHz"], hz, "rate")
    expect(doc["provenance"]["counts"]["movement"], len(chosen) * 10, "retained count")
    return len(chosen) * 10


def pose_control(data, blocks, hz):
    """A cardinality-preserving coordinate change must fail outside timed work."""
    doc = resources.strict_json(data.decode("utf8"))
    viewer(doc, blocks, hz)
    doc["tracks"][0]["samples"][1] += 1
    try:
        viewer(doc, blocks, hz)
    except Invariant as error:
        expect(str(error), "sample coordinates", "wrong reason for mutation failure")
        return
    raise Invariant("altered position was accepted")


def generate(program, folder, blocks, timeout):
    result = subprocess.run(
        [program, "scale", str(blocks), folder], check=True, capture_output=True, timeout=timeout
    )
    expect(json.loads(result.stdout), expected_work(blocks), "independent RPC and field census")
    return folder / "scale.vrf"


def digest(path):
    return resources.sha256_file(path)


def export_check(directory, log, replay, n, saved):
    fp = resources.fingerprint(directory, log, saved, replay.stat().st_size)
    manifest = json.loads((directory / "manifest.json").read_bytes())
    q = manifest["quality"]
    expect(q["net"]["rpcs"], 17500 * n, "RPC count")
    expect(q["net"]["unresolved_rpc_payloads_preserved"], 0, "unresolved main payload")
    expect(manifest["duration_ms"], clock(n * 1000), "duration")
    if saved:
        cp = q["checkpoints"]
        expect(cp["net"]["unresolved_rpc_payloads_preserved"], 0, "unresolved saved payload")
        expect(
            (cp["checkpoint_chunks"], cp["checkpoint_movement_rows_dropped"]),
            (n, 10 * n),
            "saved movement intentionally omitted from Parquet",
        )
    rows = {p.stem: pq.ParquetFile(p).metadata.num_rows for p in directory.glob("*.parquet")}
    expect(rows, table_counts(n, saved), "Parquet rows")
    # A valid footer with the right row count is insufficient. Check every value.
    cols = ["time_ms", "pos_x", "pos_y", "pos_z", "yaw", "pitch", "character_net_guid", "timestamp"]
    cursor = 0
    for batch in pq.ParquetFile(directory / "movement.parquet").iter_batches(columns=cols):
        for row in zip(*(c.to_pylist() for c in batch.columns), strict=True):
            k, p = divmod(cursor, 10)
            expect(list(row), [*pose(k, p), 40 + 2 * p, k + 1], "Parquet motion")
            cursor += 1
    expect(cursor, 10000 * n, "complete motion traversal")
    return fp, rows


def invocation(program, replay, mode, directory, *, gzip=True):
    prefix = [str(program)]
    if mode.startswith("E"):
        args = ["export", str(replay), "--out", str(directory / "data")]
        if mode != "E0":
            args.append("--checkpoints")
        if mode == "ES":
            args.append("--low-resource")
        return prefix + args
    if mode == "G":
        return prefix + ["gameplay", str(replay), "--json"]
    return prefix + ["vrfview", str(replay), "--sample-hz", mode[1:]] + (["--gzip"] if gzip else [])


def throughput(size, seconds, movement, rpcs):
    # Decimal MB/s uses the complete physical input, even for main-only modes.
    return {
        "input_MB_s": size / 1e6 / seconds,
        "movement_rows_s": movement / seconds,
        "rpc_invocations_s": rpcs / seconds,
    }


# Informational, never a pass/fail budget on shared PR runners. A second
# independently qualified comparison is needed to confirm an alarm.
POLICY = {
    "wall_seconds": (1.10, 0.020, 0.03, 0.05),
    "cpu_total_seconds": (1.10, 0.020, 0.03, 0.05),
    "peak_rss_bytes": (1.08, 8 * 1024**2, 0.02, 0.03),
}


def assessment(metric, result, calibration):
    if result is None:
        return "invalid"
    limit, floor, drift, variation = POLICY[metric]
    center = result["median_candidate_over_baseline"]
    if center <= 0:
        return "invalid"
    if result["mad"] / center > variation or calibration and abs(center - 1) > drift:
        return "noisy"
    count = len(result["candidate_over_baseline"])
    if calibration:
        return "calibrated" if count >= 5 else "insufficient_pairs"
    if count < 7:
        return "insufficient_pairs"
    elevated = (
        center > limit,
        result["median_difference"] > floor,
        result["increased"] * 7 >= count * 6,
    )
    if all(elevated):
        return "regression_candidate"
    if any(elevated[:2]):
        return "inspect"
    return "clear"


def paired(samples, calibration=False):
    ratios = resources.paired_ratios(samples)
    for metric, result in ratios.items():
        if result:
            values = result["candidate_over_baseline"]
            mid = median(values)
            result.update(
                mad=median(abs(v - mid) for v in values),
                minimum=min(values),
                maximum=max(values),
                increased=sum(v > 1 for v in values),
            )
            pairs = {}
            for sample in samples:
                if sample["phase"] == "measured":
                    pairs.setdefault(sample["round"], {})[sample["variant"]] = sample[
                        "measurements"
                    ][metric]
            result["median_difference"] = median(
                x["candidate"] - x["baseline"] for x in pairs.values()
            )
            result["assessment"] = assessment(metric, result, calibration)
    return ratios


def measure_mode(program, replay, directory, mode, blocks, timeout, fingerprints, controls):
    directory.mkdir()
    command = invocation(program, replay, mode, directory)
    result = measure_child(command, directory, timeout)
    if result["status"] == "timeout":
        raise Invariant(mode + " timeout")
    expect((result["status"], result["exit_code"]), ("completed", 0), mode + " child status")
    metrics = result["measurements"]
    resources.validate_measurements(metrics)
    if not metrics["peak_rss_bytes"] or not metrics["cpu_total_seconds"]:
        raise ValueError("missing child measurement")
    log = directory / ("stderr" if mode.startswith("E") else "stdout")
    seconds = metrics["wall_seconds"]
    rates = throughput(replay.stat().st_size, seconds, blocks * 10000, blocks * 17500)
    work = {}
    if mode.startswith("E"):
        fp, rows = export_check(directory / "data", log, replay, blocks, mode != "E0")
        tables = {k: v["sha256"] for k, v in fp["tables"].items()}
        main = {k: v for k, v in tables.items() if not k.startswith("checkpoint_")}
        expect(main, fingerprints.setdefault("main", main), "identical main tables")
        key = "saved" if mode != "E0" else "plain"
        reference = fingerprints.setdefault(key, fp)
        expect(resources.same_output(fp, reference), True, "identical export fingerprint")
        rates["main_rows_s"] = sum(rows[k] for k in resources.MAIN_TABLES) / seconds
        rates["snapshot_rows_s"] = (
            sum(rows[k] for k in resources.CHECKPOINT_TABLES) / seconds if mode != "E0" else None
        )
        work.update(
            rows=rows,
            output_bytes=fp["output_bytes"],
            parquet_bytes=fp["parquet_bytes"],
            sha256=resources.json_hash(tables),
            manifest_sha256=fp["manifest_sha256"],
        )
    else:
        raw = log.read_bytes()
        if mode == "G":
            doc = resources.strict_json(raw.decode("utf8"))
            gameplay(doc, blocks)
            rows = {
                k: len(doc[k])
                for k in ("players", "rounds", "awarded", "deaths", "kill_data", "rewards")
            }
            expect(
                rows,
                {
                    "players": 10,
                    "rounds": blocks,
                    "awarded": 0,
                    "deaths": 0,
                    "kill_data": 0,
                    "rewards": 0,
                },
                "summary rows",
            )
            work.update(output_bytes=len(raw), rows=rows)
            rates["summary_rows_s"] = sum(rows.values()) / seconds
        else:
            raw_json = gunzip(raw)
            expect(raw_json, controls[mode], "gzip and plain bytes")
            doc = resources.strict_json(raw_json.decode("utf8"))
            poses = viewer(doc, blocks, int(mode[1:]))
            work.update(
                output_bytes=len(raw),
                json_bytes=len(raw_json),
                retained_poses=poses,
                damage=blocks * 100,
                retained_fraction=poses / (10000 * blocks),
            )
            work.update(
                states=len(doc["states"]),
                events=len(doc["events"]),
                compression_ratio=len(raw_json) / len(raw),
            )
            rates["viewer_rows_s"] = (poses + len(doc["states"]) + len(doc["events"])) / seconds
            rates["retained_poses_s"] = poses / seconds
        # Ignore the producer version only for cross-binary semantic equality.
        if mode != "G":
            doc["provenance"].pop("vrfkitVersion", None)
        semantic = resources.json_hash(doc)
        expect(semantic, fingerprints.setdefault(mode, semantic), "equal consumer semantics")
        work["sha256"] = semantic
    rates["output_MB_s"] = work["output_bytes"] / 1e6 / seconds
    return {
        "mode": mode,
        "elapsed_ms": 1000 * seconds,
        "peak_rss_bytes": metrics["peak_rss_bytes"],
        "peak_rss_MiB": metrics["peak_rss_bytes"] / 1024**2,
        "measurements": metrics,
        "retained": work,
        "rates": rates,
        "status": "passed",
        "equal_output": True,
    }


def source_fingerprint():
    source = [HERE / p for p in ("benchmark.py", "measure.py", "Cargo.toml", "build.rs")]
    source.extend(sorted((HERE / "src").glob("*.rs")))
    return resources.json_hash({str(p.relative_to(HERE)): digest(p) for p in source})


def schedule(warmups, repeats, paired_run, candidate_first=False):
    for phase, number, variant in resources.plan(warmups, repeats):
        if candidate_first:
            variant = "baseline" if variant == "candidate" else "candidate"
        if paired_run or variant == "baseline":
            yield phase, number, variant


def comparison_for(mode, samples, calibration):
    ratios = paired(samples, calibration)
    return {
        "mode": mode,
        "calibration": calibration,
        "ratios": ratios,
        "assessment": {k: assessment(k, v, calibration) for k, v in ratios.items()},
    }


def performance_status(comparison):
    """A semantic pass alone never qualifies a timing claim."""
    if not comparison:
        return "baseline_only"
    flags = {value for item in comparison for value in item["assessment"].values()}
    if flags.intersection(("invalid", "noisy", "insufficient_pairs")):
        return "inconclusive"
    if "regression_candidate" in flags:
        return "requires_confirmation"
    if flags == {"calibrated"}:
        return "calibrated"
    return "inspect" if "inspect" in flags else "requires_calibration"


def benchmark(args, root):
    n = args.blocks
    generator = args.bin_dir / ("vrf-synth" + EXT)
    programs = {"baseline": args.bin_dir / ("synth-consumer" + EXT)}
    if args.candidate:
        programs["candidate"] = args.candidate
    binaries = {**programs, "generator": generator}
    build = json.loads(
        subprocess.run([generator, "identity"], capture_output=True, check=True, timeout=10).stdout
    )
    hashes = {key: digest(path) for key, path in binaries.items()}
    replay = generate(generator, root / "first", n, args.timeout)
    copy = generate(generator, root / "second", n, args.timeout)
    expect(replay.read_bytes(), copy.read_bytes(), "cross-process reproduction")
    original = digest(replay)
    controls = {}
    for variant, exe in programs.items():
        controls[variant] = {}
        for mode in ("N0", "N12"):
            result = subprocess.run(
                invocation(exe, replay, mode, root, gzip=False),
                capture_output=True,
                check=True,
                timeout=args.timeout,
            )
            pose_control(result.stdout, n, int(mode[1:]))
            controls[variant][mode] = result.stdout
    samples, fingerprints, comparison = [], {}, []
    for mode in MODES:
        measured = []
        for phase, number, variant in schedule(
            args.warmups, args.repeats, bool(args.candidate), args.candidate_first
        ):
            # Reuse one immutable replay. Discard each fresh export only after inspection.
            with tempfile.TemporaryDirectory(dir=root) as tmp:
                sample = measure_mode(
                    programs[variant],
                    replay,
                    Path(tmp) / "sample",
                    mode,
                    n,
                    args.timeout,
                    fingerprints,
                    controls[variant],
                )
            sample.update(variant=variant, phase=phase, round=number, order=len(samples))
            samples.append(sample)
            measured.append(sample)
        if args.candidate:
            calibration = hashes["baseline"] == hashes["candidate"]
            comparison.append(comparison_for(mode, measured, calibration))
    expect(digest(replay), original, "unchanged replay")
    expect({k: digest(p) for k, p in binaries.items()}, hashes, "unchanged executables")
    return {
        "schema_version": 1,
        "verdict": "pass",
        "performance_status": performance_status(comparison),
        "failed_checks": [],
        "scope": scope(n),
        "identity": {
            "suite": "vrf-synth-suite",
            "recipe": 1,
            "build": build,
            "system": platform.system(),
            "architecture": platform.machine(),
            "python": platform.python_version(),
            "pyarrow": pyarrow.__version__,
            "command_ids": MODES,
            "source_digest": source_fingerprint(),
            "comparison_policy": {
                k: {"ratio": v[0], "floor": v[1], "aa_drift": v[2], "relative_mad": v[3]}
                for k, v in POLICY.items()
            },
            "cpu_count": os.cpu_count(),
            "binary_sha256": hashes,
            "lock_sha256": digest(
                next(
                    path
                    for path in (HERE / "Cargo.lock", HERE.parents[1] / "Cargo.lock")
                    if path.exists()
                )
            ),
            "warmups": args.warmups,
            "candidate_first": args.candidate_first,
            "repeats": args.repeats,
            "timeout_s": args.timeout,
            "measurement": "one child per worker with independent stdout and stderr",
            "allocator_instrumented": False,
            "browser_instrumented": False,
        },
        "work": dict(
            **expected_work(n),
            input_bytes=replay.stat().st_size,
            input_sha256=original,
            duration_ms=clock(1000 * n),
            poses_at_12_hz=len(indices(n, 12)) * 10,
            deterministic=True,
            changed_pose_refused=True,
            integrity="pass",
        ),
        "samples": samples,
        "comparison": comparison,
        "browser": [],
    }


def scope(n):
    return {1: "smoke", 5: "quarter", 10: "half", 20: "full"}.get(n, "custom")


def is_digest(value):
    return (
        isinstance(value, str) and len(value) == 64 and all(c in "0123456789abcdef" for c in value)
    )


def verify_rates(sample, work):
    """Reconstruct independent output totals before trusting a reported rate."""
    mode = sample["mode"]
    retained = sample["retained"]
    blocks = work["blocks"]
    seconds = sample["measurements"]["wall_seconds"]
    totals = {
        "input_MB_s": work["input_bytes"] / 1e6,
        "output_MB_s": retained["output_bytes"] / 1e6,
        "movement_rows_s": work["motion"],
        "rpc_invocations_s": work["rpcs"],
    }
    if mode.startswith("E"):
        saved = mode != "E0"
        tables = table_counts(blocks, saved)
        expect(retained["rows"], tables, "retained tables")
        expect(is_digest(retained["manifest_sha256"]), True, "manifest digest")
        expect(0 < retained["parquet_bytes"] < retained["output_bytes"], True, "table sizes")
        totals["main_rows_s"] = sum(n for k, n in tables.items() if not k.startswith("checkpoint_"))
        totals["snapshot_rows_s"] = (
            sum(n for k, n in tables.items() if k.startswith("checkpoint_")) if saved else None
        )
    elif mode.startswith("N"):
        poses = work["motion" if mode == "N0" else "poses_at_12_hz"]
        events = work["damage"] + int(blocks >= 12)
        expect(retained["retained_poses"], poses, "retained tracks")
        expect(retained["retained_fraction"], poses / work["motion"], "retention fraction")
        expect(retained["damage"], work["damage"], "retained hit count")
        expect(retained["events"], events, "retained event count")
        expect(retained["states"] >= work["life"] + work["damage"], True, "life observations")
        expect(retained["json_bytes"] > 0, True, "viewer document size")
        expect(
            retained["compression_ratio"],
            retained["json_bytes"] / retained["output_bytes"],
            "compression ratio",
        )
        totals["retained_poses_s"] = poses
        totals["viewer_rows_s"] = poses + retained["states"] + events
    else:
        rows = {
            "players": 10,
            "rounds": blocks,
            "awarded": 0,
            "deaths": 0,
            "kill_data": 0,
            "rewards": 0,
        }
        expect(retained["rows"], rows, "retained gameplay summary")
        totals["summary_rows_s"] = blocks + 10
    expect(sample["rates"].keys(), totals.keys(), "metric inventory")
    for key, count in totals.items():
        rate = sample["rates"][key]
        if count is None:
            expect(rate, None, "disabled metric")
        else:
            expect(
                type(rate) in (int, float) and math.isclose(rate * seconds, count, rel_tol=1e-12),
                True,
                "rate/" + key,
            )


def validate(report, blocks, warmups, repeats, paired_run, candidate_first=False):
    """Recheck work and the full run plan before exposing any ratios."""
    expect(report["schema_version"], 1, "report schema")
    expect(report["scope"], scope(blocks), "report size")
    expect(report["failed_checks"], [], "failed checks")
    expect(report["verdict"], "pass", "verdict")
    identity = report["identity"]
    expect(tuple(identity["command_ids"]), MODES, "command inventory")
    expect(
        (identity["warmups"], identity["repeats"], identity["candidate_first"]),
        (warmups, repeats, candidate_first),
        "run plan",
    )
    hashes = identity["binary_sha256"]
    expect(
        set(hashes),
        {"baseline", "generator"} | ({"candidate"} if paired_run else set()),
        "binary inventory",
    )
    expect(
        all(
            is_digest(h)
            for h in (*hashes.values(), identity["source_digest"], identity["lock_sha256"])
        ),
        True,
        "build digests",
    )
    work = report["work"]
    expect(work["duration_ms"], clock(1000 * blocks), "input duration")
    for key, count in expected_work(blocks).items():
        expect(type(work.get(key)) is int and work[key] == count, True, "work/" + key)
    expect(work.get("poses_at_12_hz"), 10 * len(indices(blocks, 12)), "sample budget")
    expect(
        work["deterministic"] is True
        and work["changed_pose_refused"] is True
        and work["integrity"] == "pass",
        True,
        "work qualification",
    )
    expect(
        is_digest(work["input_sha256"]) and work["input_bytes"] > 0, True, "input digest and length"
    )
    expected = [
        (mode, phase, number, variant)
        for mode in MODES
        for phase, number, variant in schedule(warmups, repeats, paired_run, candidate_first)
    ]
    samples = report["samples"]
    outputs = {}
    expect(len(samples), len(expected), "sample population")
    for i, (sample, key) in enumerate(zip(samples, expected, strict=True)):
        expect(sample["order"], i, "sample order")
        expect(
            tuple(sample[k] for k in ("mode", "phase", "round", "variant")), key, "pair ordering"
        )
        expect((sample["status"], sample["equal_output"]), ("passed", True), "sample acceptance")
        m = sample["measurements"]
        resources.validate_measurements(m)
        expect(
            bool(m["peak_rss_bytes"] and m["cpu_total_seconds"]),
            True,
            "required metrics",
        )
        expect(sample["peak_rss_bytes"], m["peak_rss_bytes"], "RSS copy")
        expect(sample["elapsed_ms"], m["wall_seconds"] * 1000, "wall copy")
        expect(sample["peak_rss_MiB"], m["peak_rss_bytes"] / 1024**2, "RSS conversion")
        mode = key[0]
        result = sample["retained"]
        expect(result["output_bytes"] > 0 and is_digest(result["sha256"]), True, "output identity")
        fingerprint = (result["sha256"], result.get("manifest_sha256"))
        expect(
            fingerprint,
            outputs.setdefault("EC" if mode == "ES" else mode, fingerprint),
            "output changed",
        )
        verify_rates(sample, work)
    recalculated = []
    if paired_run:
        calibration = hashes["candidate"] == hashes["baseline"]
        for mode in MODES:
            series = [s for s in samples if s["mode"] == mode]
            recalculated.append(comparison_for(mode, series, calibration))
    expect(report["comparison"], recalculated, "paired statistics")
    expect(report["performance_status"], performance_status(recalculated), "qualified status")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--bin-dir", required=True, type=Path, help="directory containing both release binaries"
    )
    parser.add_argument("--blocks", type=int, choices=range(1, 21), default=1)
    parser.add_argument(
        "--candidate", type=Path, help="second compatible consumer for alternating paired runs"
    )
    parser.add_argument(
        "--candidate-first",
        action="store_true",
        help="reverse the initial A/B pair order for a confirmation batch",
    )
    parser.add_argument("--warmups", type=int, default=0)
    parser.add_argument("--repeats", type=int, default=1)
    parser.add_argument("--timeout", type=int, default=90, help="seconds per consumer child")
    parser.add_argument("--out", type=Path, help="new JSON file, default stdout")
    args = parser.parse_args()
    if args.repeats < 1 or args.warmups < 0 or args.timeout < 1:
        parser.error("invalid run plan")
    if args.candidate_first and not args.candidate:
        parser.error("--candidate-first requires --candidate")
    args.bin_dir = args.bin_dir.resolve()
    if args.candidate:
        args.candidate = args.candidate.resolve()
    os.umask(0o077)
    if args.out and args.out.exists():
        parser.error("a new report destination is required")
    try:
        with tempfile.TemporaryDirectory(prefix="vrf-scale-") as folder:
            report = benchmark(args, Path(folder))
        validate(
            report,
            args.blocks,
            args.warmups,
            args.repeats,
            args.candidate is not None,
            args.candidate_first,
        )
    except (
        Invariant,
        KeyError,
        OSError,
        TypeError,
        ValueError,
        subprocess.SubprocessError,
    ) as error:
        # Never offer an earlier set of successful timing ratios after a
        # crashed process, missing metric or semantic failure.
        reason = str(error) if isinstance(error, Invariant) else type(error).__name__
        report = {
            "schema_version": 1,
            "scope": scope(args.blocks),
            "verdict": "failed",
            "performance_status": "invalid",
            "failed_checks": [reason],
            "comparison": [],
            "samples": [],
            "browser": [],
        }
    output = json.dumps(report, sort_keys=True, indent=2, allow_nan=False)
    if args.out:
        with args.out.open("x", encoding="utf8") as sink:
            sink.write(output + "\n")
    else:
        print(output)
    return int(report["verdict"] != "pass")


if __name__ == "__main__":
    with resources.sc.termination_signals():
        raise SystemExit(main())
