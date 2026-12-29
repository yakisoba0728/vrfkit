"""Read damage, combat reports, kill updates, death events and scoreboard evidence.

Use one vrfkit export. Only main-stream observations contribute. Account
bytes stay in the original input, identified by its hash and physical row.
A rejected window is recorded, never used as a partial observation.

A fall or Eradication hit can name another player as dealer while both reports
book it to the victim. In comparisons.ndjson this can produce a row
without reports, and a row without damage calls whose source equals its target.
`self_booked_pairs` counts matching candidates. Avoid summing both rows.
Missing wall parameters and comparisons without reliable counter bases
remain null. The latter keep the affected report ordinals on each side.

Scores compare observed prefixes with writes in physical order. The side
comparison checks damager and assister teams against the victim separately.
It excludes untyped lethals and the registered bomb blast from death counts.
An initial gap can reflect a recording that starts mid-match.
"""
from __future__ import annotations

from contextlib import closing
from itertools import groupby
from operator import itemgetter

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import ndjson_files, report_tool
import combat_actors as actors
from combat_compare import COUNTS as COMPARISON_COUNTS, Reports, SelfBooked
from combat_history import History
import combat_kills as kills
import combat_reports as reports
from combat_scores import EVENT_COUNTS, Deaths, Totals
import combat_stream as stream
import damage_calls as damage
from domain_report import Report, source_files
from extract_kill_ledger import event_candidate, event_items, read_candidates
from extract_kill_observations import GROUP as KILL_GROUP
from team_state import TEAM
from wire_bits import FIELDS, WireError, iter_selected, text_mask

INPUTS = (*stream.INPUTS, "events.parquet")
OUTPUTS = ("history", "damage", "reports", "kill_updates", "death_events", "deaths", "comparisons", "scores")
COUNTS = (
    *OUTPUTS, *COMPARISON_COUNTS, "selected_rows", "rejected", "damage_rows", "point", "base", "player_body", "no_life_array",
    "balanced_life", "unbalanced_life", "assist_entries", "report_rows", "report_views", "report_interactions",
    "identified_interactions", "kill_rows", "complete_elements", "partial_elements", "fatal_body",
    "with_kill_data", "with_death_event", "plus_2s_kill_data", "plus_2s_death_event", "assist_reports",
    "plus_2s_assist_reports", "regional", "both_sides", "mirrored", "report_only", "damage_only",
    "candidate_agrees", "raw_agrees", "after_last_score", "self_booked_pairs",
    "side_agrees", "side_disagrees", "side_unknown", "side_after_last_score",
    "side_first_writes", "side_delta_agrees", "side_delta_disagrees", "side_delta_unknown",
    "null_type_lethals", "credit_conflicts", *EVENT_COUNTS,
)


def _source(export, *collect, include_teams=True):
    names = pa.array([*actors.FIELDS, "Owner", actors.SPAWN])
    parents = pa.array([reports.GROUP, KILL_GROUP])

    def field(name):
        tree = pc.match_substring_regex(name, r"^(?:KillData|Rounds)(?:\[|$)")
        return pc.or_kleene(pc.is_in(name, names), tree)

    def mask(batch):
        name = text_mask(batch, "field_name", field)
        group = text_mask(batch, "group_path", pc.is_in, parents)
        parent = pc.and_(group, pc.equal(batch.column("handle"), 2))
        selected = pc.or_kleene(pc.or_kleene(name, parent), stream.damage_mask(batch))
        if include_teams:
            selected = pc.or_kleene(selected, text_mask(batch, "group_path", pc.equal, TEAM))
        return selected

    for i, row in iter_selected(export / "fields.parquet", FIELDS, mask, collect=collect):
        if row["group_path"] == TEAM:
            if include_teams:
                yield "history", (i, row)
            continue
        if stream.selected(row):
            yield "damage", (i, row)
            continue
        name = (row["field_name"] or "").partition("[")[0]
        if name == "Rounds" or row["group_path"] == reports.GROUP:
            yield "reports", (i, row)
        elif name == "KillData" or row["group_path"] == KILL_GROUP:
            yield "kill_updates", (i, row)
        elif actors.relevant(row):
            yield "history", (i, row)


def _array(rows):
    # A Rounds parent and some of its children contain the account in clear
    # text. Point to the exact input range, even if validation failed.
    j, end = rows[-1]
    return {"first_row_ordinal": rows[0][0], "last_row_ordinal": j, "last_bit_count": end["bit_count"],
            **{key: end[key] for key in stream.COORDS}}


class Combat(Report):
    def __init__(self, roster, files):
        super().__init__(files, COUNTS)
        self.roster = roster
        args = roster.build, roster.declared
        self.damage = damage.Decoder(*args, roster.registry, roster.actors)
        self.reports = reports.Decoder(*args, roster.actors, roster.resolve)
        self.history, self.changes = History(), Reports()
        self.links = kills.Links(roster, self.changes)
        self.events = Deaths()
        self.hits = []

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

    def read(self, export, *collect, events=None, include_teams=True):
        with closing(_source(export, *collect, include_teams=include_teams)) as selected:
            for key, block in groupby(selected, key=itemgetter(0)):
                source = map(itemgetter(1), block)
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
        if events is None:
            read_candidates(export, "characterDeath", consume=self._death_events)
        else:
            self._death_events(event_items(events))

    def _death_events(self, pairs):
        for i, row in pairs:
            if event_candidate(row, "characterDeath"):
                self.emit("death_events", self.events.add(i, row))

    def ledger(self):
        """Link damage to kill, assist, event and scoreboard witnesses in physical order."""
        count, totals = self.counts, Totals(self.roster.registry)
        by_hit = self.events.match(self.hits, self.roster, count)
        for hit in self.hits:
            # Even nonfatal hits can supply evidence for a later assist.
            links = self.links.observe(hit)
            if not hit["parameters"]["bDamageKilledTarget"] and not links["assists"]:
                continue
            totals.mark(hit, links)
            events = by_hit[hit["first_row_ordinal"]]
            self.emit("deaths", {"first_row_ordinal": hit["first_row_ordinal"], "time_ms": hit["time_ms"],
                                 "victim": hit["victim"], **events, **links})
            count["fatal_body"] += bool(hit["victim"] and hit["parameters"]["bDamageKilledTarget"])
            if hit["victim"] and hit["parameters"]["bDamageKilledTarget"]:
                count["null_type_lethals"] += not hit["parameters"]["DamageType"]
                count["credit_conflicts"] += links["credit_matches_damager"] is False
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
            if row["score_row_ordinal"] is None:
                count["side_after_last_score"] += len(row["side_row_ordinals"])
            else:
                count["side_agrees"] += row["side_agrees"] is True
                count["side_disagrees"] += row["side_agrees"] is False
                count["side_unknown"] += row["side_agrees"] is None
                if row["score_delta"] is None:
                    count["side_first_writes"] += 1
                else:
                    count["side_delta_agrees"] += row["side_delta_agrees"] is True
                    count["side_delta_disagrees"] += row["side_delta_agrees"] is False
                    count["side_delta_unknown"] += row["side_delta_agrees"] is None

    def compare(self):
        self.ledger()
        count = self.counts
        booked = SelfBooked()
        for row in self.changes.groups(self.hits):
            self.emit("comparisons", row)
            booked.add(row)
            sides = [bool(row[key]["report_row_ordinals"]) for key in ("dealt", "received")]
            count["regional"] += row["region"] is not None
            count["mirrored"] += bool(row["mirrored"])
            count["both_sides"] += all(sides)
            count["damage_only"] += not any(sides)
            count["report_only"] += not row["damage_row_ordinals"]
        count["self_booked_pairs"] = booked.pairs()
        count.update(self.changes.counts)


def write(export, stage):
    roster = stream.roster(export)
    with ndjson_files(stage, OUTPUTS) as files:
        data = Combat(roster, files)
        data.read(export)
        data.compare()
    return data.receipt(stage, source_files(__file__), roster.build)


extract, main = report_tool(__doc__, "combat", INPUTS, write, prefix=".combat-")


if __name__ == "__main__":
    raise SystemExit(main())
