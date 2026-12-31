"""Command routing. Siblings implement register(subparsers) and set_defaults(func=handler)."""

from __future__ import annotations

import argparse
import sys
from collections.abc import Sequence
from importlib import import_module
from typing import NoReturn

from ..core.errors import ToolError, UsageError

__all__ = ["build_parser", "main"]

# The bridge extends audit with a shims subcommand if a sibling already owns audit.
_OPTIONAL = {
    "ops.audit": ("audit",),
    "ops.release": ("release",),
    "ops.smoke": ("smoke",),
    "ops.docs": ("docs",),
    "ops.notices": ("notices",),
    "cli.bridge": ("audit",),
    "cli.extract": ("extract", "match-report"),
    "cli.convert": ("jsonl", "valplay"),
}


class _Parser(argparse.ArgumentParser):
    def __init__(self, *args, **kwargs):
        kwargs.setdefault("allow_abbrev", False)
        super().__init__(*args, **kwargs)

    def error(self, message: str) -> NoReturn:
        # argparse's formatted error often embeds raw arguments.
        raise UsageError from None


def build_parser() -> argparse.ArgumentParser:
    """Construct the full command tree, including every installed hook."""
    return _parser_for(None)


def _parser_for(command: str | None) -> argparse.ArgumentParser:
    parser = _Parser(
        prog="vrfkit-tools", description="Analyze replay evidence and publish anonymous reports."
    )
    routes = parser.add_subparsers(dest="command", required=True, metavar="COMMAND")
    # Top-level help and unknown commands still discover all installed hooks.
    # A known command needs only its owners, in registration order.
    selected = [name for name, commands in _OPTIONAL.items() if command in commands]
    if not selected:
        from . import analytics, operations, review

        for module in (analytics, operations, review):
            module.register(routes)
        if command in routes.choices:
            return parser
    for name in selected or _OPTIONAL:
        full_name = "vrfkit_tools." + name
        try:
            plugin = import_module(full_name)
        except ModuleNotFoundError as error:
            if error.name != full_name:
                raise
            continue
        hook = getattr(plugin, "register", None)
        if hook is not None:
            hook(routes)
    return parser


def main(argv: Sequence[str] | None = None) -> int:
    import csv
    import subprocess

    route = None
    try:
        words = sys.argv[1:] if argv is None else argv
        args = _parser_for(words[0] if words else None).parse_args(words)
        route = args.command
        for name in ("func", "handler", "run", "_handler", "_run", "dispatch"):
            action = getattr(args, name, None)
            if callable(action):
                return int(action(args) or 0)
        raise UsageError
    except SystemExit as error:
        return error.code if isinstance(error.code, int) else 2
    except ToolError as error:
        message, status = error.public_message, error.exit_code
    except (OSError, MemoryError, csv.Error, subprocess.SubprocessError):
        message, status = "local I/O failure or resource limit", 4
    except (ValueError, TypeError, LookupError, AttributeError, ArithmeticError, RecursionError, EOFError):
        message, status = "invalid or inconsistent input", 2
    if route == "diff":
        status = 2
    elif route == "aggregate" and status == 2 and message != UsageError.public_message:
        status = 3
    print(f"vrfkit-tools: {message}", file=sys.stderr)
    return status
