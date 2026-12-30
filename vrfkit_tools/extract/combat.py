"""Write an independent record of combat witnesses and their agreement."""
from __future__ import annotations

from itertools import groupby
from operator import itemgetter

from ..parquet import (Export, combat_links, combat_reports, combat_stream, damage_calls, kill_data, team_state)
from ..parquet.events import event_candidate, event_issue
from ..parquet.reader import group_slots, union
from ..parquet.roster import Roster
from ..wire import WireError, raw_hex
from ._ledger import Ledger

OUTPUTS = ("history", "damage", "reports", "kill_updates", "death_events", "deaths", "comparisons", "scores")
METRICS = """
selected_rows damage_rows point base player_body no_life_array balanced_life unbalanced_life assist_entries
report_rows report_views report_interactions identified_interactions kill_rows complete_elements partial_elements
fatal_body with_kill_data with_death_event plus_2s_kill_data plus_2s_death_event assist_reports plus_2s_assist_reports
regional both_sides mirrored report_only damage_only candidate_agrees raw_agrees after_last_score self_booked_pairs
side_agrees side_disagrees side_unknown side_after_last_score side_first_writes side_delta_agrees side_delta_disagrees
side_delta_unknown null_type_lethals credit_conflicts
""".split()


def _selected(source, include_teams):
    groups = [kill_data.GROUP, combat_reports.GROUP]
    mask = union(group_slots(groups, (2,)), combat_stream.damage_mask())
    for i, row in source.fields(combat_stream.HISTORY, groups=[team_state.TEAM], prefixes=["Rounds", "KillData"], mask=mask):
        key = (row["field_name"] or "").partition("[")[0]
        if row["group_path"] == team_state.TEAM:
            if include_teams:
                yield "history", (i, row)
        elif combat_stream.selected(row):
            yield "damage", (i, row)
        elif key == "Rounds" or row["group_path"] == combat_reports.GROUP:
            yield "reports", (i, row)
        elif key == "KillData" or row["group_path"] == kill_data.GROUP:
            yield "kill_updates", (i, row)
        elif combat_stream.history(row):
            yield "history", (i, row)


class Combat:
    def __init__(self, roster, *, check_round=False, window_names=None):
        self.roster = roster
        self.window_names = window_names
        self.log = Ledger(OUTPUTS, (*METRICS, *combat_links.COUNTERS))
        self.counts, self.streams = self.log.counts, self.log.streams
        self.report_decoder = combat_reports.Decoder(roster.build, roster.declared, roster.actors, roster.resolve)
        self.damage_decoder = combat_stream.decoder(roster)
        self.history = combat_reports.History(check_round=check_round)
        self.changes = combat_links.Changes(self.counts)
        self.hits, self.complete, self.by_hit = [], [], {}

    def read(self, source, *, events=None, compact=None, scan=None):
        """A compact consumer supplies its own team scan before finalizing the links."""
        self._reject = compact
        for category, group in groupby(_selected(scan or source, compact is None), key=itemgetter(0)):
            records = map(itemgetter(1), group)
            if category == "history":
                for i, row in records:
                    self._emit(category, self.roster.observe(i, row, role=row["field_name"]))
            elif category == "damage":
                for run in damage_calls.grouped(records):
                    self._hit(run)
            else:
                report = category == "reports"
                for run in combat_reports.grouped(records, "Rounds" if report else "KillData"):
                    self.counts["report_rows" if report else "kill_rows"] += len(run)
                    item = combat_stream.extent(run)
                    try:
                        if report:
                            self._report(run, item)
                        else:
                            self._kills(run, item)
                    except WireError as error:
                        if report:
                            for _, row in run:
                                self.history.reject(row)
                        item.update(status=str(error), **{("views" if report else "updates"): None})
                    self._emit(category, item)
        self.counts["selected_rows"] = sum(self.counts[key] for key in ("history", "damage_rows", "report_rows", "kill_rows"))
        for i, row in (source.events() if events is None else enumerate(events)):
            if event_candidate(row, "characterDeath"):
                status = event_issue(row, "characterDeath", "group") or "decoded"
                entry = dict(event_row_ordinal=i, status=status, time1=row["time1"], word0=row["word0"], word1=row["word1"])
                if compact is None:
                    entry["raw_payload_hex"] = raw_hex(row["raw_payload"])
                self._emit("death_events", entry)
        if compact is None:
            self.link()
        return self

    def _emit(self, name, row):
        if self._reject is None:
            self.log.emit(name, row)
            return
        self.counts[name] += 1
        if row["status"] != "decoded":
            key = {"history": "physical_row_ordinal", "death_events": "event_row_ordinal"}.get(name, "first_row_ordinal")
            self._reject(name, row["status"], row[key])
        if name == "death_events":
            self.streams[name].append(row)

    def _hit(self, run):
        self.counts["damage_rows"] += len(run)
        hit = combat_stream.hit(run, self.damage_decoder, self.roster)
        if self._reject is None:
            # Validate the full run before retaining the requested witnesses.
            windows = combat_stream.windows(run, hit)
            hit["windows"] = (windows if self.window_names is None else
                              [item for item in windows if item.get("name") in self.window_names])
        self._emit("damage", hit)
        if hit["parameters"]:
            self.hits.append(hit)
            self.counts["player_body"] += bool(hit["victim"])
            self.counts["base" if hit["function"] == damage_calls.DIRECT else "point"] += 1
            self.counts["assist_entries"] += len(hit["parameters"].get("AssistsList", ()))
            residual = hit["life_residual"]
            self.counts["no_life_array" if residual is None else
                        "balanced_life" if abs(residual) <= 1e-5 else "unbalanced_life"] += 1

    def _kills(self, run, item):
        updates = kill_data.decode(run, self.roster)
        for row in updates:
            if row["members_complete"]:
                self.complete.append(row)
            self.counts["complete_elements" if row["members_complete"] else "partial_elements"] += 1
        item.update(status="decoded", updates=updates, parent_row_ordinal=run[-1][0])

    def _report(self, run, item):
        i, row = run[-1]
        views = list(self.history.observe(row, self.report_decoder.decode(run)))
        reporter = self.roster.reporter(row["actor_net_guid"], row, i)
        item.update(status="decoded", reporter=reporter, parent_row_ordinal=i, views=views)
        self.changes.add(item)
        self.counts["report_views"] += len(views)
        for view in views:
            self.counts["report_interactions"] += len(view["interactions"])
            if reporter:
                self.counts["identified_interactions"] += sum(bool(e["participant"]) for e in view["interactions"])

    def link(self):
        events = combat_links.death_links(self.hits, self.streams["death_events"], self.roster, self.counts)
        credit = combat_links.Links(self.roster, self.complete, self.changes.support)
        for hit in self.hits:
            data = credit.observe(hit)
            i = hit["first_row_ordinal"]
            if i not in events:
                continue
            data.update(events[i], first_row_ordinal=i, time_ms=hit["time_ms"], victim=hit["victim"])
            self.by_hit[i] = data
            self.log.emit("deaths", data)
            if hit["victim"] and hit["parameters"]["bDamageKilledTarget"]:
                self.counts["fatal_body"] += 1
                self.counts["credit_conflicts"] += data["credit_matches_damager"] is False
                self.counts["null_type_lethals"] += not hit["parameters"]["DamageType"]
            for prefix, field in (("with_", ""), ("plus_2s_", "plus_2s_")):
                self.counts[prefix + "death_event"] += bool(data[field + "death_events"])
                self.counts[prefix + "kill_data"] += bool(data[field + "kill_data"])
                self.counts[field + "assist_reports"] += sum(bool(a[field + "reports"]) for a in data["assists"])
        for row in combat_links.scores(self.roster, self.hits, self.by_hit):
            self.log.emit("scores", row)
            self.counts["raw_agrees"] += bool(row["raw_agrees"])
            self.counts["candidate_agrees"] += bool(row["candidate_agrees"])
            if row["score_row_ordinal"] is None:
                self.counts["after_last_score"] += 1
                self.counts["side_after_last_score"] += len(row["side_row_ordinals"])
            else:
                for prefix in ("side_", "side_delta_"):
                    if prefix == "side_delta_" and row["score_delta"] is None:
                        self.counts["side_first_writes"] += 1
                    else:
                        status = {None: "unknown", True: "agrees", False: "disagrees"}[row[prefix + "agrees"]]
                        self.counts[prefix + status] += 1

    def report(self):
        for comparison in self.changes.comparisons(self.hits):
            self.log.emit("comparisons", comparison)
        return self.log.report()


def build(source: Export):
    return Combat(Roster.read(source)).read(source).report()
