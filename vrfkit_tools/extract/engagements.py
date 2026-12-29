"""Round contact, kill, trade, ceremony and last-player evidence."""
from __future__ import annotations

from bisect import bisect_right
from collections import Counter, defaultdict
from operator import itemgetter

from ..parquet import Export, engagement_evidence, tactical_rounds as tactics, tactical_ultimates as ultimates
from ..parquet.match_context import Match, OBJECTIVES
from ..parquet.roster import Roster
from ..parquet.tactical_signals import ACTIVE, ALARM, END, KILL, PHASE
from . import rounds
from ._model import Report
from .combat import Combat

OUTPUTS = ("contacts", "rounds", "trades", "signals", "scoreboard", "ultimate_events", "rejections")
GAPS = ("unbounded", "lineup", "body_change", "team_change", "simultaneous_life", "unknown_player",
        "temporary_death", "life_sequence", "unlinked_death", "no_live_damage")
METRICS = """
rejected analysis_withheld incomplete_live_window missing_buy_lineup unresolved_starting_team
unresolved_starting_body started_awards played_surrenders first_contacts tied_first_contacts unresolved_first_contacts
opening_kills tied_opening_kills comparable_openings first_pair_openings first_damager_openings opening_trades
known_plant_lineups unknown_plant_lineups unresolved_openings opening_team_wins same_tick_replies ambiguous_replies
reply_team_or_self reply_unknown_team reply_life_break late_damage_for_live_death last_player_windows
last_player_unknown clutch_ceremonies unresolved_clutch_player observed_plants observed_retakes
plants_without_known_winner unlinked_transitions rounds_without_combat scoreboard_disagreements scoreboard_tails
side_score_disagreements side_score_unknown side_score_tails
""".split()
COUNTS = (*OUTPUTS, *METRICS, *engagement_evidence.COUNTS, *ultimates.COUNTS, *("last_player_" + gap for gap in GAPS))


def _only(items):
    it = iter(items)
    first = next(it, None)
    return first if next(it, None) is None else None


def _clutch(signals, choice):
    def witness(property_name):
        return _only(row for row in signals[property_name] if row["time_ms"] == choice["time_ms"]
                     and row["actor_net_guid"] == choice["value"])

    player = witness("ClutchPlayer")
    flag = witness("bShouldDisplayCeremony")
    if not (flag and player and flag["packet_id"] == player["packet_id"] and flag["value"] and player["value"]):
        return None
    return dict(player_state_net_guid=player["value"], player_row_ordinal=player["first_row_ordinal"],
                flag_row_ordinal=flag["first_row_ordinal"], choice_row_ordinal=choice["first_row_ordinal"])


def plant_outcome(item, winner):
    planted = item["plant_ms"]
    if planted is None:
        return None
    if winner == "defender" and item["defuse_ms"] is not None and item["defuse_ms"] > planted:
        return "defender_defuse"
    return {"defender": "defender_win", "attacker": "attacker_win"}.get(winner)


def _first(candidates, *, enemy, time, counts, tied, unresolved, blocked=False):
    ids = tactics.first([r for r in candidates if r[enemy]], time)
    counts[tied] += len(ids) > 1
    leader = _only(r for r in candidates if r["damage_row_ordinal"] in ids)
    if blocked or any(r[enemy] is None and (not leader or r[time] <= leader[time]) for r in candidates):
        counts[unresolved] += 1
        leader = None
    return ids, leader


def _openings(item, contacts, kills, counts, gap, trades):
    positive = [r for r in contacts if r["live_damage"] and r["damage_taken"] > 0]
    damage, first = _first(positive, enemy="enemy_damage", time="time_ms", counts=counts,
                           tied="tied_first_contacts", unresolved="unresolved_first_contacts")
    deaths, opening = _first(kills, enemy="enemy_kill", time="death_ms", counts=counts,
                             tied="tied_opening_kills", unresolved="unresolved_openings", blocked=gap)
    counts["first_contacts"] += first is not None
    counts["opening_kills"] += opening is not None
    pair = damager = trade = won = None
    if opening:
        trade = _only(r for r in trades if r["first_damage_row_ordinal"] == opening["damage_row_ordinal"])
        counts["opening_trades"] += trade is not None
        team = opening["killer_team"]
        if item["has_played_result"] and item["winning_team"] in tactics.SIDES and team in tactics.SIDES:
            won = item["winning_team"] == team
        counts["opening_team_wins"] += won is True
        if first:
            counts["comparable_openings"] += 1
            pair = {first["damager"], first["victim"]} == {opening["killer"], opening["victim"]}
            if pair:
                damager = first["damager"] == opening["killer"]
                counts["first_pair_openings"] += 1
                counts["first_damager_openings"] += damager
    return dict(first_enemy_damage_rows=damage, first_contact_ms=first and first["time_ms"],
                first_contact_damager=first and first["damager"], first_contact_victim=first and first["victim"],
                opening_enemy_kill_rows=deaths, opening_death_ms=opening and opening["death_ms"],
                opening_killer=opening and opening["killer"], opening_victim=opening and opening["victim"],
                opening_team=opening and opening["killer_team"], opening_team_won=won,
                first_contact_pair_opened=pair, first_contact_damager_opened=damager,
                opening_trade_player=trade and trade["reply_player"], opening_trade_delay_ms=trade and trade["delay_ms"])


class Analysis:
    def __init__(self, match: Match):
        self.match = match
        self.counts = Counter(dict.fromkeys(COUNTS, 0))
        self.rows = {key: [] for key in OUTPUTS}
        self.rows["rejections"] = match.rejections
        self.counts["rejected"] = len(match.rejections)
        self.counts["analysis_withheld"] = int(bool(match.rejections))
        if not match.rejections:
            self._analyze()
        for key, records in self.rows.items():
            self.counts[key] = len(records)
        self.counts["played_surrenders"] = self.counts["started_awards"]

    def _analyze(self):
        match = self.match
        self.boundaries = [item["reset_ms"] if item["reset_ms"] is not None else item["start_ms"] for item in match.rounds]
        self.ultimates = ultimates.Ultimates(match, self.number, self.counts)
        self.rows["ultimate_events"] = self.ultimates.events
        self.by_round, self.life, self.phases, self.chosen = (defaultdict(list) for _ in range(4))
        self.missing = set()
        evidence = engagement_evidence.Evidence(match, self.counts)
        self._contacts(evidence)
        for record in match.life:
            self.life[self.number(record["time_ms"])].append(record)
        self._signals(evidence)
        self._scoreboard()
        self.counts["unlinked_transitions"] = len(match.signals[END])
        self.rows["rounds"] = [self._round(item) for item in match.rounds]

    def number(self, stamp):
        return bisect_right(self.boundaries, stamp) - 1

    def _live(self, stamp):
        index = self.number(stamp)
        return index if index >= 0 and tactics.live(self.match.rounds[index], stamp) else None

    def _contacts(self, evidence):
        for hit in self.match.combat.hits:
            n = self.number(hit["time_ms"])
            contact = evidence.contact(hit, self.match.rounds[n] if n >= 0 else None)
            if not contact:
                continue
            self.rows["contacts"].append(contact)
            self.by_round[n].append(contact)
            if not contact["fatal"] or contact["live_kill"]:
                continue
            if contact["live_damage"]:
                self.missing.add(n)
            elif contact["death_ms"] is not None:
                source = self._live(contact["death_ms"])
                if source is not None:
                    self.counts["late_damage_for_live_death"] += 1
                    self.missing.add(source)
        evidence.unmatched()
        for event in self.match.combat.streams["death_events"]:
            if event["event_row_ordinal"] not in evidence.events:
                n = self._live(event["time1"])
                if n is not None:
                    self.missing.add(n)

    def _signals(self, evidence):
        for name, calls in self.match.signals.items():
            for row in calls:
                t, i = row["time_ms"], row["first_row_ordinal"]
                if name == PHASE:
                    self.phases[row["value"], t].append(row)
                elif name == "ChosenCeremonyForRound" and row["value"]:
                    self.chosen[self.number(t)].append(row)
                elif name == ACTIVE:
                    row = self.ultimates.flags[i]
                elif name in (KILL, ALARM):
                    row = dict(row, damage_row_ordinal=evidence.links[name].get(i))
                self.rows["signals"].append(row)
        self.rows["signals"].sort(key=itemgetter("first_row_ordinal"))

    def _scoreboard(self):
        self.rows["scoreboard"] = self.match.combat.streams["scores"]
        for record in self.rows["scoreboard"]:
            self.counts["scoreboard_disagreements"] += record["candidate_agrees"] is False
            if record["score_row_ordinal"] is None:
                self.counts["scoreboard_tails"] += 1
                self.counts["side_score_tails"] += len(record["side_row_ordinals"])
            else:
                self.counts["side_score_disagreements"] += record["side_agrees"] is False
                self.counts["side_score_unknown"] += record["side_agrees"] is None

    def _round(self, item):
        match, counts = self.match, self.counts
        n = item["round_number"]
        phase = _only(self.phases[4, item["buy_end_ms"]])
        players = tactics.lineup(match, phase)
        counts["missing_buy_lineup"] += phase is None
        counts["unresolved_starting_team"] += sum(p["team"] is None for p in players)
        counts["unresolved_starting_body"] += sum(p["body"] is None for p in players)
        counts["started_awards"] += item["score_award"] is True
        counts["incomplete_live_window"] += phase is None or item["post_round_ms"] is None
        contacts = self.by_round[n]
        counts["rounds_without_combat"] += not contacts
        kills = [r for r in contacts if r["fatal"] and r["live_kill"]]
        life = [r for r in self.life[n] if tactics.live(item, r["time_ms"])]
        missing = n in self.missing
        trades = [] if missing else tactics.trades(kills, life, counts)
        self.rows["trades"].extend(trades)
        openings = _openings(item, contacts, kills, counts, missing, trades)
        gap = "unlinked_death" if missing else tactics.life_gaps(match, item, players)
        if not gap and not any(r["live_damage"] for r in contacts):
            gap = "no_live_damage"
        pressure = tactics.pressure(item, players, kills, life, gap, counts)
        award = None
        if item["ceremony"] == "ClutchCeremony_C":
            counts["clutch_ceremonies"] += 1
            chosen = _only(self.chosen[n])
            if chosen and chosen["ceremony"] == item["ceremony"]:
                award = _clutch(match.signals, chosen)
            counts["unresolved_clutch_player"] += award is None
        transition = _only(r for r in match.signals[END] if r["new_round_number"] == n and r["time_ms"] == item["reset_ms"])
        counts["unlinked_transitions"] -= transition is not None
        objectives = {k: match.objectives.get((name, item[k])) for name, k in OBJECTIVES.items()}
        outcome = plant_outcome(item, item["winning_role"] if item["has_played_result"] else None)
        counts["observed_plants"] += item["plant_ms"] is not None
        counts["observed_retakes"] += outcome == "defender_defuse"
        counts["plants_without_known_winner"] += item["plant_ms"] is not None and outcome is None
        return {**item, **openings, **pressure, **self.ultimates.rounds[n],
                "objective_event_ordinals": objectives, "post_plant_outcome": outcome,
                "transition_to_round": transition, "penalty_updates": match.penalties[n],
                "start_event_ordinal": match.starts[n]["event_row_ordinal"],
                "buy_end_row_ordinal": phase and phase["first_row_ordinal"],
                "players_at_buy_end": players, "life_changes": life, "clutch_award": award,
                "trades": len(trades), "live_deaths": len(kills), "unlinked_live_death": missing,
                "live_enemy_kills": sum(k["enemy_kill"] is True for k in kills)}

    def report(self) -> Report:
        metadata = dict(trade_window_ms=tactics.TRADE_MS, ultimate_window_ms=ultimates.WINDOW_MS,
                        source_counts=self.match.counts, participant_counts=self.match.participant_counts,
                        rejection_reasons=self.match.reasons)
        return Report(self.rows, self.counts, metadata, problems=tuple(sorted(self.match.reasons)))


def analyze(source: Export) -> Analysis:
    return Analysis(Match(source, rounds=rounds.build(source), combat=Combat(Roster.read(source))))


def build(source: Export) -> Report:
    return analyze(source).report()
