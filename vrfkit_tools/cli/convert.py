"""Package command routes for the two export converters."""
from __future__ import annotations

import argparse

from .extract import add_paths, execute


def _positive(value):
    result = int(value)
    if result < 1:
        raise argparse.ArgumentTypeError("batch size must be positive")
    return result


def _jsonl(args):
    from ..convert import export_jsonl

    result = execute(export_jsonl, args.source or args.root, out=args.out, table=args.table, columns=args.columns,
                     batch_size=args.batch_size)
    if result is None:
        return 1
    print(f"OK: {result['rows']} rows, {result['columns']} columns")
    return 0


def _valplay(args):
    from ..convert import valplay_bundle

    result = execute(valplay_bundle, args.source or args.root, out=args.out, verbose=args.verbose)
    return int(result is None)


def register(subparsers):
    from ..convert.jsonl import DEFAULT_BATCH_SIZE

    lines = subparsers.add_parser("jsonl", help="Write a reversible JSONL stream from a flat Parquet table.")
    add_paths(lines)
    lines.add_argument("--table", default="fields", help="Export table name with or without .parquet.")
    lines.add_argument("--columns", nargs="+", help="Exact column names in output order.")
    lines.add_argument("--batch-size", type=_positive, default=DEFAULT_BATCH_SIZE, metavar="ROWS")
    lines.set_defaults(func=_jsonl)
    bundle = subparsers.add_parser("valplay", help="Create or update a version 2 valplay bundle.")
    add_paths(bundle, optional_output=True)
    bundle.add_argument("-v", "--verbose", action="store_true", help="Show progress counts.")
    bundle.set_defaults(func=_valplay)
