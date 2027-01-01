"""Arguments for analytics. Readers and renderers are loaded after argument parsing."""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

from ..core import atomic_io as io
from ..core.errors import UsageError
from ..core.json_io import dumps, strict_json_loads


class _Once(argparse.Action):
    def __call__(self, parser, namespace, values, option_string=None):
        if getattr(namespace, self.dest) is not None:
            raise UsageError
        setattr(namespace, self.dest, values)


class _Source(argparse.Action):
    def __call__(self, parser, namespace, values, option_string=None):
        if namespace.sources is None:
            namespace.sources = []
        namespace.sources.append((self.const, values))


def _sources(command: argparse.ArgumentParser, *, mixed: bool) -> None:
    group = command if mixed else command.add_mutually_exclusive_group(required=True)
    for flag, kind, label in (("--gameplay-json", "gameplay", "FILE"), ("--match-report", "report", "DIR")):
        options = {"action": _Source, "const": kind, "dest": "sources"} if mixed else {"action": "append"}
        group.add_argument(flag, type=Path, metavar=label, **options)


def register(subparsers) -> None:
    def add(name, summary, handler):
        command = subparsers.add_parser(name, help=summary, description=summary)
        command.set_defaults(func=handler)
        return command

    cmd = add("aggregate", "Pool exact evidence by build and role.", _aggregate)
    _sources(cmd, mixed=False)
    cmd.add_argument("--team", action="append", default=[], metavar="N=Blue|N=Red")
    cmd.add_argument("--role", choices=("attack", "defense", "both"), action=_Once)
    cmd.add_argument("--metrics", action=_Once, help="Comma-separated win,plant,post_plant,retake,half.")
    cmd.add_argument("--format", choices=("aggregate", "compare"), action=_Once)
    cmd.add_argument("--duplicates", choices=("collapse", "error"), action=_Once)
    cmd.add_argument("--output", type=Path, required=True, action=_Once, help="New local file.")

    cmd = add("tactical", "Measure tactical outcomes with explicit denominators.", _tactical)
    _sources(cmd, mixed=True)
    cmd.add_argument("--format", choices=("json", "markdown", "both"), default="json")
    cmd.add_argument("--output", required=True, type=Path)

    cmd = add("card", "Render an anonymous match summary.", _card)
    cmd.add_argument("source", nargs="?", help="Gameplay JSON, match report directory or - for stdin.")
    cmd.add_argument("--input", help="Alternative to the positional input.")
    cmd.add_argument("--format", choices=("markdown", "html", "ansi", "json", "dossier", "mechanics", "sensitivity"),
                     default="markdown", help="Dossier, mechanics and sensitivity accept a raw export or match report.")
    cmd.add_argument("--lang", choices=("en", "ko"), default="en")
    cmd.add_argument("--output", type=Path)

    cmd = add("export-formats", "Write equivalent CSV, NDJSON or SQLite tables.", _export)
    _sources(cmd, mixed=False)
    cmd.add_argument("--format", required=True, choices=("csv", "ndjson", "sqlite"))
    cmd.add_argument("--output", type=Path, required=True)

    cmd = add("diff", "Compare two gameplay documents, viewer bundles or reports.", _diff)
    cmd.add_argument("baseline", type=Path)
    cmd.add_argument("candidate", type=Path)
    cmd.add_argument("--kind", choices=("gameplay", "vrfview", "match-report"))
    cmd.add_argument("--format", choices=("text", "markdown", "json"), default="text")
    cmd.add_argument("--pos-tol-cm", type=float, default=0.0)
    cmd.add_argument("--time-tol-ms", type=float, default=0.0)
    cmd.add_argument("--output", type=Path)

    cmd = add("map", "Bin observed locations and render anonymous spatial layers.", _map)
    cmd.add_argument("inputs", nargs="+", type=Path)
    cmd.add_argument("--bin-cm", type=float, default=200.0)
    cmd.add_argument("--top-k", type=int, default=5)
    cmd.add_argument("--side", choices=("attack", "defense"))
    cmd.add_argument("--round-phase", choices=("buy", "live", "post", "pre-plant", "post-plant"))
    cmd.add_argument("--map", dest="map_name", help="Declare a common level for unnamed inputs.")
    cmd.add_argument("--format", choices=("json", "svg", "both"), default="json")
    cmd.add_argument("--output", type=Path)

    cmd = add("session", "Publish anonymous cards, tactical tables and session comparisons.", _session)
    _sources(cmd, mixed=True)
    cmd.add_argument("inputs", type=Path, nargs="*")
    cmd.add_argument("--baseline", type=Path, action="append", default=[])
    cmd.add_argument("--economy", type=Path, action="append")
    cmd.add_argument("--map", action="append")
    cmd.add_argument("--output", "-o", type=Path, required=True)
    cmd.add_argument("--lang", choices=("en", "ko"), default="en")
    cmd.add_argument("--csv", action="store_true")
    cmd.add_argument("--ndjson", action="store_true")


def _aggregate(args):
    from ..analytics import aggregate_matches

    aggregate_matches(
        args.gameplay_json or args.match_report,
        profile="gameplay" if args.gameplay_json else "report",
        output=args.output,
        teams=args.team,
        role=args.role or "both",
        metrics=None if args.metrics is None else args.metrics.split(","),
        format=args.format or "aggregate",
        duplicates=args.duplicates or "collapse",
    )


def _publish(text, output, protected):
    if output is None:
        sys.stdout.write(io.display_text(text))
    else:
        io.refuse_input_path(output, protected)
        io.atomic_write_text(output, text)


def _render(args, report, renderer, suffix, inputs):
    if args.format == "both":
        if args.output is None:
            raise UsageError
        stem = args.output
        if stem.suffix.lower() in (".json", suffix):
            stem = stem.with_suffix("")
        left, right = (Path(str(stem) + extension) for extension in (".json", suffix))
        for path in (left, right):
            io.refuse_input_path(path, inputs)
        io.write_pair(left, right, text=dumps(report, sort_keys=False), other_text=renderer(report))
    else:
        text = dumps(report, sort_keys=False) if args.format == "json" else renderer(report)
        _publish(text, args.output, inputs)


def _tactical(args):
    from ..analytics import load_match, tactical_metrics
    from ..analytics.tactical import document, markdown

    if not args.sources:
        raise UsageError
    report = document([tactical_metrics(load_match(p, profile=k, purpose="tactical")) for k, p in args.sources])
    _render(args, report, markdown, ".md", [p for _, p in args.sources])


def _card(args):
    from ..analytics import load_match, render_card, summary_card

    if (args.source is None) == (args.input is None):
        raise UsageError
    source = args.source or args.input
    if args.format in ("dossier", "mechanics", "sensitivity"):
        from ..analytics import analyze_match
        from ..report.html_report import html_report

        data = strict_json_loads(sys.stdin.read()) if source == "-" else Path(source)
        text = html_report(data) if args.format == "dossier" else dumps(analyze_match(data, mode=args.format))
        _publish(text, args.output, [] if source == "-" else [data])
        return
    if source == "-":
        match = load_match(strict_json_loads(sys.stdin.read()), purpose="card")
    else:
        match = load_match(source, purpose="card")
    card = summary_card(match, lang=args.lang)
    text = render_card(card, format=args.format)
    _publish(text, args.output, match.protected)


def _export(args):
    from ..analytics import export_tables

    export_tables(
        args.gameplay_json or args.match_report,
        profile="gameplay" if args.gameplay_json else "report",
        format=args.format,
        output=args.output,
    )


def _diff(args):
    from ..analytics import replay_diff
    from ..analytics.diff import render

    result = replay_diff(
        args.baseline,
        args.candidate,
        kind=args.kind,
        pos_tol_cm=args.pos_tol_cm,
        time_tol_ms=args.time_tol_ms,
    )
    _publish(render(result, format=args.format), args.output, [args.baseline, args.candidate])
    return int(not result["equivalent"])


def _map(args):
    from ..analytics import map_analytics, render_svg

    report = map_analytics(
        args.inputs,
        bin_cm=args.bin_cm,
        top_k=args.top_k,
        side=args.side,
        round_phase=args.round_phase,
        map_name=args.map_name,
    )
    _render(args, report, render_svg, ".svg", args.inputs)


def _session(args):
    from ..analytics import publish_session

    if bool(args.sources) == bool(args.inputs):
        raise UsageError
    sources = args.sources or [(None, p) for p in args.inputs]
    publish_session(
        [p for _, p in sources],
        profiles=[k for k, _ in sources],
        output=args.output,
        baseline=args.baseline,
        economy=args.economy,
        maps=args.map,
        lang=args.lang,
        csv=args.csv,
        ndjson=args.ndjson,
    )
