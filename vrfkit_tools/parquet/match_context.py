"""A shared match timeline for body damage, team, objective and life histories."""
from __future__ import annotations

from collections import Counter, defaultdict

from ..wire import WireError, require_u32_keys
from . import life_stream, round_participants, tactical_signals as signals, team_state
from .events import event_candidate, event_issue, event_rows, round_starts
from .reader import Export, FieldScan, group_slots, union
from .ultimate_points import group_payloads

OBJECTIVES = {"spikePlanted": "plant_ms", "spikeExploded": "explode_ms", "spikeDefused": "defuse_ms"}
ROUND_COUNTERS = {"played_rounds": "RoundResults joined to a played round",
                  "started_awards": "RoundResults awards at a started index",
                  "unknown_results": "starts without a known result",
                  "awarded_unplayed": "RoundResults awarded, not played"}
OBSERVED = {signals.ACTIVE: "ultimate_writes", signals.PHASE: "phases", signals.END: "end_round_calls",
            signals.KILL: "notification_calls", signals.ALARM: "alarm_calls", "Score": "score_writes",
            "PlayerScoreComponent": "score_bindings", "ChosenCeremonyForRound": "ceremony_writes",
            "ClutchPlayer": "clutch_player_writes", "bShouldDisplayCeremony": "clutch_flags"}
COUNTERS = ("started_rounds", *ROUND_COUNTERS, "objective_events", "switch_events", "ultimate_events",
            "team_writes", "life_calls", "participant_updates", *OBSERVED.values(), "match_point_lists",
            "controlled_notifications", "sighting_lists", "sightings", "rejected")
LIFE_KEYS = ("function", "time_ms", "packet_id", "first_row_ordinal", "last_row_ordinal",
             "target", "caster", "self_revive", "recovers_instantly")


def _routes(roster, life):
    result = life.reference_slots.copy()
    for path, entries in roster.teams.decoder.slots.items():
        result.update({(path, h): name for h, (name, _) in entries.items()})
    for path, entries in roster.declared.items():
        for slot, (name, _) in entries.items():
            domains = signals.PROPERTIES[name][0] if name in signals.PROPERTIES else ()
            if path in domains or name == signals.KILL and path.endswith(signals.CACHE):
                result[path, slot] = name
    return result


def _fields(scan, life):
    routes = _routes(life.roster, life)
    calls = {4: signals.ALARM, 14: signals.END, 23 if life.reset == 31 else 25: signals.PHASE}
    selected = union(group_slots(life_stream.CACHES, (*calls, *life.handles)),
                     group_slots({g for g, _ in routes}, {h for _, h in routes}),
                     round_participants.selection(life.roster.build))
    records = scan.defer((*signals.PROPERTIES, *team_state.GAME_NAMES, "AssignedTeamState"),
                         groups=(team_state.BASE, team_state.TEAM, team_state.INFO),
                         prefixes=(*signals.PARAMETERS, *life_stream.ROUTES), mask=selected)
    return _validated(records, routes, calls)


def _validated(records, routes, calls):
    for i, row in records:
        require_u32_keys(i, row, "fields", "packet_id", "time_ms")
        path, h = row["group_path"], row["handle"]
        name = row["field_name"] or ""
        expected = calls.get(h) if path in life_stream.CACHES else routes.get((path, h))
        valid = not expected or name == expected or expected in signals.PARAMETERS and name.startswith(expected + ".")
        yield i, row, valid


class Match:
    """Populate the independent histories before resolving any tactical claims."""

    def __init__(self, source: Export, *, rounds, combat):
        self.combat, self.roster = combat, combat.roster
        self.teams = self.roster.teams
        self.counts = Counter(dict.fromkeys(COUNTERS, 0))
        self.reasons, self.rejections = Counter(), []
        if rounds.problems:
            raise WireError("round_evidence")
        self.rounds = rounds.records
        self.counts["started_rounds"] = len(self.rounds)
        for metric, key in ROUND_COUNTERS.items():
            self.counts[metric] = rounds.counts.get(key, 0)
        events = event_rows(source)
        self.starts = round_starts(events)
        self.objectives, self.ultimates = {}, []
        self._timeline(events)
        self.penalties, self.signals = defaultdict(list), defaultdict(list)
        self.participants = round_participants.Participants(source.info, self.starts,
                                                          {None: self.roster.declared}, {None: self.roster.actors})
        self.life = []
        scan = FieldScan(source)
        life = life_stream.Stream(self.roster)
        selected = _fields(scan, life)
        combat.read(source, events=events, compact=self._reject, scan=scan)
        self._scan(selected, life)
        combat.link()
        self.counts["rejected"] = len(self.rejections)

    def _reject(self, section, reason, i):
        self.rejections.append(dict(source=section, status=reason, row_ordinal=i))
        self.reasons[section + "." + reason] += 1

    def _timeline(self, events):
        if len(self.starts) != len(self.rounds):
            raise WireError("played_rounds")
        previous = None
        expected = Counter()
        for record, start in zip(self.rounds, self.starts, strict=True):
            if (record["round_number"] != start["round"] or record["start_ms"] is None
                    or abs(start["time_ms"] - record["start_ms"]) > 1):
                raise WireError("round_clock")
            bounds = [record[k] for k in ("reset_ms", "start_ms", "buy_end_ms", "post_round_ms") if record[k] is not None]
            if sorted(bounds) != bounds or previous is not None and previous >= bounds[0]:
                raise WireError("round_phase_order")
            previous = bounds[-1]
            expected.update((group, record[key]) for group, key in OBJECTIVES.items() if record[key] is not None)
        for i, row in enumerate(events):
            name = event_candidate(row, *OBJECTIVES, "characterUltimateUsed", "switchTeams")
            if name is None:
                continue
            if event_issue(row, name):
                raise WireError("objective_event" if name in OBJECTIVES else "activity_event")
            if name == "characterUltimateUsed":
                self.ultimates.append(dict(event_row_ordinal=i, time_ms=row["time1"], word0=row["word0"]))
            elif name == "switchTeams":
                self.counts["switch_events"] += 1
            elif self.objectives.setdefault((name, row["time1"]), i) != i:
                raise WireError("duplicate_objective")
        if expected != Counter(self.objectives.keys()):
            raise WireError("objective_round")
        group_payloads(events, self.ultimates)
        self.counts.update(objective_events=len(self.objectives), ultimate_events=len(self.ultimates))

    def _participants(self, i, row):
        self.counts["participant_updates"] += 1
        entry = self.participants.observe(i, row)
        if entry["status"] != "decoded":
            self._reject("participants", entry["status"], i)
        for edit in entry["changes"] or ():
            players = edit["penalized_players"]
            if players is not None:
                self.penalties[edit["round"]].append(dict(row_ordinal=i, time_ms=row["time_ms"], players=players))

    def _scan(self, selected, life):
        pending = []
        for i, row, valid in selected:
            name = row["field_name"] or ""
            if not valid:
                self._reject("fields", "declaration_name", i)
            elif self.participants.candidate(row):
                self._participants(i, row)
            elif team_state.relevant(row):
                self.counts["team_writes"] += 1
                item = self.teams.observe(i, row)
                if item["status"] != "decoded":
                    self._reject("teams", item["status"], i)
            elif life.selected(row):
                life.rows.append((i, row))
            elif name in signals.PROPERTIES or name.startswith(tuple(signals.PARAMETERS)):
                if name != "bShouldDisplayCeremony" or row["group_path"] in signals.CLUTCH:
                    pending.append((i, row))
        self.participant_counts = self.participants.finish()
        for start in self.starts:
            if start["round"] not in self.participants.rounds:
                self._reject("participants", "missing_round_number", start["event_row_ordinal"])
        for call in life.calls():
            self.counts["life_calls"] += 1
            if call["status"] == "decoded":
                self.life.append({k: call[k] for k in LIFE_KEYS if k in call})
            else:
                self._reject("life", call["status"], call["first_row_ordinal"])
        for run in signals.calls(pending):
            try:
                record = signals.decode(self.roster, run)
            except WireError as exc:
                self._reject("signals", str(exc), run[0][0])
                continue
            label = record["name"]
            self.signals[label].append(record)
            self.counts[OBSERVED[label]] += 1
            if label == signals.END:
                self.counts["match_point_lists"] += record["teams_on_match_point"] is not None
            elif label == signals.ALARM:
                self.counts["sighting_lists"] += record["sightings"] is not None
                self.counts["sightings"] += len(record["sightings"] or ())
            elif label == signals.KILL:
                self.counts["controlled_notifications"] += record["controlled_pawn"]
