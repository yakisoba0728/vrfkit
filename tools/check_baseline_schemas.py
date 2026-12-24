#!/usr/bin/env python3
"""Validate every committed baseline's schema and cross-file identities."""

from __future__ import annotations

import argparse
import math
import re
import sys
from collections import Counter
from pathlib import Path, PureWindowsPath

from atomic_io import strict_json_loads
from check_export_baseline import (
    CHECKPOINT_COUNTERS, CHECKPOINT_PARQUET_FILES, COUNTERS, PARQUET_FILES,
)
import summary_counters as sc

REPO = Path(__file__).resolve().parent.parent
BASELINES = REPO / "tools" / "baselines"
MAIN_COUNTERS = frozenset(COUNTERS)
CHECKPOINT_ONLY_COUNTERS = frozenset(CHECKPOINT_COUNTERS)
MAIN_PARQUET = tuple(PARQUET_FILES)
CORPUS_TOTALS = ("blocks", "fields", "rpcs", "malformed", "skipped")
#: Builds pinned by metrics_builds.json; each also has a corpus baseline.
BUILDS = ("12.10", "12.11", "13.00", "13.01", "13.02", "13.04", "13.05", "13.06")
#: Builds pinned by a corpus baseline: every build in the transform registry.
#: 12.10, 12.11 and 13.00 are the public fixtures CI fetches; every other
#: corpus is private and checked locally.
CORPUS_BUILDS = (
    "11.06", "11.07", "11.08", "11.09", "11.10", "11.11",
    "12.00", "12.01", "12.02", "12.03", "12.04", "12.05", "12.06", "12.07",
    "12.08", "12.09", "12.10", "12.11",
    "13.00", "13.01", "13.02", "13.04", "13.05", "13.06", "13.08", "13.09", "13.10",
    "13.11", "china-13.11",
)


def corpus_baseline_name(build: str) -> str:
    """`13.11` -> `build_1311.json`, `china-13.11` -> `build_china_1311.json`.
    The branch is `++Ares-Core+release-<build>` either way."""
    return f"build_{build.replace('-', '_').replace('.', '')}.json"


CORPUS_BASELINES = {build: corpus_baseline_name(build) for build in CORPUS_BUILDS}
SHA256_RE = re.compile(r"[0-9a-f]{64}\Z")
KNOWN_BASELINES = {
    "bench.json", "metrics_builds.json", "export_02d4d478.json",
    "checkpoint_02d4d478.json", *CORPUS_BASELINES.values(),
}
METRIC_INT_FIELDS = {
    "ability_spawns", "assists", "client_round_starts", "combat_players",
    "deaths", "defuses", "distinct_weapons", "economy_rounds",
    "first_bloods", "headshots", "kast_rounds", "kills", "movement_samples",
    "plants", "players", "rounds_objective", "rounds_rpc", "shot_rays",
    "shots", "trade_kills", "ultimate_casts",
}
METRIC_FIELDS = METRIC_INT_FIELDS | {"damage_dealt", "team_score"}


def _keys(path: Path, value: dict, expected: set[str], problems: list[str]) -> None:
    got = set(value) if isinstance(value, dict) else set()
    if got != expected:
        problems.append(
            f"{path.name}: keys are {sorted(got)}, expected {sorted(expected)}"
        )


def _object(path: Path, data: dict, key: str, problems: list[str]) -> dict:
    value = data.get(key)
    if isinstance(value, dict):
        return value
    problems.append(f"{path.name}: {key} must be an object")
    return {}


def _nonnegative_int(value) -> bool:
    return isinstance(value, int) and not isinstance(value, bool) and value >= 0


def validate_bench_baseline(path: Path, data: dict) -> list[str]:
    """`export` and `replay`, and optionally `export_checkpoints`; nothing else."""
    problems: list[str] = []
    timings = {"export"} | ({"export_checkpoints"} & set(data))
    _keys(path, data, {"replay"} | timings, problems)
    replay = data.get("replay")
    if not isinstance(replay, str) or not replay.endswith(".vrf"):
        problems.append(f"{path.name}: replay must name a .vrf file")
    for key in sorted(timings):
        elapsed = data.get(key)
        if not isinstance(elapsed, float) or not math.isfinite(elapsed) or elapsed <= 0:
            problems.append(f"{path.name}: {key} must be a positive finite float")
    return problems


def validate_metrics_baseline(path: Path, data: dict) -> list[str]:
    problems: list[str] = []
    _keys(path, data, {"note", "replays", "metrics"}, problems)
    if not isinstance(data.get("note"), str) or not data.get("note"):
        problems.append(f"{path.name}: note must be a non-empty string")
    replays = _object(path, data, "replays", problems)
    metrics = _object(path, data, "metrics", problems)
    _keys(path, replays, set(BUILDS), problems)
    _keys(path, metrics, set(BUILDS), problems)
    for build, replay in replays.items():
        if not isinstance(replay, str) or not replay.endswith(".vrf"):
            problems.append(f"{path.name}: replays.{build} must name a .vrf file")
    for build, values in metrics.items():
        if not isinstance(values, dict):
            problems.append(f"{path.name}: metrics.{build} must be an object")
            continue
        _keys(path, values, METRIC_FIELDS, problems)
        for field in METRIC_INT_FIELDS:
            if not _nonnegative_int(values.get(field)):
                problems.append(
                    f"{path.name}: metrics.{build}.{field} must be a "
                    "non-negative integer"
                )
        damage = values.get("damage_dealt")
        if (
            not isinstance(damage, float)
            or not math.isfinite(damage)
            or damage < 0
        ):
            problems.append(
                f"{path.name}: metrics.{build}.damage_dealt must be a "
                "non-negative finite float"
            )
        score = values.get("team_score")
        if not isinstance(score, dict):
            problems.append(f"{path.name}: metrics.{build}.team_score must be an object")
            continue
        _keys(path, score, {"Blue", "Red"}, problems)
        for team in ("Blue", "Red"):
            if not _nonnegative_int(score.get(team)):
                problems.append(
                    f"{path.name}: metrics.{build}.team_score.{team} must be a "
                    "non-negative integer"
                )
    return problems


def validate_export_baseline(path: Path, data: dict) -> list[str]:
    problems: list[str] = []
    _keys(path, data, {"replay", "counters", "parquet"}, problems)
    if not isinstance(data.get("replay"), str) or not data.get("replay", "").endswith(".vrf"):
        problems.append(f"{path.name}: replay must name a .vrf file")

    checkpoint = path.name.startswith("checkpoint_")
    expected_counters = MAIN_COUNTERS | (CHECKPOINT_ONLY_COUNTERS if checkpoint else set())
    counters = _object(path, data, "counters", problems)
    # Named, not only a key mismatch: its tail/trailer numbers must be
    # remeasured with a current executable, never converted.
    if sc.obsolete_baseline(counters):
        problems.append(f"{path.name}: {sc.OBSOLETE_MOVEMENT_CONTRACT}")
    _keys(path, counters, set(expected_counters), problems)
    for key, value in counters.items():
        if not sc.is_u64_count(value):
            problems.append(f"{path.name}: counters.{key} must be a u64 count")

    expected_tables = set(MAIN_PARQUET) | (set(CHECKPOINT_PARQUET_FILES) if checkpoint else set())
    parquet = _object(path, data, "parquet", problems)
    _keys(path, parquet, expected_tables, problems)
    for name, record in parquet.items():
        if not isinstance(record, dict):
            problems.append(f"{path.name}: parquet.{name} must be an object")
            continue
        _keys(path, record, {"rows", "bytes", "sha256"}, problems)
        for field in ("rows", "bytes"):
            if not sc.is_u64_count(record.get(field)):
                problems.append(
                    f"{path.name}: parquet.{name}.{field} must be a u64 count"
                )
        digest = record.get("sha256")
        if not isinstance(digest, str) or SHA256_RE.fullmatch(digest) is None:
            problems.append(f"{path.name}: parquet.{name}.sha256 is not a measured SHA-256")
    return problems


def validate_corpus_baseline(path: Path, data: dict) -> list[str]:
    problems: list[str] = []
    _keys(path, data, {"corpus", "branches", "totals", "per_file"}, problems)
    if not isinstance(data.get("corpus"), str) or not data.get("corpus"):
        problems.append(f"{path.name}: corpus must be a non-empty string")
    branches = _object(path, data, "branches", problems)
    totals = _object(path, data, "totals", problems)
    per_file = _object(path, data, "per_file", problems)
    _keys(path, totals, set(CORPUS_TOTALS), problems)
    summed = Counter({key: 0 for key in CORPUS_TOTALS})
    seen_branches: Counter[str] = Counter()
    if not per_file:
        problems.append(f"{path.name}: per_file must contain at least one replay")
    for name, entry in per_file.items():
        if not isinstance(name, str) or not name.endswith(".vrf") or not isinstance(entry, dict):
            problems.append(f"{path.name}: invalid per_file entry {name!r}")
            continue
        _keys(path, entry, {"branch", "rate", *CORPUS_TOTALS}, problems)
        branch = entry.get("branch")
        if isinstance(branch, str) and branch:
            seen_branches[branch] += 1
        else:
            problems.append(f"{path.name}: {name}.branch must be a non-empty string")
        try:
            rate = float(entry["rate"]) if isinstance(entry.get("rate"), str) else -1
        except ValueError:
            rate = -1
        if not 0 <= rate <= 100:
            problems.append(f"{path.name}: {name}.rate is not a percentage")
        for key in CORPUS_TOTALS:
            value = entry.get(key)
            if not sc.is_u64_count(value):
                problems.append(f"{path.name}: {name}.{key} must be a u64 count")
            else:
                summed[key] += value
    # A sum over multiple replays can legitimately exceed u64.
    for label, values in (("totals", totals), ("branches", branches)):
        for key, value in values.items():
            if not _nonnegative_int(value):
                problems.append(f"{path.name}: {label}.{key} must be a non-negative integer")
    if dict(seen_branches) != branches:
        problems.append(f"{path.name}: branches do not count per_file entries")
    if dict(summed) != totals:
        problems.append(f"{path.name}: totals do not sum per_file entries")
    return problems


def _basename(raw: str) -> str:
    return PureWindowsPath(raw).name


def validate_repository(root: Path = BASELINES) -> list[str]:
    problems: list[str] = []
    loaded: dict[str, dict] = {}
    for path in sorted(root.glob("*.json")):
        try:
            value = strict_json_loads(path.read_text(encoding="utf-8"))
        except (OSError, ValueError, RecursionError) as exc:
            problems.append(f"{path.name}: invalid JSON: {exc}")
            continue
        if not isinstance(value, dict):
            problems.append(f"{path.name}: top level must be an object")
            continue
        loaded[path.name] = value
        if path.name not in KNOWN_BASELINES:
            problems.append(f"{path.name}: unknown baseline schema; refusing to skip")
        elif path.name.startswith(("export_", "checkpoint_")):
            problems.extend(validate_export_baseline(path, value))
        elif path.name.startswith("build_"):
            problems.extend(validate_corpus_baseline(path, value))
        elif path.name == "bench.json":
            problems.extend(validate_bench_baseline(path, value))
        elif path.name == "metrics_builds.json":
            problems.extend(validate_metrics_baseline(path, value))

    missing = sorted(KNOWN_BASELINES - set(loaded))
    if missing:
        problems.append("missing committed baselines: " + ", ".join(missing))
        return problems

    export = loaded["export_02d4d478.json"]
    checkpoint = loaded["checkpoint_02d4d478.json"]
    if export.get("replay") != checkpoint.get("replay"):
        problems.append("export/checkpoint baselines name different replays")
    export_counters = export.get("counters", {})
    checkpoint_counters = checkpoint.get("counters", {})
    if isinstance(export_counters, dict) and isinstance(checkpoint_counters, dict):
        main_keys = set(export_counters) | {
            key for key in checkpoint_counters if not key.startswith("cp_")}
        for key in main_keys:
            if export_counters.get(key) != checkpoint_counters.get(key):
                problems.append(f"export/checkpoint counter {key} disagrees")
    export_parquet = export.get("parquet", {})
    checkpoint_parquet = checkpoint.get("parquet", {})
    if isinstance(export_parquet, dict) and isinstance(checkpoint_parquet, dict):
        for name in MAIN_PARQUET:
            # partials.parquet holds both streams under --checkpoints.
            if name == "partials":
                continue
            if export_parquet.get(name) != checkpoint_parquet.get(name):
                problems.append(f"export/checkpoint {name}.parquet disagrees")

    bench = loaded["bench.json"]
    if bench.get("replay") != export.get("replay"):
        problems.append("bench/export baselines name different replays")

    metrics = loaded["metrics_builds.json"]
    replays = metrics.get("replays") if isinstance(metrics.get("replays"), dict) else {}

    for build, filename in CORPUS_BASELINES.items():
        corpus = loaded[filename]
        expected_branch = f"++Ares-Core+release-{build}"
        per_file = corpus.get("per_file")
        per_file = per_file if isinstance(per_file, dict) else {}
        if corpus.get("branches") != {expected_branch: len(per_file)}:
            problems.append(f"{filename}: branch does not identify build {build}")
        if build in BUILDS:
            replay = replays.get(build, "")
            if isinstance(replay, str) and _basename(replay) not in per_file:
                problems.append(f"metrics/build baseline replay disagrees for {build}")
    replay_1301 = replays.get("13.01", "")
    if isinstance(replay_1301, str) and _basename(replay_1301) != export.get("replay"):
        problems.append("metrics/export baseline replay disagrees for 13.01")
    return problems


def main() -> int:
    argparse.ArgumentParser(description=__doc__).parse_args()
    problems = validate_repository()
    if problems:
        print(f"FAILED: {len(problems)} baseline schema/cross-file problem(s)", file=sys.stderr)
        for problem in problems:
            print(f"  {problem}", file=sys.stderr)
        return 1
    print(
        f"OK: {len(list(BASELINES.glob('*.json')))} committed baselines are "
        f"consistent"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
