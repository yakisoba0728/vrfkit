"""Package routes for structured views and complete match reports."""
from __future__ import annotations

import sys
from concurrent.futures import CancelledError
from pathlib import Path

from ..extract._views import ALL_VIEWS, OPTIONS


def add_paths(parser, *, optional_output=False, view=False):
    """Accept a positional source, plus the original export and output spellings."""
    if view:
        parser.add_argument("inputs", nargs="*", metavar="VIEW_OR_EXPORT",
                            help="VIEW EXPORT, or EXPORT when using --view")
        parser.add_argument("--view", metavar="NAME")
        parser.add_argument("--export", "--export-dir", dest="root", type=Path)
    else:
        source = parser.add_mutually_exclusive_group(required=True)
        source.add_argument("source", nargs="?", type=Path, metavar="EXPORT")
        source.add_argument("--export", "--export-dir", dest="root", type=Path)
    parser.add_argument("-o", "--out", "--output", "--out-dir", type=Path, required=not optional_output)


def execute(operation, *args, **kwargs):
    """Keep private paths, raw field values and replay identifiers out of CLI diagnostics."""
    from ..parquet._io import arrow_errors

    try:
        with arrow_errors():
            return operation(*args, **kwargs)
    except CancelledError:
        message = "report cancelled"
    except ImportError:
        message = "this operation requires the parquet extra"
    except (OSError, ValueError, TypeError, LookupError, ArithmeticError, AttributeError, EOFError, RecursionError):
        message = "input or output check failed"
    print("vrfkit-tools: " + message, file=sys.stderr)
    return None


def _view(args):
    from ..extract import write_view

    parts = iter(args.inputs)
    name = args.view if args.view is not None else next(parts, "")
    name = name.replace("-", "_")
    source = args.root if args.root is not None else next(parts, None)
    options = {key: True for key in OPTIONS if getattr(args, key)}
    if (name not in ALL_VIEWS or not source or next(parts, None) is not None
            or any(name not in OPTIONS[key] for key in options)
            or args.tracks is not None and name != "active_effects"):
        print("vrfkit-tools: expected one view, one export and compatible options", file=sys.stderr)
        return 2
    result = execute(write_view, source, view=name, out=args.out, tracks=args.tracks, **options)
    return int(result is None or bool(result.problems))


def _report(args):
    from ..extract import match_report

    result = execute(match_report, args.source or args.root, out=args.out, cancel_file=args.cancel_file)
    return int(result is None or bool(result.problems))


def register(subparsers):
    views = ", ".join(sorted(ALL_VIEWS))
    view = subparsers.add_parser("extract", help="Write one structured export view.", epilog="Views include " + views + ".")
    add_paths(view, view=True)
    view.add_argument("--tracks", type=Path, help="Additional active effects track table.")
    for key, names in OPTIONS.items():
        view.add_argument("--" + key.replace("_", "-"), action="store_true",
                          help="Available for " + ", ".join(sorted(names)) + ".")
    view.set_defaults(func=_view)
    report = subparsers.add_parser("match-report", help="Write match tables and their evidence receipt.")
    add_paths(report)
    report.add_argument("--cancel-file", type=Path, help="Stop if this file exists before publication.")
    report.set_defaults(func=_report)
