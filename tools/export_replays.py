#!/usr/bin/env python3
"""Incrementally export a replay folder, one file at a time, with optional polling."""
from __future__ import annotations

import argparse
from pathlib import Path
import subprocess
import sys
from threading import TIMEOUT_MAX
import time

from atomic_io import (atomic_write_json, best_effort_stderr, console, export_inputs, file_stamp,
                       is_file, is_link, path_lexists, sha256_file, staging_directory, strict_json_loads)
from corpus_scan import CorpusScan, discover, find_replays, scope_line
from export_scan import WORKING_PREFIX
from summary_counters import (kill_tree, managed_process, rearmed_signals, spawn_options,
                              termination_signals)

#: A cancelled export stops at its next chunk boundary; past this it is killed.
CANCEL_GRACE_SECONDS = 60


def _wait(child, seconds=None):
    """`child.wait` in slices: Windows cannot interrupt an untimed one."""
    deadline = None if seconds is None else time.monotonic() + seconds
    while True:
        try:
            return child.wait(timeout=0.5)
        except subprocess.TimeoutExpired:
            if deadline is not None and time.monotonic() >= deadline:
                raise


def run_child(command, cancel):
    def stop(child):
        # The export checks a private marker and unwinds its own writers
        # before the staging directory is removed.
        try:
            cancel.touch()
        except OSError as exc:
            best_effort_stderr(f"Cannot signal cancellation: {exc}")
            try:
                child.terminate()
            except OSError as error:
                best_effort_stderr(f"Cannot terminate export: {error}")
        else:
            best_effort_stderr("Cancelling after the current chunk...")
        try:
            with rearmed_signals():
                _wait(child, CANCEL_GRACE_SECONDS)
        except OSError as exc:
            best_effort_stderr(f"Cannot wait for export: {exc}")
        except BaseException:  # the grace ran out, or a second interrupt arrived
            # Its staging directory and marker are removed next, so it must not outlive this.
            best_effort_stderr("Export is still running; terminating it...")
            kill_tree(child, reap=True)

    # Its own process group, so Ctrl+C reaches only the parent.
    with managed_process(command, stop=stop, **spawn_options()) as child:
        return _wait(child)


def export_one(source, root, exe, binary_hash, checkpoints, serial):
    digest = sha256_file(source)
    receipt = dict(replay=digest, executable=binary_hash, checkpoints=checkpoints)
    key = f"{digest}-{binary_hash[:16]}-{'full' if checkpoints else 'main'}"
    target = root / key
    if path_lexists(target):
        saved = target / "receipt.json"
        if is_link(target) or not is_file(saved):
            raise ValueError(f"unrecognized output: {target}")
        record = strict_json_loads(saved.read_text(encoding="utf-8"))
        if (not isinstance(record, dict) or record.get("inputs") != receipt
                or record["inputs"]["checkpoints"] is not checkpoints
                or record.get("tables") != table_hashes(target / "export", checkpoints)):
            raise ValueError(f"output changed, use a fresh directory: {target}")
        return "unchanged"
    with staging_directory(root, prefix=WORKING_PREFIX) as tmp:
        stage = tmp / "result"
        stage.mkdir()
        cancel = tmp / "cancel"
        directory = stage / "export"
        command = [str(exe), "export", str(source), "--out", str(directory),
                   "--progress", "--cancel-file", str(cancel)]
        if checkpoints:
            command.append("--checkpoints")
        if serial:
            command.append("--low-resource")
        if run_child(command, cancel):
            raise ValueError("export failed")
        if sha256_file(source) != digest or sha256_file(exe) != binary_hash:
            raise ValueError("replay or executable changed during export")
        data = dict(inputs=receipt, tables=table_hashes(directory, checkpoints))
        atomic_write_json(stage / "receipt.json", data, indent=2, ensure_ascii=True)
        if path_lexists(target):
            raise ValueError("output appeared during export")
        stage.rename(target)
    return "exported"


def table_hashes(directory, checkpoints):
    return {p.name: sha256_file(p) for p in export_inputs(directory)
            if checkpoints or not p.name.startswith("checkpoint_")}


def scan_top_level(corpus):
    """The top-level replays. An unreadable subdirectory costs only the counts of
    what is not exported (`None`); an unreadable top level still raises."""
    try:
        return discover(corpus, False)
    except OSError:
        return CorpusScan(files=find_replays(corpus, False), scanned_root=corpus,
                          recursive=False, excluded=None, linked_dirs=None)


def export_pass(args, root, exe, done, previous):
    """One pass over the folder: its scope, the counts and each file's stamp."""
    binary_hash = sha256_file(exe)
    scan = scan_top_level(args.corpus)
    counts = dict(exported=0, unchanged=0, failed=0)
    seen = {}
    for source in scan.files:
        try:
            seen[source] = stamp = (file_stamp(source), binary_hash)
            # --watch polls twice before opening a newly arrived or growing file.
            if args.watch and (previous.get(source) != stamp or done.get(source) == stamp):
                continue
            result = export_one(source, root, exe, binary_hash, args.checkpoints, args.low_resource)
            done[source] = stamp
            counts[result] += 1
            console(f"{result} {source.name}", flush=True)
        except (OSError, ValueError) as exc:
            counts["failed"] += 1
            console(f"FAILED {source.name}: {exc}", file=sys.stderr)
    return scan, counts, seen


def run_passes(args, root, exe):
    """One pass, or with --watch one per interval until interrupted."""
    previous, done, reported = {}, {}, None
    while True:
        try:
            scan, counts, seen = export_pass(args, root, exe, done, previous)
        except OSError as exc:
            if not args.watch:
                raise
            # The folder or a binary being rebuilt can be briefly unreadable.
            console(f"FAILED: {exc}", file=sys.stderr)
            reported = None
        else:
            scope = scope_line(scan, hint=False)
            # --watch stays quiet while nothing is attempted and the scope holds.
            if not args.watch or any(counts.values()) or scope != reported:
                console(scope)
                console(" / ".join(f"{name} {count}" for name, count in counts.items()), flush=True)
                reported = scope
            if not args.watch:
                if not scan.files:
                    console("FAILED: no .vrf file to export in the top-level folder", file=sys.stderr)
                return int(bool(counts["failed"]) or not scan.files)
            previous = seen
            done = {p: stamp for p, stamp in done.items() if p in seen}
        time.sleep(args.watch)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", type=Path, required=True)
    parser.add_argument("--corpus", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--checkpoints", action="store_true")
    parser.add_argument("--low-resource", action="store_true")
    parser.add_argument("--watch", type=int, metavar="SECONDS", help="rescan after each interval (minimum 5)")
    args = parser.parse_args(argv)
    if args.watch is not None and not 5 <= args.watch <= TIMEOUT_MAX:
        parser.error(f"--watch must be between 5 and {int(TIMEOUT_MAX)} seconds")
    try:
        if not args.exe.is_file() or not args.corpus.is_dir():
            parser.error("provide an executable and a replay directory")
        root, exe = args.out.resolve(), args.exe.resolve()
        if root.is_relative_to(args.corpus.resolve()):
            parser.error("choose an output outside the replay folder")
        root.mkdir(parents=True, exist_ok=True)
        # SIGTERM and SIGHUP unwind like Ctrl+C, cancelling the running export.
        with termination_signals():
            return run_passes(args, root, exe)
    except KeyboardInterrupt:
        return 130
    except OSError as exc:
        console(f"FAILED: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
