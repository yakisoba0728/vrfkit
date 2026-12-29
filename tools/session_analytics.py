"""Build a private, anonymous coaching pack from one or more local matches.

Supply gameplay --json files, compact match.json files or match_report.py
directories in session order. Directories check receipt hashes and include
contacts, lineups and trades. A standalone summary omits that evidence.
Alternatively repeat --gameplay-json and --match-report in order.

The output must be new or empty. The whole pack is staged beside it, then
published by one rename. Player slots restart with each input. No filenames,
source digests, account identifiers or cross-match identity joins are published.

Repeat --economy once per input (use - for no external source). Accept
extract_economy.py JSON with round_snapshots, a JSON array or NDJSON.
Only complete five-player starting snapshots feed team credit/equipment
trends. Buy tiers also require explicit pistol_round. End values stay in
the tables. Use --map once per input to declare known levels (or unknown).
Unnamed levels are kept separate. Only located observations produce SVGs.

Without --baseline, multiple inputs compare adjacent matches. Repeat
--baseline to compare a prior group of inputs against the entire session.
A previous pack directory is also a valid baseline. Diff rates pool measured
denominators across all participants and teams.
"""
from __future__ import annotations

import argparse
from collections import defaultdict
from contextlib import closing, redirect_stderr
import csv
import io
import json
import os
from pathlib import Path
import sqlite3
import sys

if __package__:
    from . import atomic_io, export_formats, map_analytics, match_summary_card, replay_diff, tactical_metrics
else:
    import atomic_io
    import export_formats
    import map_analytics
    import match_summary_card
    import replay_diff
    import tactical_metrics


def require(condition):
    if not condition:
        raise ValueError("Invalid session input or destination")


def read_match(path, profile=None):
    if atomic_io.is_dir(path):
        require(profile != "gameplay")
        doc = tactical_metrics.read_report(path)
        for name in ("economy", "plants"):
            rows = list(export_formats.report_rows(path, doc, name))
            if rows:
                doc[name] = rows
        return doc, True

    doc = export_formats.document(path)
    require("format" not in doc and doc["schema_version"] == 1)
    players = export_formats.objects(doc["players"])
    report = ("confirmed_played_rounds" in doc or "awarded_unplayed" in doc
              or any("player_state_net_guid" in p for p in players))
    require(profile is None or (profile == "report") == report)
    if report:
        require("deaths" not in doc and "kill_data" not in doc)
        for name in ("contacts", "trades"):
            if name in doc:
                size = len(export_formats.objects(doc[name]))
                require(size == doc.get("counts", {}).get(name, size))
    return doc, report


def read_economy(path, doc):
    require(atomic_io.is_file(path))
    if path.suffix.lower() in (".ndjson", ".jsonl"):
        return list(atomic_io.iter_json_objects(path))
    data = atomic_io.strict_json_loads(path.read_bytes())
    if isinstance(data, dict):
        require(type(data.get("schema_version", 1)) is int and data.get("schema_version", 1) == 1)
        if "build" in data and "replay_build" in doc:
            require(data["build"] == doc["replay_build"])
        data = data["round_snapshots"]
    return export_formats.objects(data)


def enrich(doc, report, source):
    if doc.get("economy") is None:
        doc.pop("economy", None)
    if source is not None:
        require("economy" not in doc)
        doc["economy"] = read_economy(source, doc)
    key = "player_state_net_guid" if report else "actor_net_guid"
    roster = {p[key]: p.get("team") for p in doc["players"]}
    grouped = defaultdict(dict)
    for row in export_formats.objects(doc.get("economy", [])):
        n = export_formats.number(row.get("round_number"))
        player = export_formats.number(row.get("player_state_net_guid"))
        if n is not None and player is not None:
            require(player not in grouped[n])
            grouped[n][player] = row
    for r in doc["rounds"]:
        records = grouped.get(r.get("round_number"))
        if records:
            require(r.get("starting_economy") is None)
            r["starting_economy"] = list(records.values())
        elif r.get("starting_economy") is not None:
            records = tactical_metrics.indexed(r["starting_economy"], "player_state_net_guid")
            for row in records.values():
                doc.setdefault("economy", []).append(dict(row, round_number=r["round_number"]))
        if not records:
            continue
        for team in tactical_metrics.TEAMS:
            members = [p for p in roster if roster[p] == team]
            if len(members) != 5 or not all(p in records for p in members):
                continue
            for metric, column in (("credits", "start_money"), ("equipment", "start_loadout_value")):
                values = [records[p].get(column) for p in members]
                if all(map(tactical_metrics.uint, values)):
                    if r.get(metric) is None:
                        r[metric] = {}
                    r[metric].setdefault(team, sum(values))


def metrics(doc, report):
    return tactical_metrics.report_metrics(doc) if report else tactical_metrics.gameplay(doc)


def totals(matches):
    result = {"matches": len(matches)}
    for field in ("eligible", "unknown", "excluded"):
        result["rounds_" + field] = sum(m["rounds"][field] for m in matches)
    for key in ("kast", "adr", "hs", "fatal_hs", "multi_kills"):
        samples = [player[key] for m in matches for player in m["players"]]
        observed = sum(s["observed"] for s in samples)
        eligible = sum(s["eligible"] for s in samples)
        result[key + "_eligible"] = eligible
        if key == "adr":
            result[key] = round(observed / eligible, 2) if eligible else None
        else:
            result[key + "_pct"] = tactical_metrics.percent(observed, eligible)
    teams = [team for match in matches for team in match["teams"]]
    for side in ("attack", "defense"):
        samples = [t["sides"][side] for t in teams]
        rounds = sum(s["eligible"] for s in samples)
        result[side + "_rounds"] = rounds
        result[side + "_win_pct"] = tactical_metrics.percent(sum(s["observed"] for s in samples), rounds)
    for phase in ("post_plant", "retake"):
        samples = [site[phase] for team in teams for site in team["sites"].values()]
        rounds = sum(s["eligible"] for s in samples)
        result[phase + "_rounds"] = rounds
        result[phase + "_win_pct"] = tactical_metrics.percent(sum(s["observed"] for s in samples), rounds)
    return result


def comparison(before, after):
    left, right = totals(before), totals(after)
    diff = replay_diff.Diff(0, 0)
    diff.fields("", left, right, left)
    return {"baseline": left, "candidate": right, "differences": diff.changes,
            "equivalent": not diff.changes}


def prior_matches(path):
    """Reuse only the numeric projections from an anonymous pack."""
    if atomic_io.is_dir(path) and atomic_io.path_lexists(path / "manifest.json"):
        manifest = export_formats.document(path / "manifest.json")
        require(manifest["schema"] == "vrfkit.session_analytics" and manifest["anonymous"] is True)
        tactical = export_formats.document(path / "tactical_metrics.json")
        require(tactical["schema"] == "vrfkit.tactical_metrics")
        matches = export_formats.objects(tactical["matches"])
        require(matches and len(matches) == export_formats.number(manifest["matches"]))
        return matches
    return [metrics(*read_match(path))]


def compare(matches, baseline):
    if baseline:
        earlier = [match for path in baseline for match in prior_matches(path)]
        mode, pairs = "sessions", [comparison(earlier, matches)]
    else:
        mode = "adjacent"
        pairs = [dict(comparison([a], [b]), baseline_match=i, candidate_match=i + 1)
                 for i, (a, b) in enumerate(zip(matches, matches[1:]), 1)]
    return {"schema": "vrfkit.session_diff", "schema_version": 1, "mode": mode, "comparisons": pairs}


def group_spatial(groups, doc, report, declared, index):
    level = map_analytics.level_name(doc.get("map"))
    if declared and declared != "unknown":
        require(level in (None, declared.casefold()))
        level = declared.casefold()
    spatial = map_analytics.spatial_input(doc, report)
    if spatial:
        known = next((n for n in map_analytics.LEVELS if n.casefold() == level), None)
        groups[known or f"unknown_{index}"].append(spatial)


def write_heatmaps(stage, groups):
    count = 0
    for name, documents in groups.items():
        level = name if name in map_analytics.LEVELS else None
        report = map_analytics.analyze(documents, map_name=level)
        if any(layer["located"] for layer in report["layers"].values()):
            (stage / f"heatmap_{name}.svg").write_text(map_analytics.render_svg(report), encoding="utf-8")
            count += 1
    return count


def write_json(stage, name, data):
    # Stream large sessions without materializing a second copy of the report.
    with (stage / name).open("w", encoding="utf-8", newline="\n") as stream:
        json.dump(data, stream, allow_nan=False, indent=2)
        stream.write("\n")


def build(stage, args):
    matches, groups = [], defaultdict(list)
    count = len(args.sources)
    with (closing(sqlite3.connect(stage / "export.sqlite")) as db,
          (stage / "summary_card.md").open("w", encoding="utf-8") as md,
          (stage / "summary_card.html").open("w", encoding="utf-8") as html):
        db.executescript(export_formats.SCHEMA)
        with db:
            for i, (profile, path) in enumerate(args.sources, 1):
                doc, report = read_match(path, profile)
                enrich(doc, report, args.economy[i - 1])
                matches.append(metrics(doc, report))
                export_formats.insert_document(db, i, doc, report)
                group_spatial(groups, doc, report, args.map[i - 1], i)
                card = match_summary_card.build_card(doc, args.lang)
                if count > 1:
                    card["title"] += f" ({i}/{count})"
                md.write(match_summary_card.render(card) + "\n")
                html.write(match_summary_card.render(card, "html", first=i == 1, last=i == count))
        require(db.execute("PRAGMA foreign_key_check").fetchone() is None)
        economy_rows = db.execute("SELECT count(*) FROM economy").fetchone()[0]
        for fmt in ("csv", "ndjson"):
            if getattr(args, fmt):
                (stage / fmt).mkdir()
                export_formats.write_tables(db, stage / fmt, fmt)
    tactical = tactical_metrics.document(matches)
    write_json(stage, "tactical_metrics.json", tactical)
    (stage / "tactical_metrics.md").write_text(tactical_metrics.markdown(tactical), encoding="utf-8")
    heatmaps = write_heatmaps(stage, groups)
    diff = bool(args.baseline or count > 1)
    if diff:
        write_json(stage, "diff.json", compare(matches, args.baseline))
    write_json(stage, "manifest.json", {
        "schema": "vrfkit.session_analytics", "schema_version": 1, "language": args.lang,
        "matches": count, "profiles": [m["source"] for m in matches],
        "economy_rows": economy_rows, "heatmaps": heatmaps, "comparison": diff,
        "csv": args.csv, "ndjson": args.ndjson, "anonymous": True,
    })


def publish(args):
    out = atomic_io.output_entry(args.output)
    protected = [p for _, p in args.sources] + args.baseline + [p for p in args.economy if p]
    atomic_io.refuse_input_path(out, protected)

    def check():
        require(not atomic_io.is_link(out))
        require(not atomic_io.path_lexists(out) or (atomic_io.is_dir(out) and not any(out.iterdir())))

    check()
    out.parent.mkdir(parents=True, exist_ok=True)
    with atomic_io.staging_directory(out.parent) as private:
        stage = private / "session"
        stage.mkdir(mode=0o700)
        build(stage, args)
        check()
        os.replace(stage, out)


class Parser(argparse.ArgumentParser):
    def error(self, message):
        self.exit(2, "Invalid session arguments. Use --help for usage.\n")


def main(argv=None):
    parser = Parser(prog="session_analytics.py", description=__doc__, allow_abbrev=False,
                    formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("inputs", type=Path, nargs="*", metavar="INPUT")
    for option, kind in (("--gameplay-json", "gameplay"), ("--match-report", "report")):
        parser.add_argument(option, dest="sources", action=tactical_metrics.Input, const=kind,
                            type=Path, metavar="INPUT")
    parser.add_argument("--baseline", type=Path, action="append", default=[], metavar="INPUT")
    parser.add_argument("--economy", action="append", type=Path, metavar="FILE")
    parser.add_argument("--map", action="append", choices=(*map_analytics.LEVELS, "unknown"))
    parser.add_argument("--output", "-o", type=Path, required=True, metavar="DIR")
    parser.add_argument("--lang", choices=("en", "ko"), default="en")
    parser.add_argument("--csv", action="store_true")
    parser.add_argument("--ndjson", action="store_true")
    args = parser.parse_args(argv)
    if bool(args.inputs) == bool(args.sources):
        parser.error("choose positional inputs or profile options")
    args.sources = args.sources or [(None, p) for p in args.inputs]
    count = len(args.sources)
    if any(values and len(values) != count for values in (args.economy, args.map)):
        parser.error("one value per input")
    args.economy = [None if p == Path("-") else p for p in args.economy or [None] * count]
    args.map = args.map or [None] * count
    try:
        # Staging cleanup diagnostics can include filesystem paths.
        with redirect_stderr(io.StringIO()):
            publish(args)
    except (OSError, ValueError, TypeError, AttributeError, LookupError, OverflowError, RuntimeError,
            sqlite3.Error, csv.Error):
        atomic_io.best_effort_stderr("Cannot read session or publish coaching pack.")
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
