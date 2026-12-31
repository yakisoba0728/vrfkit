"""Stage a complete anonymous session. All roster slots restart for each input."""

from __future__ import annotations

import json
import os
import sqlite3
from collections import defaultdict
from collections.abc import Iterable, Mapping, Sequence
from contextlib import closing
from copy import deepcopy
from dataclasses import KW_ONLY, dataclass, field
from itertools import pairwise
from pathlib import Path
from typing import Any

from ..core import atomic_io as io
from ..core.errors import InputOutputError, InvalidInput, UsageError, require, service
from ..core.json_io import PathArg, read_object
from ..core.privacy import TEAMS, unsigned
from . import spatial, tables, tactical
from .card import render_card, summary_card
from .diff import Diff
from .inputs import (
    Match,
    Profile,
    Source,
    indexed,
    load_match,
    number,
    read_economy,
    rows,
    version,
)
from .models import Artifact, InputKind, SessionManifest, SessionOptions, TacticalMatch


@dataclass(frozen=True, slots=True)
class SessionInput:
    source: Source = field(repr=False)
    _: KW_ONLY
    economy: PathArg | None = field(default=None, repr=False)
    map_name: str | None = field(default=None, repr=False)
    kind: InputKind | str = InputKind.AUTO

    def __post_init__(self) -> None:
        try:
            object.__setattr__(self, "kind", InputKind(self.kind))
            if not isinstance(self.source, (dict, Match)):
                object.__setattr__(self, "source", Path(self.source))
            if self.economy is not None:
                object.__setattr__(self, "economy", Path(self.economy))
        except (TypeError, ValueError):
            raise UsageError from None


def _enriched(match: Match, source: PathArg | None) -> Match:
    # Copy only the branches this join mutates. The caller may reuse a Match.
    doc = dict(match.document, rounds=deepcopy(match.document["rounds"]))
    if doc.get("economy") is None:
        doc.pop("economy", None)
    else:
        doc["economy"] = list(rows(doc["economy"]))
    if source is not None and Path(source) != Path("-"):
        require("economy" not in doc, "multiple economy sources")
        doc["economy"] = read_economy(source, doc)
    grouped: defaultdict[int, dict[int, dict]] = defaultdict(dict)
    for row in doc.get("economy", []):
        n = number(row.get("round_number"))
        p = number(row.get("player_state_net_guid"))
        if n is not None and p is not None:
            require(p not in grouped[n], "duplicate economy snapshot")
            grouped[n][p] = row
    key = "player_state_net_guid" if match.report else "actor_net_guid"
    members = {t: [p[key] for p in doc["players"] if p.get("team") == t] for t in TEAMS}
    for r in doc["rounds"]:
        n = r.get("round_number")
        records = grouped.get(n)
        if records:
            require(r.get("starting_economy") is None, "duplicate starting economy")
            r["starting_economy"] = list(records.values())
        elif r.get("starting_economy") is not None:
            records = indexed(r["starting_economy"], "player_state_net_guid")
            doc.setdefault("economy", []).extend(dict(entry, round_number=n) for entry in records.values())
        if not records:
            continue
        for team, players in members.items():
            if len(players) != 5 or not all(p in records for p in players):
                continue
            for target, column in (("credits", "start_money"), ("equipment", "start_loadout_value")):
                values = [records[p].get(column) for p in players]
                if all(map(unsigned, values)):
                    if r.get(target) is None:
                        r[target] = {}
                    r[target].setdefault(team, sum(v for v in values if v is not None))
    return Match(match.profile, doc, match.protected)


def _totals(matches: Sequence[Mapping[str, Any]]) -> dict:
    def count_value(value: object) -> int:
        if not unsigned(value):
            raise InvalidInput("invalid prior count")
        return value

    def pooled(items):
        eligible = 0

        def observations():
            nonlocal eligible
            for item in items:
                eligible += count_value(item["eligible"])
                value = item["observed"]
                require(type(value) in (float, int) and value >= 0)
                yield value

        # Preserve sum's floating-point rounding for fractional prior ADR.
        observed = sum(observations())
        return observed, eligible

    result: dict[str, float | None] = {"matches": len(matches)}
    for key in ("eligible", "unknown", "excluded"):
        result["rounds_" + key] = sum(count_value(m["rounds"][key]) for m in matches)
    for key in ("kast", "adr", "hs", "fatal_hs", "multi_kills"):
        total, count = pooled(p[key] for m in matches for p in rows(m["players"]))
        result[key + "_eligible"] = count
        if key == "adr":
            result[key] = round(total / count, 2) if count else None
        else:
            result[key + "_pct"] = tactical.percent(total, count)
    teams = [team for match in matches for team in rows(match["teams"])]
    for key in ("attack", "defense", "post_plant", "retake"):
        if key in ("attack", "defense"):
            total, count = pooled(t["sides"][key] for t in teams)
        else:
            total, count = pooled(site[key] for team in teams for site in team["sites"].values())
        result[key + "_rounds"] = count
        result[key + "_win_pct"] = tactical.percent(total, count)
    return result


def _prior(source: PathArg) -> Sequence[Mapping[str, Any]]:
    root = Path(source)
    if io.is_dir(root) and io.path_lexists(root / "manifest.json"):
        header = read_object(root / "manifest.json")
        version(header)
        require(header["schema"] == "vrfkit.session_analytics" and header["anonymous"] is True)
        document = read_object(root / "tactical_metrics.json")
        version(document)
        require(document["schema"] == "vrfkit.tactical_metrics")
        items = rows(document["matches"])
        require(items and len(items) == number(header["matches"]))
        return items
    return [tactical.tactical_metrics(load_match(source))]


def _comparison(matches: list[TacticalMatch], baseline: list[PathArg]) -> dict:
    def compare(a, b):
        left, right = _totals(a), _totals(b)
        diff = Diff()
        diff.fields("", left, right, left)
        return {
            "baseline": left,
            "candidate": right,
            "differences": diff.changes,
            "equivalent": not diff.changes,
        }

    if baseline:
        pairs = [compare([item for path in baseline for item in _prior(path)], matches)]
    else:
        pairs = [
            dict(compare([a], [b]), baseline_match=i, candidate_match=i + 1)
            for i, (a, b) in enumerate(pairwise(matches), 1)
        ]
    return {
        "schema": "vrfkit.session_diff",
        "schema_version": 1,
        "mode": "sessions" if baseline else "adjacent",
        "comparisons": pairs,
    }


def _collect_spatial(groups, match, declared, index):
    level = spatial.level_name(match.document.get("map"))
    if declared not in (None, "unknown"):
        require(level in (None, declared.casefold()), "inconsistent map")
        level = declared.casefold()
    doc = spatial.spatial_input(match.document, match.report)
    if doc:
        name = next((key for key in spatial.LEVELS if key.casefold() == level), f"unknown_{index}")
        groups[name].append(doc)


def _heatmaps(stage, groups):
    written = 0
    for name, documents in groups.items():
        report = spatial.map_analytics(documents, map_name=name if name in spatial.LEVELS else None)
        if any(layer["located"] for layer in report["layers"].values()):
            (stage / f"heatmap_{name}.svg").write_bytes(spatial.render_svg(report).encode())
            written += 1
    return written


def _json(stage, name, document):
    with (stage / name).open("w", encoding="utf-8", newline="\n") as handle:
        json.dump(document, handle, indent=2, allow_nan=False)
        handle.write("\n")


@service
def publish_session(
    source: SessionInput | Source | Iterable[SessionInput | Source],
    *,
    output_dir: PathArg | None = None,
    options: SessionOptions | None = None,
    output: PathArg | None = None,
    lang: str = "en",
    profiles: Sequence[Profile | None] | None = None,
    economy: Sequence[PathArg | None] | None = None,
    maps: Sequence[str | None] | None = None,
    baseline: Iterable[PathArg] = (),
    csv: bool = False,
    ndjson: bool = False,
) -> Artifact[SessionManifest]:
    """Write a new or empty pack and return its anonymous manifest and local output files."""
    if (output_dir is None) == (output is None) or isinstance(baseline, (str, bytes, os.PathLike)):
        raise UsageError
    destination = output_dir if output_dir is not None else output
    if destination is None:
        raise UsageError
    path = io.output_entry(destination)
    raw = [source] if isinstance(source, (SessionInput, Match, str, os.PathLike, dict)) else list(source)
    if not raw:
        raise UsageError
    inputs = [entry.source if isinstance(entry, SessionInput) else entry for entry in raw]
    count = len(inputs)
    if any(isinstance(item, SessionInput) for item in raw):
        if any(value is not None for value in (profiles, economy, maps)):
            raise UsageError
        entries = [item if isinstance(item, SessionInput) else SessionInput(item) for item in raw]
        profiles = [
            None if item.kind == "auto" else "gameplay" if item.kind == "gameplay" else "report"
            for item in entries
        ]
        economy = [entry.economy for entry in entries]
        maps = [entry.map_name for entry in entries]
    if options is not None:
        if (
            type(options) is not SessionOptions
            or lang != "en"
            or csv is not False
            or ndjson is not False
            or baseline
        ):
            raise UsageError
        lang, csv, ndjson, baseline = str(options.language), options.csv, options.ndjson, options.baseline
    if type(csv) is not bool or type(ndjson) is not bool or lang not in ("en", "ko"):
        raise UsageError
    if any(
        opts is not None and (isinstance(opts, (str, bytes)) or len(opts) != count)
        for opts in (profiles, economy, maps)
    ):
        raise UsageError
    if any(name not in (*spatial.LEVELS, "unknown", None) for name in maps or ()):
        raise UsageError
    prior = list(baseline)
    protected = [*prior, *(path for path in economy or () if path is not None and Path(path) != Path("-"))]
    for item in inputs:
        if isinstance(item, Match):
            protected.extend(item.protected)
        elif not isinstance(item, dict):
            protected.append(item)
    try:
        with io.staged_directory(path, protected=protected, allow_empty=True) as stage:
            manifest = _write_pack(stage, inputs, lang, profiles, economy, maps, prior, csv, ndjson)
            paths = tuple(
                path / item.relative_to(stage) for item in sorted(stage.rglob("*")) if item.is_file()
            )
    except sqlite3.IntegrityError:
        raise InvalidInput("inconsistent relational evidence") from None
    except sqlite3.Error:
        raise InputOutputError from None
    return Artifact(manifest, paths)


def _write_pack(stage, inputs, lang, profiles, economy, maps, prior, csv, ndjson) -> SessionManifest:
    matches: list[TacticalMatch] = []
    groups: defaultdict[str, list[dict]] = defaultdict(list)
    count = len(inputs)
    stage.chmod(0o700)
    with (
        closing(sqlite3.connect(stage / "export.sqlite")) as db,
        (stage / "summary_card.md").open("w", encoding="utf-8", newline="\n") as text,
        (stage / "summary_card.html").open("w", encoding="utf-8", newline="\n") as web,
    ):
        db.executescript(tables.SCHEMA)
        with db:
            for i, item in enumerate(inputs, 1):
                match = load_match(item, profile=profiles[i - 1] if profiles else None)
                match = _enriched(match, economy[i - 1] if economy else None)
                matches.append(tactical.tactical_metrics(match))
                tables.insert_document(db, i, match)
                _collect_spatial(groups, match, maps[i - 1] if maps else None, i)
                card = summary_card(match, lang=lang)
                if count > 1:
                    card["title"] += f" ({i}/{count})"
                text.write(render_card(card) + "\n")
                web.write(render_card(card, format="html", first=i == 1, last=i == count))
        require(db.execute("PRAGMA foreign_key_check").fetchone() is None)
        economy_rows = db.execute("SELECT count(*) FROM economy").fetchone()[0]
        for fmt, enabled in (("csv", csv), ("ndjson", ndjson)):
            if enabled:
                (stage / fmt).mkdir()
                tables.write_tables(db, stage / fmt, format=fmt)
    metrics = tactical.document(matches)
    _json(stage, "tactical_metrics.json", metrics)
    (stage / "tactical_metrics.md").write_bytes(tactical.markdown(metrics).encode())
    compare = bool(prior or count > 1)
    if compare:
        _json(stage, "diff.json", _comparison(matches, prior))
    manifest = SessionManifest(
        schema="vrfkit.session_analytics",
        schema_version=1,
        language=lang,
        matches=count,
        profiles=[item["source"] for item in matches],
        economy_rows=economy_rows,
        heatmaps=_heatmaps(stage, groups),
        comparison=compare,
        csv=csv,
        ndjson=ndjson,
        anonymous=True,
    )
    _json(stage, "manifest.json", manifest)
    return manifest
