"""Run the grammar oracle across a replay corpus and summarise.

No file may crash, and every file must land at essentially the same oracle
pass rate: a file that drops means a mis-detected build or an unseen stream
shape. Lists every replay that still skips bits, most first.

One vrfkit process per replay, VRFKIT_JOBS at a time (default cores - 2, at
most 16); within a replay content blocks are order-dependent. Discovery is
corpus_scan.py's: top level unless `--recursive`.

Usage:
    python tools/validate_corpus.py <vrfkit.exe> <dir-with-vrf-files> [limit]
    python tools/validate_corpus.py <vrfkit.exe> <dir-with-vrf-files> --recursive
"""

from __future__ import annotations

import argparse
import collections
import os
import re
import subprocess
import sys
import time
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field
from decimal import Decimal
from pathlib import Path

import corpus_scan
import summary_counters as sc
from atomic_io import console

# Only complete, individual summary lines are evidence. Do not let a
# missing value consume the next line. Rust's integer counters fit in u64.
def _line(label, value=r"([0-9]{1,20})"):
    return re.compile(rf"^[ \t]*{re.escape(label)}:[ \t]+{value}[ \t]*\r?$", re.MULTILINE)


LABELS = {"branch": "Branch", "blocks": "Total content blocks", "malformed": "Malformed framing",
          "skipped": "Skipped bits", "rate": "ORACLE PASS RATE", "fields": "Fields emitted",
          "rpcs": "RPCs emitted"}
COUNTERS = ("blocks", "fields", "rpcs", "malformed", "skipped")
RATE = r"[0-9]+(?:\.[0-9]+)?"
PATTERNS = {key: _line(label) for key, label in LABELS.items()}
PATTERNS["branch"] = _line(LABELS["branch"], r"(\S+)")
PATTERNS["rate"] = _line(LABELS["rate"], rf"({RATE})%"
                         r"(?:[ \t]+\(([0-9]{1,20}) / ([0-9]{1,20}) blocks passed\))?")
_CLAIM = re.compile(r"^[ \t]*(" + "|".join(map(re.escape, LABELS.values())) + r"):", re.MULTILINE)


def parse_oracle_output(output: str):
    """Parse one oracle summary, requiring identity and pass-rate lines."""
    for label, count in collections.Counter(_CLAIM.findall(output)).items():
        if count > 1:
            return None, f"the oracle printed multiple {label} lines"
    matches = {key: pattern.search(output) for key, pattern in PATTERNS.items()}
    if matches["branch"] is None:
        return None, "the oracle did not print Branch"
    if matches["rate"] is None:
        return None, "the oracle did not print ORACLE PASS RATE"
    rate, passed, total = matches["rate"].groups()
    if Decimal(rate) > 100:
        return None, "the oracle printed an out-of-range ORACLE PASS RATE"
    if passed is not None:
        passed, total = int(passed), int(total)
        if not 0 < total <= sc.U64_MAX or passed > total:
            return None, "the oracle printed out-of-range ORACLE PASS RATE counters"
        # Match oracle.rs: subtract the failure fraction before rounding the
        # percentage, then compare printed decimals without float coercion.
        expected = (1 - float(total - passed) / float(total)) * 100
        if Decimal(rate) != Decimal(f"{expected:.6f}"):
            return None, "ORACLE PASS RATE disagrees with its block counts"
    for key, match in matches.items():
        if key not in ("branch", "rate") and match and int(match[1]) > sc.U64_MAX:
            matches[key] = None
    return matches, None


def problems(failures, missing) -> list[str]:
    """What makes this sweep a failure: a replay the oracle could not
    validate, or a counter it stopped printing (never read as 0). Pass rates
    are not gated; check_corpus_baseline.py pins each replay's."""
    out = [f"{name}: {why}" for name, why in failures]
    out += [f"the oracle did not print '{key}' on {count} replay(s), so the "
            f"corpus total for it is summed over the rest"
            for key, count in sorted(missing.items())]
    return out


def _run_one(exe: Path, path: Path) -> tuple[str | None, str]:
    """Validate one replay: `(error or None, stdout + stderr)`."""
    try:
        code, out = sc.vrfkit(exe, "validate", path, timeout=300)
    except subprocess.TimeoutExpired:
        return "timeout", ""
    except OSError as exc:
        return f"could not start oracle: {exc}", ""
    if code != 0:
        return f"exit {code}: {sc.tail(out, 3, 160)}", out
    return None, out


def oracle_entry(exe: Path, replay: Path, *, include_tail=False) -> dict:
    """Finish parsing in the worker. Regex matches retain the entire child output."""
    error, out = _run_one(exe, replay)
    if error is not None:
        return {"error": error}
    matches, error = parse_oracle_output(out)
    if error is not None:
        return {"error": f"{error}: {sc.tail(out, 3, 160)}" if include_tail else error}
    entry = {"branch": matches["branch"][1], "rate": matches["rate"][1]}
    for key in COUNTERS:
        entry[key] = int(matches[key][1]) if matches[key] else None
    if entry["blocks"] == 0:
        why = "the oracle reported 0 content blocks, so nothing was validated"
        return {"error": f"{why}: {sc.tail(out, 3, 160)}" if include_tail else why}
    return entry


def add_corpus_args(ap: argparse.ArgumentParser) -> None:
    """The flags check_decode_errors_corpus.py shares with this tool."""
    ap.add_argument("--recursive", action="store_true",
                    help="also walk subdirectories of <corpus> -- see "
                         "corpus_scan.py for why this is opt-in")
    ap.add_argument("--redact-identifiers", action="store_true",
                    help="replace corpus paths and replay filenames in output "
                         "with private, run-local labels")


def select_replays(scan: corpus_scan.CorpusScan, limit: int | None, redact: bool) -> list[Path]:
    """The first `limit` discovered replays (None: all). An empty result is
    reported here; the caller exits 2."""
    files = scan.files
    if limit is not None:
        files = files[:limit]
        print(f"limited to the first {len(files)} of {len(scan.files)} discovered")
    if not files:
        where = "<private corpus>" if redact else str(scan.scanned_root)
        console(f"no .vrf under {where}", file=sys.stderr)
    return files


def parse_args(argv: list[str]) -> argparse.Namespace:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("exe", type=Path)
    ap.add_argument("corpus", type=Path)
    ap.add_argument("limit", type=int, nargs="?", default=None,
                    help="only validate the first N discovered replays")
    add_corpus_args(ap)
    args = ap.parse_args(argv[1:])
    if args.limit is not None and args.limit < 0:
        ap.error("limit must be non-negative")
    try:
        jobs = int(os.environ.get("VRFKIT_JOBS", "").strip() or "0")
    except ValueError:
        ap.error("VRFKIT_JOBS must be a non-negative integer")
    if jobs < 0:
        ap.error("VRFKIT_JOBS must be a non-negative integer")
    # Leave two cores for the OS. Each worker runs a whole vrfkit process.
    args.jobs = max(1, min(jobs or (os.cpu_count() or 2) - 2, 16))
    return args


@dataclass
class Sweep:
    """What the oracle said over a corpus; missing counters are counted, never summed as 0."""
    ok: int = 0
    failures: list = field(default_factory=list)          # (label, why)
    branches: collections.Counter = field(default_factory=collections.Counter)
    rates: list = field(default_factory=list)             # (rate, label)
    skipping: list = field(default_factory=list)          # (bits, malformed or "?", rate, label)
    totals: collections.Counter = field(default_factory=collections.Counter)
    missing: collections.Counter = field(default_factory=collections.Counter)

    def add(self, label: str, entry: dict, redact: bool) -> None:
        if "error" in entry:
            self.failures.append((label, corpus_scan.diagnostic(entry["error"], redact)))
            return
        self.ok += 1
        self.branches[entry["branch"]] += 1
        rate = float(entry["rate"])
        self.rates.append((rate, label))
        for key in COUNTERS:
            if entry[key] is not None:
                self.totals[key] += entry[key]
            else:
                self.missing[key] += 1
        if entry["skipped"]:
            malformed = entry["malformed"]
            self.skipping.append((entry["skipped"], "?" if malformed is None else malformed, rate, label))


def _sweep(exe: Path, files: list[Path], jobs: int, redact: bool) -> Sweep:
    sweep = Sweep()
    with ThreadPoolExecutor(max_workers=jobs) as pool:
        results = pool.map(lambda f: oracle_entry(exe, f, include_tail=True), files)
        for i, (f, entry) in enumerate(zip(files, results, strict=True), 1):
            sweep.add(corpus_scan.replay_label(f, i, redact), entry, redact)
            if i % 25 == 0 or i == len(files):
                print(f"  [{i}/{len(files)}] ok={sweep.ok} failed={len(sweep.failures)}")
    return sweep


def _print_summary(sweep: Sweep, count: int, elapsed: float) -> None:
    print(f"\nelapsed {elapsed:.1f}s ({elapsed / max(count, 1):.2f}s per replay)")
    print(f"succeeded: {sweep.ok}/{count}")
    print(f"failed   : {len(sweep.failures)}")
    for name, why in sweep.failures[:15]:
        console(f"    {name}: {why}")

    if sweep.missing:
        print("\nWARNING: counters the oracle did not print (NOT counted as 0):")
        for key, absent in sweep.missing.most_common():
            print(f"  {key}: absent on {absent} replay(s)")

    print("\nbranches seen:")
    for b, c in sweep.branches.most_common():
        console(f"  {c:>4}  {b}")

    if sweep.rates:
        rates = sorted(sweep.rates)
        print("\noracle pass rate:")
        console(f"  min    {rates[0][0]:.6f}%  ({rates[0][1]})")
        print(f"  median {rates[len(rates) // 2][0]:.6f}%")
        print(f"  max    {rates[-1][0]:.6f}%")
        below = [(r, n) for r, n in rates if r < 99.99]
        print(f"  below 99.99%: {len(below)}")
        for r, n in below[:10]:
            console(f"    {r:.6f}%  {n}")

    print("\ncorpus totals:")
    for key in COUNTERS:
        print(f"  {key:<10} {sweep.totals[key]:>14,}")
    print(f"\nreplays that skip bits: {len(sweep.skipping)}")
    for skipped, malformed, rate, label in sorted(sweep.skipping, key=lambda item: -item[0]):
        console(f"  {skipped:>12,} bits  malformed={malformed}  rate={rate:.6f}%  {label}")


def main(argv: list[str]) -> int:
    args = parse_args(argv)
    scan = corpus_scan.discover_for_cli(args.corpus, args.recursive, args.redact_identifiers)
    if scan is None:
        return 1
    console(corpus_scan.scope_line(scan, args.redact_identifiers))
    files = select_replays(scan, args.limit, args.redact_identifiers)
    if not files:
        return 2

    executable = "<vrfkit>" if args.redact_identifiers else str(args.exe)
    console(f"\nvalidating {len(files)} replays with {executable} ({args.jobs} workers)\n")
    started = time.time()
    sweep = _sweep(args.exe, files, args.jobs, args.redact_identifiers)
    _print_summary(sweep, len(files), time.time() - started)

    found = problems(sweep.failures, sweep.missing)
    if found:
        print(f"\nFAILED: {len(found)} problem(s) across {len(files)} replays",
              file=sys.stderr)
        for line in found[:20]:
            console(f"    {line}", file=sys.stderr)
        return 1
    print(f"\nOK: {sweep.ok}/{len(files)} replays validated, every counter printed on "
          f"every one. Pass rates are reported above, not gated -- "
          f"check_corpus_baseline.py pins them per replay.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
