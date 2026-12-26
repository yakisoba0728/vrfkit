"""Assert that each BUILD's preserved replay still produces sane MATCH METRICS.

Framing counters cannot see a decoder that stops producing values: 13.02
moved `RoundResults` from handle 93 to 81, the match score stopped being
written, and every framing guard stayed green. This runs the layer where rows
become a scoreboard:

    vrfkit export -> tools/to_valplay_bundle.py -> valplay compute_metrics.py

**Invariants** (`invariants`) hold for any replay of any build and need no
baseline; they survive legitimate changes that move counts. **Pinned values**
catch drift in everything else, all builds in ONE file, so a build leaving the
set is itself a failure.

`kills == deaths` is NOT an invariant: a resurrected player who dies again in
the same round is two `bDied` reports but one DidKill per (round, subject).
Across five Swiftplay replays the gap was exactly 1 in each of the two with a
resurrection, 0 otherwise.

The slowest check here: five full 44-65 MB matches plus three sub-MB public
fixtures. Run it after a non-trivial change, not in a fast sweep.

Usage:
    python tools/check_metrics_baseline.py
    python tools/check_metrics_baseline.py --update
    python tools/check_metrics_baseline.py --only 13.02 --jobs 1
"""
from __future__ import annotations

import argparse
import json
import math
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import summary_counters as sc
from atomic_io import atomic_write_text, console, strict_json_loads

REPO = Path(__file__).resolve().parent.parent
DEFAULT_EXE = sc.DEFAULT_EXE
BUNDLE_TOOL = REPO / "tools" / "to_valplay_bundle.py"
DEFAULT_BASELINE = REPO / "tools" / "baselines" / "metrics_builds.json"

VALPLAY_HINT = "set VRFKIT_VALPLAY_DIR to the valplay checkout root"


def valplay_path(*parts: str) -> Path | None:
    """An explicit checkout path, including ".". A blank setting selects none."""
    root = os.environ.get("VRFKIT_VALPLAY_DIR", "")
    return Path(root, *parts) if root.strip() else None


COMPUTE_METRICS = valplay_path("pipeline", "metrics", "compute_metrics.py")


def _replay_map(document: dict, baseline: Path) -> dict:
    replays = document.get("replays")
    if (not isinstance(replays, dict) or not replays
            or not all(isinstance(k, str) and isinstance(v, str) for k, v in replays.items())):
        raise ValueError(f"baseline {baseline}: `replays` must map build to a replay path")
    return replays


#: One replay per build, as the baseline pins it (check_baseline_schemas.py
#: checks each against its build's corpus). Never the game's own Saved\Demos:
#: the game rotates it.
try:
    REPLAYS = _replay_map(sc.load_baseline(DEFAULT_BASELINE), DEFAULT_BASELINE)
except ValueError as error:
    # Only using the default map depends on this file. An explicitly named
    # baseline with its own map must still work, as must --help.
    REPLAYS = None
    _default_error = str(error)


def _inputs(baseline):
    document = sc.load_baseline(baseline, sections=("metrics",), records="metrics")
    if "replays" in document:
        replays = _replay_map(document, baseline)
    elif REPLAYS is None:
        raise ValueError(_default_error)
    else:
        replays = REPLAYS
    return replays, document


def load_replays(baseline: Path) -> dict:
    """The build -> replay map a run uses: the `replays` of the baseline it is
    given (`--baseline custom.json` pins and checks that file's replays), else
    the default baseline's, for a baseline that does not exist yet or names
    none. ValueError for a file that is not a JSON object or a malformed map."""
    return _inputs(baseline)[0]


def run_pipeline(exe: Path, replay: Path, export_dir: Path, bundle_dir: Path,
                 metrics_out: Path | None = None) -> tuple[dict | None, str, str]:
    """export -> bundle -> compute_metrics: `(metrics.json, "ok", "")`, or
    `(None, stage, why)` for the stage that failed."""
    if COMPUTE_METRICS is None:
        return None, "metrics", VALPLAY_HINT
    metrics = metrics_out or bundle_dir / "metrics.json"
    for stage, cmd in (
            ("export", [exe, "export", replay, "--out", export_dir]),
            ("bundle", [sys.executable, BUNDLE_TOOL, export_dir, "-o", bundle_dir]),
            ("metrics", [sys.executable, COMPUTE_METRICS, bundle_dir,
                         *(("-o", metrics_out) if metrics_out else ())])):
        try:
            code, text = sc.run(cmd, timeout=1800)
        except subprocess.TimeoutExpired:
            return None, stage, "timeout after 1800 seconds"
        except OSError as exc:
            return None, stage, f"could not start process: {exc}"
        if code != 0:
            return None, stage, f"rc={code}: {sc.tail(text, 3, 300) or 'no output'}"
    try:
        data = strict_json_loads(metrics.read_text(encoding="utf-8"))
        if not isinstance(data, dict):
            raise ValueError("expected a JSON object")
        return data, "ok", ""
    except (OSError, ValueError) as exc:
        return None, "metrics", f"metrics.json: {exc}"


def _at(document, *path, kind=int):
    """Read a known metrics path. An invalid result fails only this replay."""
    node = document
    for name in path:
        if not isinstance(node, dict) or name not in node:
            raise ValueError(f"missing metrics field {'.'.join(path)!r}")
        node = node[name]
    if type(node) is not kind or (kind is int and node < 0):
        raise ValueError(f"invalid metrics field {'.'.join(path)!r}")
    return node


def _counts(document, section, key):
    counts = _at(document, section, key, kind=dict)
    if any(type(v) is not int or v < 0 for v in counts.values()):
        raise ValueError(f"{section}.{key} must contain non-negative counts")
    return counts


def _sum(players: dict, field: str) -> int:
    """Do not silently treat a renamed or mistyped player counter as zero."""
    return sum(_at(values, field) for values in players.values())


def _damage_total(combat: dict) -> float:
    # Use sum, including its floating-point accuracy on Python 3.12+.
    amounts = [player.get("damage_dealt") if isinstance(player, dict) else None
               for player in combat.values()]
    if any(type(v) not in (int, float) or v < 0 for v in amounts):
        raise ValueError("missing or invalid damage_dealt")
    try:
        total = float(sum(amounts))
    except OverflowError as exc:
        raise ValueError("damage_dealt exceeds the float range") from exc
    if not math.isfinite(total):
        raise ValueError("non-finite damage_dealt")
    return round(total, 2)


def extract(m: dict) -> dict:
    """The pinned figures, all of them semantic rather than framing."""
    combat = _at(m, "combat", "per_player", kind=dict)
    tac = _at(m, "tactical", "per_player", kind=dict)
    kast = _at(m, "kast", "per_player", kind=dict)
    players = _at(m, "players", kind=list)
    shots_by_weapon = _counts(m, "weapons", "shots_by_weapon")
    return {
        "rounds_rpc": _at(m, "rounds", "round_count"),
        "rounds_objective": _at(m, "objective", "round_count"),
        "client_round_starts": _at(m, "rounds", "client_round_start_events"),
        "team_score": _counts(m, "objective", "team_score"),
        "plants": _at(m, "objective_detail", "plant_count"),
        "defuses": _at(m, "objective_detail", "defuse_count"),
        "players": len(players),
        "combat_players": len(combat),
        "kills": _sum(combat, "kills"),
        "deaths": _sum(combat, "deaths"),
        "assists": _sum(combat, "assists"),
        "headshots": _sum(combat, "headshots"),
        "damage_dealt": _damage_total(combat),
        "first_bloods": _sum(tac, "first_bloods"),
        "trade_kills": _sum(tac, "trade_kills"),
        "kast_rounds": _sum(kast, "kast_rounds"),
        "ultimate_casts": _at(m, "ultimate", "total_casts"),
        "distinct_weapons": _at(m, "weapons", "distinct_weapons"),
        "shots": sum(shots_by_weapon.values()),
        "shot_rays": _at(m, "shot_rays", "ray_count"),
        "ability_spawns": _at(m, "ability_usage", "ability_spawn_count"),
        "movement_samples": _at(m, "movement_summary", "movement_samples"),
        "economy_rounds": _at(m, "economy_detail", "rounds"),
    }


def invariants(v: dict) -> list[str]:
    """Checks that need no baseline, one message per check that fails. R1 and
    R2 catch the 13.02 RoundResults shift (objective 0 vs rpc 21); R3, a
    round with no recorded winner, cannot."""
    bad = []
    if v["rounds_objective"] <= 0:
        bad.append(
            f"R1 objective.round_count is {v['rounds_objective']}: the "
            f"BombGameState round results produced nothing. This is the exact "
            f"shape of the 13.02 RoundResults handle shift."
        )
    if v["rounds_rpc"] != v["rounds_objective"]:
        bad.append(
            f"R2 round count disagrees between its two independent sources: "
            f"ClientRoundStart RPCs say {v['rounds_rpc']}, BombGameState "
            f"RoundResults say {v['rounds_objective']}."
        )
    score_total = sum(v["team_score"].values())
    if score_total != v["rounds_objective"]:
        bad.append(
            f"R3 team_score sums to {score_total} but there are "
            f"{v['rounds_objective']} rounds: every round has exactly one "
            f"winner, so these cannot differ."
        )
    if v["players"] <= 0:
        bad.append("R4 no players were identified at all.")
    if v["kills"] > 0 and v["damage_dealt"] <= 0:
        bad.append(
            f"R5 {v['kills']} kills but zero damage: the combat report "
            f"stopped decoding while the kill timeline kept working."
        )
    return bad


def invariant_count() -> int:
    """How many checks `invariants()` runs: the distinct `R<n>` labels in its
    source, so the pass message cannot state a stale literal."""
    import inspect
    return len(set(re.findall(r"\bR\d+\b", inspect.getsource(invariants))))


def run_one(build: str, replay: Path, exe: Path) -> tuple[str, dict | None, str]:
    """`(build, extract(metrics), error)` from the pipeline, run in sibling
    scratch directories (the adapter's input and output never overlap) that
    are removed afterwards."""
    if replay is None:
        return build, None, "no replay path is configured for this build"
    if not replay.is_file():
        return build, None, f"replay not found: {replay}"
    try:
        out = Path(tempfile.mkdtemp(prefix="vrfkit-metrics-"))
    except OSError as exc:
        return build, None, f"scratch directory: {exc}"
    try:
        metrics, stage, why = run_pipeline(exe, replay, out / "export", out / "bundle",
                                           out / "metrics.json")
        if metrics is None:
            return build, None, f"{stage} failed: {why}"
        return build, extract(metrics), ""
    except ValueError as exc:
        return build, None, f"metrics.json: {exc}"
    finally:
        shutil.rmtree(out, ignore_errors=True)


def merged_metrics(stored: dict, fresh: dict, only) -> dict:
    """The metrics `--update` writes. A scoped run (`--only 13.02`) keeps the
    builds it did not look at; only an unscoped one may retire a build, or a
    build that left REPLAYS stays pinned and every later run fails on it."""
    return dict(fresh) if only is None else {**stored, **fresh}


def compare(build: str, got: dict, want: dict) -> list[str]:
    drift = []
    for key in sorted(set(got) | set(want)):
        if sc.field_changed(want, got, key):
            a = repr(got[key]) if key in got else "<absent>"
            b = repr(want[key]) if key in want else "<absent>"
            drift.append(f"{build} {key}: got {a}, baseline {b}")
    return drift


def _preflight(args) -> tuple[dict, dict, dict] | None:
    """`(replays, stored document, selected builds)`, or None after saying why not."""
    try:
        replays, document = _inputs(args.baseline)
    except ValueError as exc:
        console(f"FAILED: {exc}", file=sys.stderr)
        return None
    unknown = sorted(set(args.only or ()) - set(replays))
    if unknown:
        console(f"unknown build(s): {', '.join(unknown)}; known: {sorted(replays)}", file=sys.stderr)
        return None

    if not args.exe.is_file():
        console(f"executable not found: {args.exe}\n"
                f"build it with: cargo build --release -p vrfkit", file=sys.stderr)
        return None
    if COMPUTE_METRICS is None:
        console(VALPLAY_HINT, file=sys.stderr)
        return None
    if not COMPUTE_METRICS.is_file():
        console(f"valplay compute_metrics not found: {COMPUTE_METRICS}\n{VALPLAY_HINT}", file=sys.stderr)
        return None

    builds = {k: v for k, v in replays.items()
              if args.only is None or k in args.only}
    if not builds:
        console(f"no builds selected; known: {sorted(replays)}", file=sys.stderr)
        return None
    if not args.update and not args.baseline.is_file():
        console(f"\nbaseline not found: {args.baseline}\n"
                f"create it with --update", file=sys.stderr)
        return None
    if not args.update and sc.missing_sections(args.baseline, document, ("metrics",)):
        return None
    stored = document.get("metrics", {})
    # Only a scoped update copies existing records. A full run can retire a
    # build, and either kind of update can repair the records it replaces.
    if args.update and args.only:
        for build in sorted(stored.keys() - builds.keys()):
            if build not in replays:
                console(f"FAILED: metrics.{build} has no replay", file=sys.stderr)
                return None
            problems = sc.metric_problems(build, stored[build]) or [
                f"metrics.{build}: {msg}" for msg in invariants(stored[build])]
            if problems:
                console(f"FAILED: {problems[0]}", file=sys.stderr)
                return None
    return replays, document, builds


def _run_builds(builds: dict, exe: Path, jobs: int) -> tuple[dict, list]:
    """`({build: extracted metrics}, ["build: error"])`, printed as each finishes."""
    print(f"running export -> bundle -> compute_metrics on {len(builds)} build(s), "
          f"{jobs}-wide")
    started = time.time()
    results, failures = {}, []
    with ThreadPoolExecutor(max_workers=jobs) as pool:
        for build, values, err in pool.map(
            lambda kv: run_one(kv[0], sc.baseline_input(None, kv[1]), exe),
            sorted(builds.items()),
        ):
            if values is None:
                failures.append(f"{build}: {err}")
                console(f"  {build}  PIPELINE FAILED  {err}")
            else:
                results[build] = values
                console(f"  {build}  rounds={values['rounds_objective']:>3} "
                        f"score={values['team_score']} "
                        f"players={values['players']:>2} "
                        f"kills={values['kills']:>4}")
    print(f"elapsed {time.time() - started:.1f}s")
    return results, failures


def _update(args, replays: dict, stored: dict, results: dict) -> int:
    metrics = merged_metrics(stored, results, args.only)
    payload = {
        "note": "Semantic metrics per build. See the module docstring: "
                "framing counters cannot see a decoder that stops "
                "producing values.",
        "replays": replays,
        "metrics": metrics,
    }
    atomic_write_text(
        args.baseline, json.dumps(payload, indent=1, sort_keys=True) + "\n")
    kept = sorted(set(metrics) - set(results))
    console(f"\nwrote {args.baseline}: re-pinned {len(results)} build(s)"
            + (f", kept {len(kept)} not looked at ({', '.join(kept)})"
               if kept else ""))
    return 0


def _drift(want: dict, results: dict, only) -> list[str]:
    drift = []
    for build in sorted(results):
        if build not in want:
            drift.append(f"{build}: present in this run, absent from the baseline")
        else:
            drift.extend(compare(build, results[build], want[build]))
    for build in sorted(want):
        if build not in results and (only is None or build in only):
            drift.append(f"{build}: in the baseline, MISSING from this run")
    return drift


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--baseline", type=Path, default=DEFAULT_BASELINE)
    ap.add_argument("--exe", type=Path, default=DEFAULT_EXE)
    ap.add_argument("--jobs", type=int, default=3)
    ap.add_argument("--only", action="append", default=None,
                    help="limit to these builds (repeatable)")
    ap.add_argument("--update", action="store_true",
                    help="rewrite the baseline from this run")
    args = ap.parse_args()
    if args.jobs < 1:
        ap.error("--jobs must be at least 1")

    ready = _preflight(args)
    if ready is None:
        return 2
    replays, document, builds = ready
    stored = document.get("metrics", {})
    results, failures = _run_builds(builds, args.exe, args.jobs)

    # Invariants first: they are the point, and they apply even with --update.
    broken = []
    for build, values in sorted(results.items()):
        for msg in invariants(values):
            broken.append(f"{build}: {msg}")
        broken.extend(sc.metric_problems(build, values))

    if broken:
        print(f"\nFAILED: {len(broken)} invariant violation(s)", file=sys.stderr)
        for msg in broken:
            console(f"    {msg}", file=sys.stderr)
        if args.update:
            console("  baseline NOT updated -- refusing to pin a broken run.",
                    file=sys.stderr)
        return 1
    if failures:
        print(f"\nFAILED: {len(failures)} build(s) did not complete the pipeline",
              file=sys.stderr)
        for msg in failures:
            console(f"    {msg}", file=sys.stderr)
        return 1
    if args.update:
        return _update(args, replays, stored, results)

    drift = _drift(stored, results, args.only)
    if drift:
        console(f"\nFAILED: {len(drift)} metric(s) drifted from "
                f"{args.baseline.name}", file=sys.stderr)
        for msg in drift:
            console(f"    {msg}", file=sys.stderr)
        print("  If the change is intended, re-pin with --update.", file=sys.stderr)
        return 1

    n_inv = len(results) * invariant_count()
    print(f"\nOK: {len(results)} build(s) pass {n_inv} invariant checks and match "
          f"{sum(len(v) for v in results.values())} pinned metric values")
    return 0


if __name__ == "__main__":
    raise SystemExit(sc.run_baseline_cli(main))
