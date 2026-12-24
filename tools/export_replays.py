#!/usr/bin/env python3
"""Incrementally export a replay folder, one file at a time, with optional polling."""
from __future__ import annotations

import argparse
from contextlib import suppress
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from atomic_io import atomic_write_json, console, export_inputs, sha256_file
from corpus_scan import find_replays


def _cancel_message(message):
    # Even a closed stderr must not turn Ctrl+C into a retry in watch mode.
    with suppress(OSError, ValueError):
        console(message, file=sys.stderr)


def run_child(command, cancel):
    # The parent receives Ctrl+C. The export checks a private marker and
    # unwinds its own writers before the staging directory is removed.
    options = ({"creationflags": subprocess.CREATE_NEW_PROCESS_GROUP}
               if os.name == "nt" else {"start_new_session": True})
    with subprocess.Popen(command, **options) as child:
        try:
            return child.wait()
        except KeyboardInterrupt:
            try:
                cancel.touch()
            except OSError as exc:
                _cancel_message(f"Cannot signal cancellation: {exc}")
                try:
                    child.terminate()
                except OSError as error:
                    _cancel_message(f"Cannot terminate export: {error}")
            else:
                _cancel_message("Cancelling after the current chunk...")
            try:
                child.wait()
            except OSError as exc:
                _cancel_message(f"Cannot wait for export: {exc}")
            raise


def export_one(source, root, exe, binary_hash, checkpoints, serial):
    digest = sha256_file(source)
    receipt = dict(replay=digest, executable=binary_hash, checkpoints=checkpoints)
    key = f"{digest}-{binary_hash[:16]}-{'full' if checkpoints else 'main'}"
    target = root / key
    if target.exists() or target.is_symlink():
        saved = target / "receipt.json"
        if target.is_symlink() or not saved.is_file():
            raise ValueError(f"unrecognized output: {target}")
        record = json.loads(saved.read_text(encoding="utf-8"))
        if (not isinstance(record, dict) or record.get("inputs") != receipt
                or record.get("tables") != table_hashes(target / "export", checkpoints)):
            raise ValueError(f"output changed, use a fresh directory: {target}")
        return "unchanged"
    with tempfile.TemporaryDirectory(dir=root, prefix=".working-") as tmp:
        stage = Path(tmp) / "result"
        stage.mkdir()
        cancel = Path(tmp) / "cancel"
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
        if os.path.lexists(target):
            raise ValueError("output appeared during export")
        stage.rename(target)
    return "exported"


def table_hashes(directory, checkpoints):
    return {p.name: sha256_file(p) for p in export_inputs(directory)
            if checkpoints or not p.name.startswith("checkpoint_")}


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", type=Path, required=True)
    parser.add_argument("--corpus", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--checkpoints", action="store_true")
    parser.add_argument("--low-resource", action="store_true")
    parser.add_argument("--watch", type=int, metavar="SECONDS", help="rescan after each interval (minimum 5)")
    args = parser.parse_args(argv)
    if not args.exe.is_file() or not args.corpus.is_dir() or (args.watch is not None and args.watch < 5):
        parser.error("provide an executable, a replay directory and a valid polling interval")
    root, exe = args.out.resolve(), args.exe.resolve()
    if root.is_relative_to(args.corpus.resolve()):
        parser.error("choose an output outside the replay folder")
    root.mkdir(parents=True, exist_ok=True)
    previous, done = {}, {}
    try:
        while True:
            failures = 0
            binary_hash = sha256_file(exe)
            seen = {}
            for source in sorted(find_replays(args.corpus, False)):
                try:
                    stat = source.stat()
                    stamp = (stat.st_size, stat.st_mtime_ns, binary_hash)
                    seen[source] = stamp
                    # Poll twice before opening a newly arrived or growing file.
                    if args.watch and (previous.get(source) != stamp or done.get(source) == stamp):
                        continue
                    result = export_one(source, root, exe, binary_hash, args.checkpoints, args.low_resource)
                    done[source] = stamp
                    console(f"{result} {source.name}", flush=True)
                except (OSError, ValueError) as exc:
                    failures += 1
                    console(f"FAILED {source.name}: {exc}", file=sys.stderr)
            if not args.watch:
                return int(bool(failures))
            previous = seen
            done = {p: stamp for p, stamp in done.items() if p in seen}
            time.sleep(args.watch)
    except KeyboardInterrupt:
        return 130


if __name__ == "__main__":
    raise SystemExit(main())
