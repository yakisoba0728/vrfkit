#!/usr/bin/env python3
"""Pin a corpus's oracle numbers and fail when they drift.

validate_corpus.py prints what a corpus does; this pins its per-file and total
figures in a JSON baseline and exits 1 on any difference. A relative corpus
path resolves against VRFKIT_CORPUS_DIR; a missing corpus is SKIPPED unless
--require-input or VRFKIT_REQUIRE_CORPUS is set.

Usage:
    python tools/check_corpus_baseline.py --baseline tools/baselines/build_1302.json
    python tools/check_corpus_baseline.py --baseline <path> --update
"""

from __future__ import annotations

import argparse
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
from atomic_io import console, is_dir, is_file, path_exists  # noqa: E402
from validate_corpus import COUNTERS, oracle_entry  # noqa: E402
from corpus_scan import find_replays  # noqa: E402
import summary_counters as sc  # noqa: E402

REPO = Path(__file__).resolve().parent.parent
DEFAULT_EXE = sc.DEFAULT_EXE


def measure(exe: Path, root: Path, jobs: int = 1) -> dict:
    """Run the oracle over every .vrf under root and collect the numbers.

    `jobs` oracle processes run at once; results are folded in file order, so
    the output is the same for any `jobs`."""
    if jobs < 1:
        raise ValueError("jobs must be at least 1")
    files = find_replays(root, recursive=True)
    totals = dict.fromkeys(COUNTERS, 0)
    branches = {}
    per_file = {}
    with ThreadPoolExecutor(max_workers=jobs) as pool:
        results = pool.map(lambda f: oracle_entry(exe, f), files)
        for replay, entry in zip(files, results, strict=True):
            per_file[replay.relative_to(root).as_posix()] = entry
            if "error" in entry:
                continue
            branch = entry["branch"]
            branches[branch] = branches.get(branch, 0) + 1
            for key in totals:
                if entry[key] is not None:  # A missing counter still prevents pinning.
                    totals[key] += entry[key]

    return {"branches": branches, "totals": totals, "per_file": per_file}


def unpinnable(current: dict) -> list[str]:
    """Why this run must not become a baseline: a replay the oracle could not
    validate, or a counter it did not print."""
    reasons = []
    if not current["per_file"]:
        return ["no replay produced any numbers"]
    for name in sorted(current["per_file"]):
        entry = current["per_file"][name]
        if "error" in entry:
            reasons.append(f"{name}: the oracle failed ({entry['error']})")
            continue
        for key in sorted(k for k, v in entry.items() if v is None):
            reasons.append(f"{name}: the oracle did not print {key}")
    return reasons


BASELINE_SECTIONS = ("branches", "totals", "per_file")


def diff(baseline: dict, current: dict) -> list[str]:
    """Every way the two disagree, as human-readable lines."""
    out = []
    want, got = baseline["totals"], current["totals"]
    for key in want | got:
        if sc.field_changed(want, got, key):
            out.append(f"total {key}: {got.get(key)} (baseline {want.get(key)})")
    want, got = baseline["branches"], current["branches"]
    if any(sc.field_changed(want, got, key) for key in want.keys() | got.keys()):
        out.append(f"branches: {got} (baseline {want})")

    b_files, c_files = set(baseline["per_file"]), set(current["per_file"])
    for name in sorted(b_files - c_files):
        out.append(f"missing replay: {name}")
    for name in sorted(c_files - b_files):
        out.append(f"replay not in baseline: {name}")
    for name in sorted(b_files & c_files):
        want, got = baseline["per_file"][name], current["per_file"][name]
        for key in sorted(set(want) | set(got)):
            if sc.field_changed(want, got, key):
                out.append(f"{name} {key}: {got.get(key)} (baseline {want.get(key)})")
    return out


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--baseline", type=Path, required=True)
    ap.add_argument("--exe", type=Path, default=DEFAULT_EXE)
    ap.add_argument("--corpus", type=sc.input_path, default=None,
                    help="overrides the corpus path stored in the baseline")
    ap.add_argument("--jobs", type=int, default=1,
                    help="oracle processes to run at once (default 1); the result does not depend on it")
    ap.add_argument("--update", action="store_true",
                    help="rewrite the baseline from the current numbers")
    ap.add_argument("--require-input", action="store_true",
                    help="fail instead of skipping when the corpus is absent/empty")
    args = ap.parse_args()

    if args.jobs < 1:
        ap.error("--jobs must be at least 1")
    if sc.no_exe(args.exe):
        return 2
    try:
        stored = sc.load_baseline(args.baseline, label="corpus",
                                  sections=BASELINE_SECTIONS, records="per_file")
    except ValueError as exc:
        console(f"FAILED: {exc}", file=sys.stderr)
        return 2
    refusal = args.update and sc.machine_path(args.corpus, stored.get("corpus"), "corpus",
                                              args.baseline)
    if refusal:
        console(refusal, file=sys.stderr)
        return 2
    corpus = sc.baseline_input(args.corpus, stored.get("corpus", ""))
    if corpus is None or not path_exists(corpus):
        return sc.missing_input("no corpus named (pass --corpus or store one in the baseline)"
                                if corpus is None else f"corpus not present ({corpus})",
                                args.require_input)
    if not is_dir(corpus):
        console(f"FAILED: corpus is not a directory: {corpus}", file=sys.stderr)
        return 2
    if not args.update:
        # With no reference, preserve the empty-corpus skip without running any oracles.
        if not stored and not is_file(args.baseline) and not find_replays(corpus, recursive=True):
            return sc.missing_input(f"no .vrf under {corpus}", args.require_input)
        if sc.missing_sections(args.baseline, stored, BASELINE_SECTIONS):
            return 2
    current = measure(args.exe, corpus, args.jobs)
    if not current["per_file"]:
        return sc.missing_input(f"no .vrf under {corpus}", args.require_input)

    pinned = {"corpus": stored.get("corpus") or str(args.corpus), **current}
    verdict = sc.pin_or_diff(args.baseline, stored, pinned, args.update,
                             unpinnable(current), diff)
    if verdict is not None:
        return verdict
    print(f"OK: {len(current['per_file'])} replays match the baseline "
          f"(branches {current['branches']}, malformed {current['totals']['malformed']})")
    return 0


if __name__ == "__main__":
    raise SystemExit(sc.run_baseline_cli(main))
