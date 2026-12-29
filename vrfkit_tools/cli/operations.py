"""Adapters for batch processing, patch comparisons and manual mode intake."""

from __future__ import annotations

import sys
from pathlib import Path

from ..core import atomic_io as io
from ..core.errors import InputOutputError, UsageError
from ..core.json_io import dumps


def register(subparsers) -> None:
    batch = subparsers.add_parser("export-replays", help="Batch native exports and verify receipts.")
    for name in ("exe", "corpus", "out"):
        batch.add_argument("--" + name, type=Path, required=True)
    batch.add_argument("--checkpoints", action="store_true")
    batch.add_argument("--low-resource", action="store_true")
    batch.add_argument(
        "--watch", type=int, metavar="SECONDS", help="Rescan at intervals of at least 5 seconds."
    )
    batch.set_defaults(func=_export)

    patch = subparsers.add_parser("patch", help="Compare builds without enabling a route.")
    commands = patch.add_subparsers(dest="action", required=True)
    onboard = commands.add_parser("onboard", help="Compare two snapshots, exports or replays.")
    onboard.add_argument("--baseline", type=Path, required=True)
    onboard.add_argument("--target", type=Path, required=True)
    drift = commands.add_parser("drift", help="Build a regional drift matrix.")
    drift.add_argument("inputs", type=Path, nargs="+")
    drift.add_argument("--jobs", type=int, choices=range(1, 5), default=1)
    drift.add_argument("--progress", action="store_true")
    drift.add_argument("--require-historical", action="store_true")
    for command in (onboard, drift):
        command.add_argument("--vrfkit", type=Path, help="Native executable for replay inputs.")
        command.add_argument("--format", choices=("json", "markdown", "both"), default="json")
        command.add_argument("--out", type=Path)
        command.set_defaults(func=_patch)

    mode = subparsers.add_parser("mode", help="Inspect evidence and verify manual mode proposals.")
    commands = mode.add_subparsers(dest="action", required=True)
    inspect = commands.add_parser("inspect", help="Check a native export.")
    inspect.add_argument("export", type=Path)
    inspect.add_argument("--expect", choices=("Bomb", "Swiftplay"))
    inspect.add_argument("--require-checkpoints", action="store_true")
    verify = commands.add_parser("verify", help="Compare discovery, holdout and control traces.")
    verify.add_argument("dossier", type=Path)
    mode.set_defaults(func=_mode)


def _export(args):
    from ..ops import BatchOptions, BatchResult, export_replays

    def item(index: int, status: str) -> None:
        label = {"exported": "exported", "skipped": "unchanged", "failed": "FAILED"}[status]
        print(
            f"{label} replay-{index:04d}", file=sys.stderr if status == "failed" else sys.stdout, flush=True
        )

    def progress(result: BatchResult) -> None:
        scope = result.scope
        excluded = "?" if scope.excluded is None else str(scope.excluded)
        linked = "?" if scope.linked_dirs is None else str(scope.linked_dirs)
        print(
            f"Top-level replays {scope.files} / excluded in subdirectories {excluded} / linked directories {linked}"
        )
        print(f"exported {result.exported} / unchanged {result.skipped} / failed {result.failed}", flush=True)
        if result.failed and not scope.files:
            print("A batch scan failed.", file=sys.stderr)

    options = BatchOptions(
        checkpoints=args.checkpoints, low_resource=args.low_resource, watch_seconds=args.watch
    )
    try:
        result = export_replays(
            args.corpus,
            executable=args.exe,
            output_dir=args.out,
            options=options,
            progress=progress,
            item=item,
        )
    except InputOutputError:
        print("Batch export failed.", file=sys.stderr)
        return 1
    if not result.scope.files and not result.cancelled:
        print("No top-level replay files were found.", file=sys.stderr)
    return result.status


def _patch(args):
    from ..ops import patch
    from .patch import drift_markdown, markdown

    if args.format == "both" and not args.out:
        raise UsageError
    if args.action == "onboard":
        inputs = [args.baseline, args.target]
        snapshot = patch.compare_patch(*inputs, executable=args.vrfkit)
        text = markdown(snapshot) if args.format != "json" else ""
        data = dumps(snapshot) if args.format != "markdown" else ""
    else:
        inputs = patch.sources(args.inputs)

        def progress(count, builds):
            if count == len(inputs) or count % 25 == 0:
                print(f"{count}/{len(inputs)} inputs, {len(builds)} builds", file=sys.stderr)

        report = patch.patch_drift_matrix(
            inputs,
            jobs=args.jobs,
            executable=args.vrfkit,
            require_historical=args.require_historical,
            progress=progress if args.progress else None,
        )
        text = drift_markdown(report) if args.format != "json" else ""
        data = dumps(report) if args.format != "markdown" else ""
    if args.out is None:
        sys.stdout.write(io.display_text(data or text))
        return
    protected = [args.vrfkit] if args.vrfkit else []
    for source in inputs:
        protected.extend(io.protected_tables(source) if io.is_dir(source) else [source])
    if args.format == "both":
        left, right = (Path(str(args.out) + ext) for ext in (".json", ".md"))
        for target in (left, right):
            io.refuse_input_path(target, protected)
        io.write_pair(left, right, text=data, other_text=text)
    else:
        io.refuse_input_path(args.out, protected)
        io.atomic_write_text(args.out, data or text)


def _mode(args):
    from ..ops import mode

    report: mode.ModeReport | mode.ModeVerdict
    try:
        if args.action == "inspect":
            report = mode.inspect_mode(
                args.export, expected=args.expect, require_checkpoints=args.require_checkpoints
            )
        else:
            report = mode.verify_mode(args.dossier)
    except mode.Refusal as exc:
        sys.stderr.write(
            dumps(
                {
                    "status": "refused",
                    "reason": exc.reason,
                    "unknown_codes": exc.codes,
                    "profile_enabled": False,
                },
                indent=None,
            )
        )
        return 1
    sys.stdout.write(dumps(report, indent=None))
    return 0
