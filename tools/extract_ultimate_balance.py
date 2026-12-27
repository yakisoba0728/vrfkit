"""Reconcile ultimate-point grants, removals, flags and server-use events.

The primary balance assumes zero before an equal initial pair. The first_write
comparison starts at the observed balance. A removal is the residual of grants
less the change in held points and includes resets. With --with-checkpoints,
compare through each saved frame and report a separate one-millisecond lookahead.
"""
from __future__ import annotations

from bisect import bisect_left, bisect_right
from collections import Counter
from operator import itemgetter

import pyarrow as pa
import pyarrow.compute as pc

from ability_bindings import Rounds
from atomic_io import load_manifest, ndjson_files, report_tool
from combat_actors import FIELDS as ROSTER_FIELDS, Roster
import combat_stream
from domain_report import CHECKPOINTS, Report, source_files
from export_scan import is_u32
from extract_kill_ledger import event_candidate, event_issue
from hold_interactions import ACTIVE, POINTS, SPAWN, state_routes, state_value
from movement_evidence import snapshot_evidence
import phase_clocks
from player_identity import PLAYER_STATE_GROUPS
from replication_schema import Declarations
from resource_respawns import OBSERVED
import tactical_signals as signals
from ultimate_points import History, SERIES, TIME, claims, group_payloads, steps
from wire_bits import (CP_FIELDS, FIELDS, WireError, event_rows, field_scope, iter_selected,
                       require_field_clock, same_coordinates, text_mask)

USE = "characterUltimateUsed"
STATE_FIELDS = (*POINTS, ACTIVE)
MEASURES = (*STATE_FIELDS, "Score")
INPUTS = (*combat_stream.INPUTS, "events.parquet")
OUTPUTS = ("writes", "balances", "spans", "uses", "snapshots")
COUNTS = (*OUTPUTS, "rejected", "players", "first_pairs", "held_only", "acquired_only",
          "first_write_baselines", "first_write_grants", "first_write_removed", "first_write_rejected",
          "held_gain", "held_loss", "grants", "removed", "last_held", "both_directions",
          "half_grant", "half_near_switch", "repeated_debit", "distinct_payloads", "repeated_payloads",
          "distinct_payload_repeated_debit", "prior_true", "true_within_50",
          "flag_within_500", "minus_2s_flag", "plus_2s_flag", "unmatched_event",
          "decrease_within_50", "plus_2s_decrease", "open_flag", "closed_without_event",
          "timestamp_collision", "unordered_series", "cp_exact", "cp_next_one", "cp_gap", "cp_overshoot")
SOURCES = source_files(__file__)


def _mask(build, phases=None):
    routes = state_routes(build)
    states = pa.array(sorted(PLAYER_STATE_GROUPS))
    slots = pa.array([routes[k][0] for k in (routes if phases else STATE_FIELDS)], pa.uint32())
    names = pa.array([*STATE_FIELDS, *([SPAWN, "PlayerState", *phase_clocks.NAMES] if phases else [])])
    if phases:
        paths = pa.array(sorted({p for p, _ in phases.routes}))
        handles = pa.array(sorted({h for _, h in phases.routes if isinstance(h, int) and 0 <= h < 2**32}),
                           pa.uint32())

    def choose(batch):
        identity = text_mask(batch, "field_name", pc.is_in, names)
        player = text_mask(batch, "group_path", pc.is_in, states)
        h = batch.column("handle")
        score = text_mask(batch, "group_path", pc.equal, signals.SCORE)
        keep = pc.or_kleene(identity, pc.or_kleene(score, pc.and_(player, pc.is_in(h, slots))))
        if phases:
            body = text_mask(batch, "group_path", pc.ends_with, "_PC_C")
            link = pc.and_(body, pc.equal(h, ROSTER_FIELDS["PlayerState"][0]))
            phase = pc.and_(text_mask(batch, "group_path", pc.is_in, paths), pc.is_in(h, handles))
            keep = pc.or_kleene(keep, pc.or_kleene(phase, link))
        return keep

    return choose


def _measure(roster, i, row, scope=None):
    name, group = row["field_name"], row["group_path"]
    if not same_coordinates(row, row) or not field_scope(row, scope):
        raise WireError("ultimate_coordinates")
    if group == signals.SCORE and name != "Score":
        raise WireError("score_declaration")
    if group == signals.SCORE or name == ACTIVE:
        return signals.decode(roster, [(i, row)])["value"]
    opened = roster.actors.on_channel(row)
    if (not opened or group not in PLAYER_STATE_GROUPS or opened["class_path"] != group
            or row["actor_net_guid"] & 1 or row["actor_net_guid"] not in roster.states
            or roster.build not in OBSERVED or name not in POINTS):
        raise WireError("ultimate_owner")
    return state_value(row, roster.declared, roster.build)


def _record(roster, i, row, scope=None):
    require_field_clock(i, row)
    item = {k: row[k] for k in (*combat_stream.COORDS, "handle")}
    name = row["field_name"]
    if row["group_path"] == signals.SCORE:
        name = "Score"
    elif row["group_path"] in PLAYER_STATE_GROUPS:
        routes = state_routes(roster.build)
        name = next((k for k in STATE_FIELDS if routes[k][0] == row["handle"]), name)
    item.update(physical_row_ordinal=i, field_name=name, value=None, status="decoded")
    try:
        value = item["value"] = _measure(roster, i, row, scope)
        if (name == POINTS[0] and not 0 <= value <= 9) or (name == POINTS[1] and value <= 0):
            item["status"] = "ultimate_range"
    except WireError as error:
        item["status"] = str(error)
    return item


def _read(export, roster):
    phases = phase_clocks.Decoder(roster)
    routes = state_routes(roster.build)
    measures = {routes[k][0] for k in STATE_FIELDS}
    samples, writes, scores = [], [], {}
    for i, row in iter_selected(export / "fields.parquet", FIELDS, _mask(roster.build, phases)):
        name, group, handle = row["field_name"], row["group_path"], row["handle"]
        if (group == signals.SCORE or (group in PLAYER_STATE_GROUPS and handle in measures)
                or name in STATE_FIELDS):
            item = _record(roster, i, row)
            if item["field_name"] == "Score" and item["status"] == "decoded":
                actor = item["actor_net_guid"]
                if actor in scores and item["value"] <= scores[actor]:
                    item["status"] = "score_not_increasing"
                scores[actor] = item["value"]
            writes.append(item)
        elif phases.relevant(row):
            samples.append(phases.read(i, row))
        else:
            if group in PLAYER_STATE_GROUPS and (name == SPAWN or handle == routes[SPAWN][0]):
                prop = SPAWN
            elif (group or "").endswith("_PC_C") and (name == "PlayerState" or handle == ROSTER_FIELDS["PlayerState"][0]):
                prop = "PlayerState"
            else:
                continue
            require_field_clock(i, row)
            seq = roster.history[row["actor_net_guid"], prop]
            if seq and (seq[-1][1] > TIME(row) or seq[-1][2] > row["packet_id"]):
                raise WireError("ultimate_body_order")
            if name == prop:
                roster.observe(i, row)
            else:
                seq.append((i, TIME(row), row["packet_id"], None))
    return samples, writes


def _saved(export, manifest):
    build = manifest["replay_build"]
    rows = list(iter_selected(export / "checkpoint_fields.parquet", CP_FIELDS, _mask(build),
                              probe_columns=["group_path", "field_name", "handle"]))
    groups, registries, actors = snapshot_evidence(export, manifest, {*PLAYER_STATE_GROUPS, signals.SCORE}, rows)
    rosters = {k: Roster(build, groups.get(k, Declarations()).members, registries[k], population)
               for k, population in actors.items()}
    for i, row in rows:
        scope = row["checkpoint_index"]
        yield dict(_record(rosters[scope], i, row, scope), checkpoint_index=scope)


def _state_at(roster, pawn, ms):
    """Event chunks have no field ordinal. Same-time writes may only repeat an earlier binding."""
    def live(actor):
        actors = roster.actors
        first, end = actors.opens.get(actor), actors.closes.get(actor)
        return (actor not in actors.conflicts and first and TIME(first) <= ms and (not end or TIME(end) > ms))

    def boundary(actor, prop):
        rows = roster.history.get((actor, prop), ())
        first = bisect_left(rows, ms, key=itemgetter(1))
        last = bisect_right(rows, ms, lo=first, key=itemgetter(1))
        return (rows[first-1] if first else None), rows[first:last]

    source, tied = boundary(pawn, "PlayerState")
    if (not source or not live(pawn) or source[3] not in roster.states or not live(source[3])
            or any(r[3] != source[3] for r in tied)):
        return None
    spawn, tied = boundary(source[3], SPAWN)
    if not spawn or spawn[3] != pawn or any(r[3] != pawn for r in tied):
        return None
    for actor in roster.states - {source[3]}:
        if live(actor):
            prior, tied = boundary(actor, SPAWN)
            if (prior and prior[3] == pawn) or any(r[3] == pawn for r in tied):
                return None
    return {"player_state_net_guid": source[3], "player_state_row_ordinal": source[0],
            "spawn_row_ordinal": spawn[0]}


def _phase(timeline, ms):
    pos = bisect_right(timeline.transitions, ms, key=TIME)
    return timeline.transitions[pos-1]["phase"] if pos else None


def _uses(roster, history, events, timeline):
    for i, row in enumerate(events):
        if not event_candidate(row, USE):
            continue
        issue = event_issue(row, USE)
        ms, pawn = row["time1"], row["word0"]
        body = None if issue else _state_at(roster, pawn, ms)
        item = dict(event_row_ordinal=i, time_ms=ms if is_u32(ms) else None,
                    character_net_guid=pawn if is_u32(pawn) else None, status="decoded")
        if body:
            state = body["player_state_net_guid"]
            item.update(body, phase=_phase(timeline, ms), evidence=history.corroborate(state, ms),
                        within_500=history.corroborate(state, ms, delay=500),
                        minus_2s=history.corroborate(state, ms-2000, delay=500),
                        plus_2s=history.corroborate(state, ms+2000, delay=500))
        else:
            item["status"] = issue or "ultimate_body"
        yield item


class Ledger(Report):
    def __init__(self, files):
        super().__init__(files, COUNTS)
        self.main = Counter(dict.fromkeys(MEASURES, 0))
        self.saved = Counter(dict.fromkeys(MEASURES, 0))

    def _points(self, balances, alternate, timeline, switches):
        counts = self.counts
        last = {}
        starts = timeline.starts
        for step, observed in zip(balances, alternate, strict=True):
            actor, ms = step["actor_net_guid"], TIME(step)
            step["first_write"] = {k: observed[k] for k in ("status", "previous_row_ordinal", "held_delta",
                                                            "grant", "removed")}
            if observed["status"] != "decoded":
                counts["first_write_rejected"] += 1
            elif observed["grant"] is None:
                counts["first_write_baselines"] += 1
            else:
                counts["first_write_grants"] += observed["grant"]
                counts["first_write_removed"] += observed["removed"]
            last.pop(actor, None)
            step["phase"] = _phase(timeline, ms)
            step["rounds_started"] = bisect_right(starts, ms, key=TIME)
            step["near_switch"] = any(abs(t-ms) <= 5000 for t in switches)
            self.emit("balances", step)
            if step["status"] != "decoded":
                continue
            last[actor] = step["held"]
            counts["held_only"] += not step["acquired_present"]
            counts["acquired_only"] += not step["held_present"]
            counts["first_pairs"] += step["zero_origin"]
            if step["grant"] is not None:
                counts["grants"] += step["grant"]
                counts["removed"] += step["removed"]
                counts["held_gain"] += step["held_delta"] > 0
                counts["held_loss"] += step["held_delta"] < 0
                counts["both_directions"] += step["grant"] > 0 and step["removed"] > 0
                counts["half_grant"] += step["half_grant"]
                counts["half_near_switch"] += step["half_grant"] and step["near_switch"]
        counts["players"] = len(last)
        counts["last_held"] = sum(last.values())

    def _events(self, history, uses):
        counts = self.counts
        for event in uses:
            self.emit("uses", event)
            if event["status"] != "decoded":
                continue
            prior = event["evidence"]
            counts["distinct_payloads"] += event["payload_index"] == 0
            counts["repeated_payloads"] += event["payload_index"] != 0
            counts["prior_true"] += prior["prior_flag"] is True
            counts["true_within_50"] += bool(prior["true_row_ordinals"])
            counts["decrease_within_50"] += bool(prior["held_decrease_row_ordinals"])
            counts["flag_within_500"] += event["within_500"]["corroborated"]
            counts["unmatched_event"] += not event["within_500"]["corroborated"]
            counts["minus_2s_flag"] += event["minus_2s"]["corroborated"]
            counts["plus_2s_flag"] += event["plus_2s"]["corroborated"]
            counts["plus_2s_decrease"] += bool(event["plus_2s"]["held_decrease_row_ordinals"])
        counts["repeated_debit"] = claims(uses)
        counts["distinct_payload_repeated_debit"] = claims(e for e in uses if e.get("payload_index") == 0)
        for span in history.spans(uses):
            counts["open_flag"] += span["end_ms"] is None and not span["interrupted"]
            counts["closed_without_event"] += span["end_ms"] is not None and not span["event_row_ordinals"]
            self.emit("spans", span)

    def _checkpoints(self, history, observations):
        seen = Counter((row["checkpoint_index"], SERIES(row)) for row in observations)
        for row in observations:
            if row["status"] == "decoded":
                if seen[row["checkpoint_index"], SERIES(row)] != 1:
                    row["status"] = "cp_duplicate"
                else:
                    result = history.compare(row)
                    row.update(result)
                    self.saved[row["field_name"]] += 1
                    self.counts[row["result"]] += 1
                    self.counts["cp_overshoot"] += row["overshoot"]
                    if row["result"] == "cp_gap":
                        row["status"] = "cp_gap"
            self.emit("snapshots", row)

    def run(self, export, manifest, saved):
        roster = combat_stream.roster(export, manifest)
        events = list(event_rows(export))
        phases, writes = _read(export, roster)
        timeline = phase_clocks.Timeline(phases, Rounds(events).starts)
        switches = [r["time1"] for r in events if r["group"] == "switchTeams" and not event_issue(r, "switchTeams")]
        for row in writes:
            if row["status"] == "decoded":
                self.main[row["field_name"]] += 1
            self.emit("writes", row)
        balances = list(steps(writes))
        history = History(writes, balances)
        for key, entries in (("timestamp_collision", history.collisions), ("unordered_series", history.unordered)):
            self.counts[key] = len(entries)
            if entries:
                self.reject(key, len(entries))
        self._points(balances, steps(writes, basis="first_write"), timeline, switches)
        uses = list(_uses(roster, history, events, timeline))
        group_payloads(events, uses)
        self._events(history, uses)
        if saved:
            self._checkpoints(history, list(_saved(export, manifest)))


def write(export, stage, saved):
    manifest = load_manifest(export)
    with ndjson_files(stage, OUTPUTS) as files:
        ledger = Ledger(files)
        ledger.run(export, manifest, saved)
    return ledger.receipt(stage, SOURCES, manifest["replay_build"], with_checkpoints=saved,
                          main_fields=ledger.main, saved_fields=ledger.saved)


extract, main = report_tool(
    __doc__, "ultimate balance", INPUTS, write, prefix=".ultimate-balance-", checkpoints=CHECKPOINTS,
    summaries=("counts", "rejection_reasons", "main_fields", "saved_fields"))


if __name__ == "__main__":
    raise SystemExit(main())
