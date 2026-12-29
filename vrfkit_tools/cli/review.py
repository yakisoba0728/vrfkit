"""Review contract command. Output is restricted to fixed diagnostics and counts."""

from __future__ import annotations

import sys
from pathlib import Path

from ..core.errors import UsageError
from ..core.json_io import dumps


def register(subparsers) -> None:
    cmd = subparsers.add_parser("review", help="Validate Review v1 or inspect quarantined families.")
    cmd.add_argument("input", type=Path)
    cmd.add_argument("--profile", choices=("AUTO", "V1_16", "V1_20_BRIDGE"), default="AUTO")
    cmd.add_argument("--require-review", action="store_true")
    cmd.add_argument("--inspect", action="store_true")
    cmd.add_argument("--core", type=Path, help="The same enriched export packed without review.")
    cmd.add_argument("--main-only", type=Path, help="Review from an independent main-only export.")
    cmd.add_argument("--check-exports", type=Path, metavar="MAIN_EXPORT")
    cmd.add_argument(
        "--tools",
        "--tools-dir",
        dest="tools_dir",
        type=Path,
        metavar="DIR",
        help="Trusted bridge adapters for --check-exports.",
    )
    cmd.add_argument("--round-trip", action="store_true")
    cmd.add_argument("--gameplay-text", action="store_true")
    cmd.set_defaults(func=_run)


def _run(args):
    from .. import review

    if (
        args.tools_dir
        and not args.check_exports
        or bool(args.core) != bool(args.main_only)
        or sum(map(bool, (args.check_exports, args.core, args.inspect, args.gameplay_text))) > 1
        or (args.inspect or args.gameplay_text)
        and (args.require_review or args.round_trip)
    ):
        raise UsageError
    try:
        if args.check_exports:
            result = review.check_exports(
                args.input,
                args.check_exports,
                check_round_trip=args.round_trip,
                tools_dir=args.tools_dir,
                profile=args.profile,
            )
        else:
            bundle = review.load_bundle(args.input)
            if args.gameplay_text:
                sys.stdout.write(dumps(review.project_gameplay_text(dict(bundle)), indent=None))
                return 0
            if args.core:
                result = review.check_producer(
                    bundle,
                    review.load_bundle(args.core),
                    review.load_bundle(args.main_only),
                    profile=args.profile,
                )
            else:
                result = review.validate_review(
                    bundle, profile=args.profile, inspect=args.inspect, require_review=args.require_review
                )
            if args.round_trip:
                review.round_trip(bundle, profile=args.profile)
    except review.Invalid as exc:
        print(f"Review check failed ({exc.reason}).", file=sys.stderr)
        return 1
    sys.stdout.write(
        dumps(
            {
                "review": result.review is not None,
                "records": result.records,
                "samples": result.samples,
                "warnings": [{"family": family, "reason": reason} for family, reason in result.warnings],
            },
            indent=None,
        )
    )
    return 0
