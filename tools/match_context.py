"""Read a single export into the shared evidence for both tactical reports."""
from __future__ import annotations

from collections import Counter, defaultdict
from contextlib import closing

import pyarrow as pa
import pyarrow.compute as pc

from ability_bindings import Rounds
from atomic_io import load_manifest
import combat_stream
from domain_report import closed_counts
from extract_combat import Combat, INPUTS as INPUTS
from extract_kill_ledger import event_candidate, event_issue
from extract_round_participants import PARENT, Participants, selection
import extract_rounds
import life_stream
import tactical_signals as wire
import team_state
from ultimate_points import group_payloads
from wire_bits import FIELDS, PendingTuples, WireError, event_rows, require_field_clock, text_mask

COUNTS = ("started_rounds", "played_rounds", "awarded_unplayed", "started_awards", "unknown_results",
          "objective_events", "switch_events", "ultimate_events",
          "team_writes", "life_calls", "ultimate_writes",
          "participant_updates", "phases", "end_round_calls", "match_point_lists", "notification_calls",
          "controlled_notifications", "alarm_calls", "sighting_lists", "sightings", "score_bindings",
          "score_writes", "ceremony_writes", "clutch_player_writes", "clutch_flags", "rejected")
OBSERVATIONS = {
    wire.ACTIVE: "ultimate_writes",
    wire.PHASE: "phases", wire.END: "end_round_calls", wire.KILL: "notification_calls",
    wire.ALARM: "alarm_calls", "Score": "score_writes", "PlayerScoreComponent": "score_bindings",
    "ChosenCeremonyForRound": "ceremony_writes", "ClutchPlayer": "clutch_player_writes",
    "bShouldDisplayCeremony": "clutch_flags",
}


def _routes(roster, lives, teams):
    routes = dict(lives.reference_slots)
    for group, slots in teams.decoder.slots.items():
        for h, (name, _) in slots.items():
            routes[group, h] = name
    for group, slots in roster.declared.items():
        for h, (name, _) in slots.items():
            if (name == wire.KILL and group.endswith(wire.SUFFIX)
                    or name in wire.PROPERTIES and group in wire.PROPERTIES[name][0]):
                routes[group, h] = name
    return routes


def _game_signals(lives):
    return {4: wire.ALARM, 14: wire.END, 23 if lives.reset == 31 else 25: wire.PHASE}


def _mask(roster, lives, routes):
    # Select both names and measured function slots. Even an invalid name
    # on a declared slot still reaches a decoder.
    functions = "^(?:" + "|".join((*wire.PARAMETERS, *life_stream.ROUTES)) + ")"
    labels = pa.array(sorted({*wire.PROPERTIES, *team_state.GAME_NAMES, "AssignedTeamState"}))
    groups = pa.array([team_state.TEAM, team_state.BASE, team_state.INFO])
    caches = pa.array(sorted(life_stream.CACHES))
    slots = pa.array([*lives.handles, *_game_signals(lives)])
    participants = selection(roster.build)
    paths = pa.array(sorted({g for g, _ in routes}))
    handles = pa.array(sorted({h for _, h in routes}))

    def by_name(name):
        return pc.or_kleene(pc.match_substring_regex(name, functions), pc.is_in(name, labels))

    def mask(batch):
        named = text_mask(batch, "field_name", by_name)
        team = text_mask(batch, "group_path", pc.is_in, groups)
        game = pc.and_(text_mask(batch, "group_path", pc.is_in, caches), pc.is_in(batch["handle"], slots))
        routed = pc.and_(text_mask(batch, "group_path", pc.is_in, paths), pc.is_in(batch["handle"], handles))
        return pc.or_kleene(pc.or_kleene(named, team), pc.or_kleene(game, pc.or_kleene(routed, participants(batch))))

    return mask


class _Combat(Combat):
    """Keep compact links to damage rows. Do not copy account or raw windows."""

    def __init__(self, roster, reject):
        super().__init__(roster, None)
        self.fail = reject
        self.links_by_hit = {}
        self.scores = []

    def emit(self, name, row):
        self.counts[name] += 1
        if (status := row.get("status", "decoded")) != "decoded":
            self.reject(status)
            key = {"history": "physical_row_ordinal", "death_events": "event_row_ordinal"}.get(name)
            self.fail(name, status, row[key or "first_row_ordinal"])
        elif name == "deaths":
            self.links_by_hit[row["first_row_ordinal"]] = row
        elif name == "scores":
            self.scores.append(row)


class Match:
    """Independent populations joined only after their input windows have passed."""

    def __init__(self, export, *, buffer_bytes=16 << 20):
        manifest = load_manifest(export)
        self.roster = roster = combat_stream.roster(export, manifest)
        self.rejections, self.reasons = [], Counter()
        self.counts = Counter()
        self.rounds, counts, problems = extract_rounds.build(export)
        if problems:
            raise WireError("round_evidence")
        self.counts["started_rounds"] = len(self.rounds)
        self.counts["played_rounds"] = counts["RoundResults joined to a played round"]
        self.counts["started_awards"] = counts["RoundResults awards at a started index"]
        self.counts["unknown_results"] = counts["starts without a known result"]
        self.counts["awarded_unplayed"] = counts["RoundResults awarded, not played"]
        events = list(event_rows(export))
        self.starts = Rounds(events).starts
        self._check_events(events)
        self.participants = Participants(manifest, self.starts, {None: roster.declared}, {None: roster.actors})
        self.penalties = defaultdict(list)
        self.teams = roster.teams
        lives = life_stream.Stream(roster)
        self.signals = defaultdict(list)
        self.combat = _Combat(roster, self._reject)
        routes = _routes(roster, lives, self.teams)
        pending = PendingTuples(_mask(roster, lives, routes), FIELDS, limit_bytes=buffer_bytes)
        self.combat.read(export, pending, events=events, include_teams=False)
        with closing(pending.dict_rows(export / "fields.parquet")) as rows:
            self._read_fields(rows, lives, routes)
        self.combat.ledger()
        self.counts["rejected"] = len(self.rejections)
        self.counts = closed_counts(self.counts, COUNTS)

    def _reject(self, source, status, ordinal):
        self.rejections.append({"source": source, "status": status, "row_ordinal": ordinal})
        self.reasons[source + "." + status] += 1

    def _check_events(self, events):
        if len(self.rounds) != len(self.starts):
            raise WireError("played_rounds")
        previous = None
        for item, start in zip(self.rounds, self.starts):
            if (item["round_number"] != start["round"] or item["start_ms"] is None
                    or abs(item["start_ms"] - start["time_ms"]) > 1):
                raise WireError("round_clock")
            times = [item[key] for key in ("reset_ms", "start_ms", "buy_end_ms", "post_round_ms")
                     if item[key] is not None]
            if times != sorted(times) or previous is not None and times[0] <= previous:
                raise WireError("round_phase_order")
            previous = times[-1]
        expected = Counter((name, r[column]) for r in self.rounds
                           for name, column in extract_rounds.SPIKE_COLUMNS.items() if r[column] is not None)
        self.objectives = {}
        self.ultimates = []
        for i, row in enumerate(events):
            group = event_candidate(row, *extract_rounds.SPIKE_COLUMNS, "characterUltimateUsed", "switchTeams")
            if group is None:
                continue
            if event_issue(row, group):
                raise WireError("objective_event" if group in extract_rounds.SPIKE_COLUMNS else "activity_event")
            if group == "characterUltimateUsed":
                self.ultimates.append({"event_row_ordinal": i, "time_ms": row["time1"], "word0": row["word0"]})
                continue
            if group == "switchTeams":
                self.counts["switch_events"] += 1
                continue
            key = group, row["time1"]
            if key in self.objectives:
                raise WireError("duplicate_objective")
            self.objectives[key] = i
        if Counter(self.objectives.keys()) != expected:
            raise WireError("objective_round")
        self.counts["objective_events"] = len(self.objectives)
        group_payloads(events, self.ultimates)
        self.counts["ultimate_events"] = len(self.ultimates)

    def _read_fields(self, rows, lives, routes):
        signals = []
        h = self.participants.handle
        game = _game_signals(lives)
        for i, row in rows:
            require_field_clock(i, row)
            name, group, slot = row["field_name"] or "", row["group_path"], row["handle"]
            expected = game.get(slot) if group in life_stream.CACHES else routes.get((group, slot))
            if expected and name != expected and not (expected in wire.PARAMETERS and name.startswith(expected + ".")):
                self._reject("fields", "declaration_name", i)
                continue
            if (name == PARENT[0] or row["compatible_checksum"] == PARENT[1]
                    or group in team_state.GAME and slot == h):
                parent = self.participants.observe(i, row)
                self.counts["participant_updates"] += 1
                if parent["status"] != "decoded":
                    self._reject("participants", parent["status"], i)
                for change in parent["changes"] or ():
                    if change["penalized_players"] is not None:
                        self.penalties[change["round"]].append(
                            {"row_ordinal": i, "time_ms": row["time_ms"], "players": change["penalized_players"]})
            elif team_state.relevant(row):
                entry = self.teams.observe(i, row)
                self.counts["team_writes"] += 1
                if entry["status"] != "decoded":
                    self._reject("teams", entry["status"], i)
            elif name.startswith(life_stream.ROUTES) or group in life_stream.CACHES and slot in lives.handles:
                lives.rows.append((i, row))
            elif name in wire.PROPERTIES or name.startswith(tuple(wire.PARAMETERS)):
                if name != "bShouldDisplayCeremony" or group in wire.CLUTCH:
                    signals.append((i, row))
        self.participant_counts = self.participants.finish()
        for event in self.starts:
            if event["round"] not in self.participants.rounds:
                self._reject("participants", "missing_round_number", event["event_row_ordinal"])
        self.life = []
        for call in lives.calls():
            self.counts["life_calls"] += 1
            if call["status"] != "decoded":
                self._reject("life", call["status"], call["first_row_ordinal"])
            else:
                self.life.append({key: call[key] for key in
                                  ("function", "time_ms", "packet_id", "first_row_ordinal", "last_row_ordinal",
                                   "target", "caster", "self_revive", "recovers_instantly") if key in call})
        for group in wire.calls(signals):
            try:
                record = wire.decode(self.roster, group)
            except WireError as error:
                self._reject("signals", str(error), group[0][0])
                continue
            name = record["name"]
            self.signals[name].append(record)
            self.counts[OBSERVATIONS[name]] += 1
            if name == wire.ALARM:
                self.counts["sighting_lists"] += record["sightings"] is not None
                self.counts["sightings"] += len(record["sightings"] or ())
            elif name == wire.KILL:
                self.counts["controlled_notifications"] += record["controlled_pawn"]
            elif name == wire.END:
                self.counts["match_point_lists"] += record["teams_on_match_point"] is not None
