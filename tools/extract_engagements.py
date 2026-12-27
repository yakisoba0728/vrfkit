"""Extract player-body contacts, opening kills, trades and last-player intervals.

Keep combat score, kill notification, death sighting and life-call witnesses
independent. Only an observed buy end, post-round phase and an unambiguous
death event admit a fatal call to live-round kill statistics. Every input
rejection is recorded and prevents publication of derived conclusions.
"""
from __future__ import annotations

from bisect import bisect_right
from collections import Counter, defaultdict
from operator import itemgetter

from atomic_io import report_hashes, run_report_cli, staged_output, write_streams
from domain_report import closed_counts, source_files
from engagement_evidence import COUNTS as DAMAGE_COUNTS, Evidence
from extract_rounds import SPIKE_COLUMNS
from match_context import INPUTS, Match
import tactical_rounds as tactics
from tactical_signals import ACTIVE, ALARM, END, KILL, PHASE
import tactical_ultimates as ultimates

OUTPUTS = ("contacts", "rounds", "trades", "signals", "scoreboard", "ultimate_events", "rejections")
GAPS = ("unbounded", "lineup", "body_change", "team_change", "simultaneous_life", "unknown_player", "temporary_death",
        "life_sequence", "unlinked_death", "no_live_damage")
COUNTS = (*OUTPUTS, *DAMAGE_COUNTS, *ultimates.COUNTS, "rejected", "analysis_withheld", "incomplete_live_window",
          "missing_buy_lineup", "unresolved_starting_team", "unresolved_starting_body", "started_awards", "played_surrenders",
          "first_contacts", "tied_first_contacts", "unresolved_first_contacts",
          "opening_kills", "tied_opening_kills", "comparable_openings", "first_pair_openings",
          "first_damager_openings", "opening_trades", "known_plant_lineups", "unknown_plant_lineups",
          "unresolved_openings", "opening_team_wins", "same_tick_replies", "ambiguous_replies",
          "reply_team_or_self", "reply_unknown_team", "reply_life_break", "late_damage_for_live_death",
          "last_player_windows", "last_player_unknown",
          *("last_player_" + reason for reason in GAPS), "clutch_ceremonies", "unresolved_clutch_player",
          "observed_plants", "observed_retakes", "plants_without_known_winner", "unlinked_transitions",
          "rounds_without_combat", "scoreboard_disagreements", "scoreboard_tails",
          "side_score_disagreements", "side_score_unknown", "side_score_tails")


def _single(rows):
    return rows[0] if len(rows) == 1 else None


def _clutch(signals, chosen):
    """Look for the player and flag on the chosen actor at the ceremony tick.

    These are different channels. A matching row can precede or follow
    ChosenCeremonyForRound. Never reach back to a previous round's player.
    """
    def at(name):
        return _single([r for r in signals[name] if r["actor_net_guid"] == chosen["value"]
                        and r["time_ms"] == chosen["time_ms"]])

    player, flag = at("ClutchPlayer"), at("bShouldDisplayCeremony")
    if (player and flag and flag["value"] and player["value"]
            and player["packet_id"] == flag["packet_id"]):
        return {"player_state_net_guid": player["value"], "player_row_ordinal": player["first_row_ordinal"],
                "flag_row_ordinal": flag["first_row_ordinal"], "choice_row_ordinal": chosen["first_row_ordinal"]}
    return None


def _winner(item, team, *, confirmed=True):
    if confirmed and not item.get("has_played_result", True):
        return None
    winner = item["winning_team"]
    return team == winner if winner in tactics.SIDES and team in tactics.SIDES else None


def plant_outcome(item, winner):
    if item["plant_ms"] is None:
        return None
    if item["defuse_ms"] is not None and item["defuse_ms"] > item["plant_ms"] and winner == "defender":
        return "defender_defuse"
    return {"attacker": "attacker_win", "defender": "defender_win"}.get(winner)


def _objective(item, counts):
    planted = item["plant_ms"] is not None
    winner = item["winning_role"] if item.get("has_played_result", True) else None
    outcome = plant_outcome(item, winner)
    counts["observed_plants"] += planted
    counts["plants_without_known_winner"] += planted and outcome is None
    counts["observed_retakes"] += outcome == "defender_defuse"
    return outcome


def _opening_pair(contact, opening, trades, counts):
    """Compare two credited pairs without ordering the damage and event clocks."""
    paired = damager = trade = None
    if contact and opening:
        counts["comparable_openings"] += 1
        paired = {contact["damager"], contact["victim"]} == {opening["killer"], opening["victim"]}
        if paired:
            damager = contact["damager"] == opening["killer"]
            counts["first_pair_openings"] += 1
            counts["first_damager_openings"] += damager
    if opening:
        trade = _single([t for t in trades if t["first_damage_row_ordinal"] == opening["damage_row_ordinal"]])
        counts["opening_trades"] += trade is not None
    return {"first_contact_ms": contact["time_ms"] if contact else None,
            "first_contact_victim": contact["victim"] if contact else None,
            "opening_death_ms": opening["death_ms"] if opening else None,
            "first_contact_pair_opened": paired, "first_contact_damager_opened": damager,
            "opening_trade_player": trade["reply_player"] if trade else None,
            "opening_trade_delay_ms": trade["delay_ms"] if trade else None}


def _openings(item, contacts, kills, counts, missing, trades=()):
    positive = [r for r in contacts if r["live_damage"] and r["damage_taken"] > 0]
    damage = tactics.first([r for r in positive if r["enemy_damage"]], "time_ms")
    contact = _single([r for r in positive if r["damage_row_ordinal"] in damage])
    counts["tied_first_contacts"] += len(damage) > 1
    if any(r["enemy_damage"] is None and (not contact or r["time_ms"] <= contact["time_ms"]) for r in positive):
        counts["unresolved_first_contacts"] += 1
        contact = None
    counts["first_contacts"] += contact is not None
    opening = tactics.first([r for r in kills if r["enemy_kill"]], "death_ms")
    candidate = _single([r for r in kills if r["damage_row_ordinal"] in opening])
    if len(opening) > 1:
        counts["tied_opening_kills"] += 1
    if missing or any(k["enemy_kill"] is None and
                      (not candidate or k["death_ms"] <= candidate["death_ms"]) for k in kills):
        counts["unresolved_openings"] += 1
        candidate = None
    won = _winner(item, candidate["killer_team"]) if candidate else None
    counts["opening_kills"] += candidate is not None
    counts["opening_team_wins"] += won is True
    return {**_opening_pair(contact, candidate, trades, counts),
            "first_enemy_damage_rows": damage, "first_contact_damager": contact["damager"] if contact else None,
            "opening_enemy_kill_rows": opening,
            "opening_killer": candidate["killer"] if candidate else None,
            "opening_victim": candidate["victim"] if candidate else None,
            "opening_team": candidate["killer_team"] if candidate else None, "opening_team_won": won}


class Analysis:
    def __init__(self, match):
        self.match = match
        self.counts = Counter()
        self.rows = {name: [] for name in OUTPUTS}
        self.rows["rejections"] = match.rejections
        self.counts["rejected"] = len(match.rejections)
        if match.rejections:
            self.counts["analysis_withheld"] = 1
        else:
            self._run(match)
        self.counts.update({name: len(rows) for name, rows in self.rows.items()})
        self.counts["played_surrenders"] = self.counts["started_awards"]
        self.counts = closed_counts(self.counts, COUNTS)

    def _run(self, match):
        boundaries = [r["reset_ms"] if r["reset_ms"] is not None else r["start_ms"] for r in match.rounds]

        def number(time):
            return bisect_right(boundaries, time) - 1

        self.ultimates = ultimates.Ultimates(match, number, self.counts)
        self.rows["ultimate_events"] = self.ultimates.events
        self.by_round = defaultdict(list)
        self.phases = defaultdict(list)
        self.chosen = defaultdict(list)
        self.life = defaultdict(list)
        self.missing = set()
        evidence = Evidence(match, self.counts)
        for hit in match.combat.hits:
            n = number(hit["time_ms"])
            contact = evidence.contact(hit, match.rounds[n] if n >= 0 else None)
            if contact:
                self.rows["contacts"].append(contact)
                self.by_round[n].append(contact)
                if contact["fatal"] and not contact["live_kill"]:
                    if contact["live_damage"]:
                        self.missing.add(n)
                    elif (time := contact["death_ms"]) is not None:
                        source = number(time)
                        if source >= 0 and tactics.live(match.rounds[source], time):
                            self.counts["late_damage_for_live_death"] += 1
                            self.missing.add(source)
        evidence.unmatched()
        for events in match.combat.events.events.values():
            for i, time, _ in events:
                n = number(time)
                if i not in evidence.events and n >= 0 and tactics.live(match.rounds[n], time):
                    self.missing.add(n)
        for record in match.life:
            self.life[number(record["time_ms"])].append(record)
        for name, calls in match.signals.items():
            for signal in calls:
                t, i = signal["time_ms"], signal["first_row_ordinal"]
                if name == PHASE:
                    self.phases[signal["value"], t].append(signal)
                if name == "ChosenCeremonyForRound" and signal["value"]:
                    self.chosen[number(t)].append(signal)
                if name == ACTIVE:
                    signal = self.ultimates.flags[i]
                elif name in (KILL, ALARM):
                    signal = dict(signal, damage_row_ordinal=evidence.links[name].get(i))
                self.rows["signals"].append(signal)
        self.rows["signals"].sort(key=itemgetter("first_row_ordinal"))
        self.rows["scoreboard"] = match.combat.scores
        for record in self.rows["scoreboard"]:
            self.counts["scoreboard_disagreements"] += record["candidate_agrees"] is False
            self.counts["scoreboard_tails"] += record["score_row_ordinal"] is None
            if record["score_row_ordinal"] is None:
                self.counts["side_score_tails"] += len(record["side_row_ordinals"])
            else:
                self.counts["side_score_disagreements"] += record["side_agrees"] is False
                self.counts["side_score_unknown"] += record["side_agrees"] is None
        self.counts["unlinked_transitions"] = len(match.signals[END])
        for item in match.rounds:
            self.rows["rounds"].append(self._round(item))

    def _round(self, item):
        n = item["round_number"]
        match, counts = self.match, self.counts
        phase = _single(self.phases[4, item["buy_end_ms"]])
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
        trades = tactics.trades(kills, life, counts) if n not in self.missing else []
        openings = _openings(item, contacts, kills, counts, n in self.missing, trades)
        self.rows["trades"].extend(trades)

        gap = "unlinked_death" if n in self.missing else tactics.life_gaps(match, item, players)
        if not gap and not any(r["live_damage"] for r in contacts):
            gap = "no_live_damage"
        pressure = tactics.pressure(item, players, kills, life, gap, counts)
        choice = _single(self.chosen[n])
        award = None
        if item["ceremony"] == "ClutchCeremony_C":
            counts["clutch_ceremonies"] += 1
            if choice and choice["ceremony"] == item["ceremony"]:
                award = _clutch(match.signals, choice)
            counts["unresolved_clutch_player"] += award is None
        before = _single([r for r in match.signals[END] if r["new_round_number"] == n
                          and r["time_ms"] == item["reset_ms"]])
        counts["unlinked_transitions"] -= before is not None
        events = {column: match.objectives.get((name, item[column])) for name, column in SPIKE_COLUMNS.items()}
        return {**item, **openings, **pressure, **self.ultimates.rounds[n],
                "start_event_ordinal": match.starts[n]["event_row_ordinal"],
                "objective_event_ordinals": events, "post_plant_outcome": _objective(item, counts),
                "transition_to_round": before, "penalty_updates": match.penalties[n],
                "buy_end_row_ordinal": phase["first_row_ordinal"] if phase else None,
                "players_at_buy_end": players, "life_changes": life, "clutch_award": award,
                "trades": len(trades),
                "live_enemy_kills": sum(r["enemy_kill"] is True for r in kills),
                "live_deaths": len(kills), "unlinked_live_death": n in self.missing}


def write(stage, data, script):
    match = data.match
    write_streams(stage, **data.rows)
    return {"schema_version": 1, "replay_build": match.roster.build, "trade_window_ms": tactics.TRADE_MS,
            "ultimate_window_ms": ultimates.WINDOW_MS, "counts": data.counts, "rejection_reasons": match.reasons,
            "source_counts": match.counts, "participant_counts": match.participant_counts,
            **report_hashes(stage, source_files(script))}


def extract(export, out):
    return staged_output(export, out, INPUTS, lambda stage: write(stage, Analysis(Match(export)), __file__),
                         prefix=".engagements-")


def main(argv=None):
    return run_report_cli(__doc__, extract, "engagements", argv)


if __name__ == "__main__":
    raise SystemExit(main())
