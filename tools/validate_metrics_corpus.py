#!/usr/bin/env python3
"""Reproduce metrics.json for every replay that has a reference bundle.

Runs check_metrics_baseline.py's pipeline (vrfkit export, the valplay adapter,
compute_metrics.py) on each replay with BOTH a source .vrf and a reference
metrics.json under VRFKIT_VALPLAY_DIR, then diffs them section by section: a
section EXACT on one replay and different on ten is not EXACT, it is lucky.
Nothing under valplay/ is written; outputs go to out/xval/<id>/ and
out/xval_bundle/<id>/, and the sections exact on every replay to
out/xval_summary.json. Pin a separate copy outside the work directories
and pass it to `--expect-exact` to detect regressions.

Usage:
    python tools/validate_metrics_corpus.py [--limit N] [--only <id>]
                                            [--jobs N] [--expect-exact FILE]
"""

from __future__ import annotations

import argparse
import json
import ntpath
import os
import re
import sys
import time
from concurrent.futures import BrokenExecutor, ProcessPoolExecutor, as_completed
from pathlib import Path, PureWindowsPath

import check_metrics_baseline as cmb
from corpus_scan import find_replays
from atomic_io import (atomic_write_text, console, is_dir, is_file, is_link, path_exists, remove_tree,
                       require_descendant, require_regular_output, run_file_cli, strict_json_loads)

REPO = Path(__file__).resolve().parent.parent
EXPORTS = cmb.valplay_path("pipeline", "exports")
VRF_DIR = cmb.valplay_path("data", "raw", "vrf")
VRFKIT = cmb.DEFAULT_EXE

# Present in metrics.json but not a metric: provenance that necessarily differs
# because the two bundles live at different paths.
NON_METRIC_KEYS = {"source"}
REPLAY_ID_RE = re.compile(r"[A-Za-z0-9][A-Za-z0-9._-]*\Z")


def _valid_id(name):
    if not isinstance(name, str) or not REPLAY_ID_RE.fullmatch(name):
        return False
    if sys.platform != "win32":
        return True
    return not name.endswith(".") and not (ntpath.isreserved(name) if hasattr(ntpath, "isreserved")
                                            else PureWindowsPath(name).is_reserved())


def discover():
    """Replay ids that have both a reference metrics.json and a source .vrf."""
    if EXPORTS is None or VRF_DIR is None:
        console(cmb.VALPLAY_HINT, file=sys.stderr)
        return []
    if not is_dir(EXPORTS):
        console(f"{cmb.VALPLAY_HINT}; exports dir not found at {EXPORTS}", file=sys.stderr)
        return []
    if not is_dir(VRF_DIR):
        console(f"{cmb.VALPLAY_HINT}; corpus dir not found at {VRF_DIR}", file=sys.stderr)
        return []
    have_vrf = {os.path.normcase(p.stem) for p in find_replays(VRF_DIR, recursive=False)}
    references = [d.name for d in sorted(EXPORTS.iterdir()) if is_dir(d) and path_exists(d / "metrics.json")]
    out = [name for name in references if os.path.normcase(name) in have_vrf]
    print(f"references: {len(references)}, without replay: {len(references) - len(out)}")
    return out


def replay_path(replay_id: str) -> Path:
    """Prefer an exact suffix. Any other spelling must identify one source."""
    exact = VRF_DIR / f"{replay_id}.vrf"
    if is_file(exact):
        return exact
    matches = [p for p in find_replays(VRF_DIR, recursive=False)
               if os.path.normcase(p.stem) == os.path.normcase(replay_id)]
    if len(matches) > 1:
        raise ValueError(f"ambiguous replay suffix for {replay_id!r}")
    return matches[0] if matches else exact


def fresh_dir(path: Path, root: Path | None = None) -> Path:
    """Delete `path` and recreate it empty: these directories persist between
    runs, and a stale metrics.json read after a compute_metrics that wrote
    nothing would compare EXACT against its own reference."""
    root = root or path.parent
    remove_tree(path, root)  # refuses a path outside `root` before deleting
    path.mkdir(parents=True, exist_ok=True)
    return path


def failures(results: list[dict]) -> list[str]:
    """Replays that did not complete the pipeline, as readable lines; any one
    fails the run, however many others finished."""
    return [f"{r['id']}: failed at {r['stage']} -- {str(r.get('error', ''))[:160]}"
            for r in results if r["stage"] != "ok"]


def work_dirs(replay_id: str) -> tuple[Path, Path]:
    out = REPO / "out"
    return out / "xval" / replay_id, out / "xval_bundle" / replay_id


def _protect_work(ids, sources):
    """Check the entire batch before any worker can clear another replay's input."""
    inputs = {EXPORTS, VRF_DIR, VRFKIT, cmb.COMPUTE_METRICS, cmb.BUNDLE_TOOL, *sources}
    roots = {EXPORTS.resolve(), VRF_DIR.resolve()}
    targets = {require_regular_output(REPO / "out" / "xval_summary.json")}
    for replay_id in ids:
        inputs.add(EXPORTS / replay_id / "metrics.json")
        for path in work_dirs(replay_id):
            if is_link(path):
                raise ValueError(f"linked work directory: {path}")
            resolved = require_descendant(path, path.parent)
            if resolved in targets:
                raise ValueError(f"repeated work directory: {path}")
            targets.add(resolved)
    for path in targets:
        if not targets.isdisjoint(path.parents) or any(path.is_relative_to(root) for root in roots):
            raise ValueError(f"overlapping work directory: {path}")
    for path in inputs - {None}:
        resolved = path.resolve()
        if resolved in targets or not targets.isdisjoint(resolved.parents):
            raise ValueError(f"input overlaps a work directory or summary: {path}")


def protect_expected(pinned: Path, summary: Path, ids: list[str]) -> None:
    """Keep both the pinned file and its directory entry out of worker cleanup."""
    paths = {pinned.resolve(), pinned.parent.resolve() / pinned.name, Path(os.path.abspath(pinned))}
    if summary.resolve() in paths:
        raise ValueError("pinned file aliases the output summary; use a separate copy")
    for replay_id in ids:
        for directory in work_dirs(replay_id):
            root = directory.resolve()
            if any(path.is_relative_to(root) for path in paths):
                raise ValueError(f"pinned file is inside a work directory: {directory}")


def process(replay_id: str) -> dict:
    """Export, adapt and compute metrics for one replay. Returns a result dict."""
    t0 = time.time()
    if not _valid_id(replay_id):
        return {"id": str(replay_id), "stage": "input", "error": "invalid replay id"}

    if VRF_DIR is None or EXPORTS is None:
        return {"id": replay_id, "stage": "input", "error": cmb.VALPLAY_HINT}
    try:
        source = replay_path(replay_id)
        reference = EXPORTS / replay_id / "metrics.json"
        for kind, path in (("replay", source), ("reference", reference)):
            if not is_file(path):
                return {"id": replay_id, "stage": "input", "error": f"missing {kind}: {path}"}
    except (OSError, ValueError) as exc:
        return {"id": replay_id, "stage": "input", "error": str(exc)}
    try:
        ref = strict_json_loads(reference.read_text(encoding="utf-8"))
    except (OSError, ValueError) as exc:
        return {"id": replay_id, "stage": "input", "error": f"invalid reference: {exc}"}
    if not isinstance(ref, dict):
        return {"id": replay_id, "stage": "input", "error": "reference is not an object"}
    if not ref.keys() - NON_METRIC_KEYS:
        return {"id": replay_id, "stage": "input", "error": "reference has no metric sections"}

    export_dir, bundle_root = work_dirs(replay_id)
    try:
        _protect_work([replay_id], [source])
        fresh_dir(export_dir, export_dir.parent)
        fresh_dir(bundle_root, bundle_root.parent)
    except (OSError, RuntimeError, ValueError) as exc:
        return {"id": replay_id, "stage": "input", "error": str(exc)}

    ours, stage, error = cmb.run_pipeline(VRFKIT, source, export_dir, bundle_root)
    if ours is None:
        return {"id": replay_id, "stage": stage, "error": error}
    if not ours.keys() - NON_METRIC_KEYS:
        return {"id": replay_id, "stage": "metrics", "error": "output has no metric sections"}
    sections = sorted((ours.keys() | ref.keys()) - NON_METRIC_KEYS)
    # Serialized, because Python equates 1, 1.0 and True at any depth.
    status = {s: ("EXACT" if s in ours and s in ref
                  and json.dumps(ours[s], sort_keys=True) == json.dumps(ref[s], sort_keys=True)
                  else "differs")
              for s in sections}
    return {
        "id": replay_id,
        "stage": "ok",
        "elapsed_s": round(time.time() - t0, 1),
        "sections": status,
    }


def _selected_ids(args) -> list[str] | None:
    """The requested or discovered ids, deduplicated before `--limit`; None on a failed discovery."""
    unique = {}
    try:
        selected = args.only or discover()
    except OSError as exc:
        console(f"FAILED: cannot discover replay inputs: {exc}", file=sys.stderr)
        return None
    for replay_id in selected:
        unique.setdefault(os.path.normcase(replay_id), replay_id)
    ids = list(unique.values())
    return ids if args.limit is None else ids[: args.limit]


def _load_expected(pinned: Path, summary: Path, ids: list[str]) -> list[str] | None:
    """The pinned always_exact names, or None after saying why they are unusable."""
    try:
        protect_expected(pinned, summary, ids)
        expected = strict_json_loads(pinned.read_text(encoding="utf-8"))["always_exact"]
        if (not isinstance(expected, list) or not expected
                or not all(isinstance(s, str) and s.strip() and s not in NON_METRIC_KEYS for s in expected)
                or len(set(expected)) != len(expected)):
            raise TypeError("always_exact must be a nonempty list of distinct metric section names")
    except (OSError, RuntimeError, ValueError, KeyError, TypeError) as exc:
        console(f"--expect-exact {pinned}: {exc!r}", file=sys.stderr)
        return None
    return expected


def _process_all(ids: list[str], jobs: int) -> list[dict]:
    print(f"cross-validating {len(ids)} replays with {jobs} workers")
    results = []
    with ProcessPoolExecutor(max_workers=jobs) as pool:
        futures = {pool.submit(process, r): r for r in ids}
        try:
            for fut in as_completed(futures):
                try:
                    res = fut.result()
                except (BrokenExecutor, OSError) as exc:
                    res = {"id": futures[fut], "stage": "worker",
                           "error": f"{type(exc).__name__}: {exc}"}
                results.append(res)
                if res["stage"] != "ok":
                    console(f"  {res['id']}  FAILED at {res['stage']}: {res['error'][:160]}")
                else:
                    n_exact = sum(1 for v in res["sections"].values() if v == "EXACT")
                    console(f"  {res['id']}  {n_exact}/{len(res['sections'])} exact"
                            f"  ({res['elapsed_s']}s)")
        except BaseException:
            for future in futures:
                future.cancel()
            raise
    return results


def _print_matrix(order: list[dict], all_sections: list[str]) -> list[str]:
    """The section-by-replay table; the sections EXACT on every replay."""
    print()
    console(f"{'section':18s} " + " ".join(r["id"][:8] for r in order) + "   all-exact")
    print("-" * (19 + 9 * len(order) + 12))
    always = []
    for s in all_sections:
        marks = []
        for r in order:
            v = r["sections"].get(s)
            marks.append("   ok    " if v == "EXACT" else ("   --    " if v else "   ?     "))
        every = all(r["sections"].get(s) == "EXACT" for r in order)
        if every:
            always.append(s)
        console(f"{s:18s} " + "".join(marks) + ("   YES" if every else "   no"))
    return always


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--limit", type=int, default=None)
    ap.add_argument("--only", action="append", default=None)
    ap.add_argument("--jobs", type=int, default=3,
                    help="parallel replays; each uses ~2 GB, so keep it small")
    ap.add_argument("--expect-exact", type=Path, default=None,
                    help="a separate pinned JSON with an always_exact list: "
                         "fail when one of its sections is not EXACT on every replay")
    args = ap.parse_args()
    if args.jobs < 1:
        ap.error("--jobs must be at least 1")
    if sys.platform == "win32" and args.jobs > 61:
        ap.error("process mode supports at most 61 workers on Windows")
    if args.limit is not None and args.limit < 0:
        ap.error("--limit must be non-negative")

    ids = _selected_ids(args)
    if ids is None:
        return 2
    if not ids:
        print("no replays with both a reference bundle and a source .vrf",
              file=sys.stderr)
        return 2
    for replay_id in ids:
        if not _valid_id(replay_id):
            console(f"invalid replay id: {replay_id!r}", file=sys.stderr)
            return 2
    if EXPORTS is None or VRF_DIR is None:
        console(cmb.VALPLAY_HINT, file=sys.stderr)
        return 2
    summary = REPO / "out" / "xval_summary.json"
    expected = []
    if args.expect_exact:
        expected = _load_expected(args.expect_exact, summary, ids)
        if expected is None:
            return 2
    if cmb.sc.no_exe(VRFKIT):
        return 2

    try:
        sources = (replay_path(name) for name in ids) if is_dir(VRF_DIR) else ()
        _protect_work(ids, sources)
    except (OSError, RuntimeError, ValueError) as exc:
        console(f"FAILED: {exc}", file=sys.stderr)
        return 2
    results = _process_all(ids, args.jobs)
    ok = [r for r in results if r["stage"] == "ok"]
    if not ok:
        print("\nno replay completed", file=sys.stderr)
        return 1

    all_sections = sorted({s for r in ok for s in r["sections"]})
    order = sorted(ok, key=lambda r: r["id"])
    always = _print_matrix(order, all_sections)

    print()
    print(f"replays compared        : {len(ok)} of {len(ids)}")
    console(f"sections exact on ALL {len(ok):>2}: {len(always)} / {len(all_sections)}")
    console(f"  {', '.join(always) if always else '(none)'}")
    if len(ok) < 2:
        # "EXACT on all" over one replay is the claim this tool exists to
        # test, not evidence for it.
        print("  NOTE: 'ALL' is one replay here; that is the single-replay "
              "claim this run was supposed to generalise.")

    atomic_write_text(summary, json.dumps(
        {"replays": order, "always_exact": always}, indent=1))
    console(f"\nwrote {summary}")

    lost = sorted(set(expected) - set(always))
    if args.expect_exact:
        print(f"expected exact on every replay: {len(expected)}, not exact now: {len(lost)}")
    dead = failures(results)
    if dead:
        print(f"\nFAILED: {len(dead)} of {len(ids)} replay(s) did not complete "
              f"the pipeline", file=sys.stderr)
        for line in dead[:15]:
            console(f"    {line}", file=sys.stderr)
    if lost:
        console(f"\nFAILED: expected EXACT on every replay, and not: {', '.join(lost)}",
                file=sys.stderr)
    return 1 if dead or lost else 0


if __name__ == "__main__":
    raise SystemExit(run_file_cli(main))
