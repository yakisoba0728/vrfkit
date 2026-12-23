"""Read damage, combat reports, kill updates, death events and scoreboard evidence.

Use one vrfkit export. Only main-stream observations contribute. Account
bytes stay in the original input, identified by its hash and physical row.
A rejected window is recorded, never used as a partial observation.
"""
from __future__ import annotations

import argparse
from collections import Counter
from contextlib import ExitStack
from itertools import groupby
import json
from pathlib import Path
import sys

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import sha256_file as sha, staged_output
import combat_actors as actors
from combat_compare import Reports
from combat_history import History
import combat_kills as kills
import combat_reports as reports
from combat_scores import Deaths, Totals
import combat_stream as stream
import damage_calls as damage
from effect_links import write_line
from extract_kill_observations import GROUP as KILL_GROUP
from extract_section_observations import FIELDS
from wire_bits import WireError, iter_selected, text

INPUTS = (*stream.INPUTS, "events.parquet")
SOURCES = (*stream.SOURCES, "extract_combat.py", "combat_history.py", "combat_compare.py", "combat_kills.py",
           "combat_scores.py", "extract_kill_ledger.py")
OUTPUTS = ("history", "damage", "reports", "kill_updates", "death_events", "deaths", "comparisons", "scores")
COUNTS = (
    *OUTPUTS, "selected_rows", "rejected", "damage_rows", "point", "base", "player_body", "no_life_array",
    "balanced_life", "unbalanced_life", "assist_entries", "report_rows", "report_views", "report_interactions",
    "identified_interactions", "kill_rows", "complete_elements", "partial_elements", "fatal_body",
    "with_kill_data", "with_death_event", "plus_2s_kill_data", "plus_2s_death_event", "assist_reports",
    "plus_2s_assist_reports", "regional", "both_sides", "mirrored", "report_only", "damage_only",
    "candidate_agrees", "raw_agrees", "after_last_score",
)
EVENTS = ["group", "raw_payload", "word0", "word1", "time1", "payload_name", "payload_seconds",
          "payload_size", "payload_tag"]


def _source(export):
    names = pa.array([*actors.FIELDS, "Owner", actors.SPAWN])
    parents = pa.array([reports.GROUP, KILL_GROUP])

    def mask(batch):
        name, group = text(batch, "field_name"), text(batch, "group_path")
        tree = pc.match_substring_regex(name, r"^(?:KillData|Rounds)(?:\[|$)")
        parent = pc.and_(pc.is_in(group, parents), pc.equal(batch.column("handle"), 2))
        return pc.or_kleene(pc.or_kleene(pc.is_in(name, names), stream.damage_mask(batch)),
                            pc.or_kleene(tree, parent))

    for i, row in iter_selected(export / "fields.parquet", FIELDS, mask):
        name = (row["field_name"] or "").partition("[")[0]
        if stream.selected(row):
            yield "damage", i, row
        elif name == "Rounds" or row["group_path"] == reports.GROUP:
            yield "reports", i, row
        elif name == "KillData" or row["group_path"] == KILL_GROUP:
            yield "kill_updates", i, row
        elif actors.relevant(row):
            yield "history", i, row


def _array(rows):
    # A Rounds parent and some of its children contain the account in clear
    # text. Point to the exact input range, even if validation failed.
    j, end = rows[-1]
    return {"first_row_ordinal": rows[0][0], "last_row_ordinal": j, "last_bit_count": end["bit_count"],
            **{key: end[key] for key in stream.COORDS}}


class Combat:
    def __init__(self, roster, files):
        self.roster, self.files = roster, files
        self.counts, self.reasons = Counter(dict.fromkeys(COUNTS, 0)), Counter()
        args = roster.build, roster.declared
        self.damage = damage.Decoder(*args, roster.registry, roster.actors)
        self.reports = reports.Decoder(*args, roster.actors, roster.resolve)
        self.history, self.changes = History(), Reports()
        self.links = kills.Links(roster, self.changes)
        self.events = Deaths()
        self.hits = []

    def emit(self, name, record):
        self.counts[name] += 1
        if record.get("status", "decoded") != "decoded":
            self.counts["rejected"] += 1
            self.reasons[record["status"]] += 1
        write_line(self.files[name], record)

    def _damage(self, rows):
        count = self.counts
        count["damage_rows"] += len(rows)
        item = stream.hit(rows, self.damage, self.roster)
        self.emit("damage", dict(item, windows=stream.windows(rows, item)))
        if values := item["parameters"]:
            self.hits.append(item)
            count["point" if item["function"] == damage.POINT else "base"] += 1
            count["player_body"] += bool(item["victim"])
            count["assist_entries"] += len(values.get("AssistsList", ()))
            if item["life_residual"] is None:
                count["no_life_array"] += 1
            else:
                count["balanced_life" if abs(item["life_residual"]) <= 1e-5 else "unbalanced_life"] += 1

    def _report(self, rows):
        count = self.counts
        count["report_rows"] += len(rows)
        i, row = rows[-1]
        try:
            tree = self.reports.decode(rows)
        except WireError as error:
            for _, r in rows:
                self.history.reject(r)
            self.emit("reports", dict(_array(rows), status=str(error), views=None))
            return
        views = self.history.apply(row, tree)
        owner = self.roster.reporter(row["actor_net_guid"], row, i)
        record = dict(_array(rows), status="decoded", parent_row_ordinal=i, reporter=owner, views=views)
        self.emit("reports", record)
        self.changes.add(record)
        count["report_views"] += len(views)
        for view in views:
            count["report_interactions"] += len(view["interactions"])
            if owner:
                count["identified_interactions"] += sum(bool(x["participant"]) for x in view["interactions"])

    def _kill(self, rows):
        self.counts["kill_rows"] += len(rows)
        try:
            updates = kills.decode(rows, self.roster)
        except WireError as error:
            self.emit("kill_updates", dict(_array(rows), status=str(error), updates=None))
            return
        self.links.add(updates)
        for row in updates:
            self.counts["complete_elements" if row["members_complete"] else "partial_elements"] += 1
        self.emit("kill_updates", dict(_array(rows), status="decoded", parent_row_ordinal=rows[-1][0], updates=updates))

    def read(self, export):
        for key, block in groupby(_source(export), key=lambda p: p[0]):
            source = ((i, row) for _, i, row in block)
            if key == "history":
                for i, row in source:
                    self.emit(key, self.roster.observe(i, row))
            elif key == "damage":
                for rows in damage.grouped(source):
                    self._damage(rows)
            elif key == "reports":
                for rows in reports.grouped(source):
                    self._report(rows)
            else:
                for rows in reports.grouped(source, "KillData"):
                    self._kill(rows)
        count = self.counts
        count["selected_rows"] = sum(count[k] for k in ("history", "damage_rows", "report_rows", "kill_rows"))
        for i, row in iter_selected(export / "events.parquet", EVENTS,
                                    lambda b: pc.equal(text(b, "group"), "characterDeath")):
            self.emit("death_events", self.events.add(i, row))

    def compare(self):
        count, totals = self.counts, Totals(self.roster.registry)
        for hit in self.hits:
            # Even nonfatal hits can supply evidence for a later assist.
            links = self.links.observe(hit)
            if not hit["parameters"]["bDamageKilledTarget"] and not links["assists"]:
                continue
            totals.mark(hit, links)
            events = self.events.for_hit(hit)
            self.emit("deaths", {"first_row_ordinal": hit["first_row_ordinal"], "time_ms": hit["time_ms"],
                                 "victim": hit["victim"], **events, **links})
            count["fatal_body"] += bool(hit["victim"] and hit["parameters"]["bDamageKilledTarget"])
            count["with_kill_data"] += bool(links["kill_data"])
            count["with_death_event"] += bool(events["death_events"])
            count["plus_2s_kill_data"] += bool(links["plus_2s_kill_data"])
            count["plus_2s_death_event"] += bool(events["plus_2s_death_events"])
            for entry in links["assists"]:
                count["assist_reports"] += bool(entry["reports"])
                count["plus_2s_assist_reports"] += bool(entry["plus_2s_reports"])
        for row in totals.compare(self.roster.counters):
            self.emit("scores", row)
            count["candidate_agrees"] += bool(row["candidate_agrees"])
            count["raw_agrees"] += bool(row["raw_agrees"])
            count["after_last_score"] += row["score_row_ordinal"] is None
        for row in self.changes.groups(self.hits):
            self.emit("comparisons", row)
            sides = [bool(row[key]["report_row_ordinals"]) for key in ("dealt", "received")]
            count["regional"] += row["region"] is not None
            count["mirrored"] += bool(row["mirrored"])
            count["both_sides"] += all(sides)
            count["damage_only"] += not any(sides)
            count["report_only"] += not row["damage_row_ordinals"]


def write(export, stage):
    roster = stream.roster(export)
    with ExitStack() as stack:
        files = {name: stack.enter_context((stage / (name + ".ndjson")).open("w", encoding="utf-8", newline="\n"))
                 for name in OUTPUTS}
        data = Combat(roster, files)
        data.read(export)
        data.compare()
    return {"schema_version": 1, "replay_build": roster.build, "counts": data.counts,
            "rejection_reasons": data.reasons,
            "output_sha256": {path.name: sha(path) for path in stage.glob("*.ndjson")},
            "source_sha256": {name: sha(Path(__file__).with_name(name)) for name in SOURCES}}


def extract(export, out):
    return staged_output(export, out, INPUTS, lambda stage: write(export, stage), prefix=".combat-")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--export-dir", type=Path, required=True)
    parser.add_argument("--out-dir", type=Path, required=True)
    args = parser.parse_args(argv)
    try:
        doc = extract(args.export_dir, args.out_dir)
    except (OSError, ValueError, TypeError, KeyError, pa.ArrowException) as error:
        # Error text can contain a path or an identifier.
        print(f"combat input or output failed ({type(error).__name__})", file=sys.stderr)
        return 1
    for key in ("counts", "rejection_reasons"):
        print(json.dumps(doc[key], sort_keys=True))
    return int(bool(doc["rejection_reasons"]))


if __name__ == "__main__":
    raise SystemExit(main())
