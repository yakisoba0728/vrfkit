"""Independent checks for the confirmed-result schema and its receipted streams."""

from __future__ import annotations

import hashlib
import re
from collections import Counter
from collections.abc import Container

from ..core.errors import ConflictError
from ..core.privacy import PLAYED, TEAMS
from . import schema as s
from .aggregate_input import (
    MAX_CLOCK,
    OBJECTIVES,
    OPPONENT,
    Recording,
    array,
    canonical,
    check,
    counts,
    exact,
    header,
    ids,
    optional,
    phase,
    uint,
    unique,
)

_COUNTERS = (
    "played_rounds",
    "awarded_unplayed",
    "confirmed_played_rounds",
    "score_awards",
    "started_rounds",
    "started_awards",
    "unknown_results",
)
_LIVE = (
    "trades",
    "live_enemy_kills",
    "live_ultimate_true_runs",
    "live_ultimate_rises",
    "live_ultimate_events",
    "live_ultimate_matches",
    "live_distinct_ultimate_payloads",
)
_TOTALS = (
    "observed_plants",
    "observed_retakes",
    "plants_without_known_winner",
    "incomplete_live_window",
    "missing_buy_lineup",
    "unresolved_starting_team",
    "unresolved_starting_body",
    *_LIVE,
)


def _digests(data, keys):
    exact(data, keys)
    for digest in data.values():
        check(re.fullmatch("[0-9a-f]{64}", digest))


def receipt_info(receipt: dict, *, source_digests: Container[str]) -> str:
    exact(
        receipt,
        (
            "schema_version",
            "replay_build",
            "trade_window_ms",
            "ultimate_window_ms",
            "counts",
            "coverage",
            "rejection_reasons",
            "source_counts",
            "participant_counts",
            "source_sha256",
            "input_sha256_before",
            "input_sha256_after",
            "output_sha256",
        ),
    )
    build = header(receipt)
    check(uint(receipt["trade_window_ms"]) == 5000 and uint(receipt["ultimate_window_ms"]) == 100)
    check(receipt["rejection_reasons"] == {})
    _digests(receipt["input_sha256_before"], s.INPUTS)
    check(receipt["input_sha256_before"] == receipt["input_sha256_after"])
    _digests(receipt["output_sha256"], s.OUTPUTS)
    check(hashlib.sha256(canonical(receipt["source_sha256"])).hexdigest() in source_digests)
    c, source, participants = (receipt[name] for name in ("counts", "source_counts", "participant_counts"))
    for group, names in (
        (c, s.REPORT_COUNTS),
        (receipt["coverage"], s.COVERAGE),
        (source, s.SOURCE_COUNTS),
        (participants, s.PARTICIPANTS),
    ):
        counts(group, names)
    check(not any(c[k] for k in ("rejected", "analysis_withheld", "rejections")) and not source["rejected"])
    check(
        not any(
            participants[key]
            for key in (
                "rejected",
                "missing_round_numbers",
                "snapshots",
                "snapshot_round_numbers",
                "snapshot_references",
                "snapshot_before_main",
            )
        )
    )
    check(participants["updates"] == source["participant_updates"] > 0)
    check(
        participants["round_events"]
        == participants["round_numbers"]
        == source["started_rounds"]
        == c["rounds"]
        > 0
    )
    check(c["contacts"] == c["body_damage"] == c["damage_calls"] - c["non_body_damage"])
    check(c["ultimate_events"] == source["ultimate_events"])
    check(c["ultimate_events"] == c["distinct_ultimate_payloads"] + c["repeated_ultimate_payloads"])
    check(c["ultimate_events"] == c["live_ultimate_matches"] + c["unpaired_ultimate_events"])
    check(c["controlled_notifications"] == source["controlled_notifications"])
    check(c["signals"] == sum(source[key] for key in s.SIGNALS.values()))
    return build


def _players(players: list[dict], coverage: dict) -> None:
    seen: set[int] = set()
    for row in players:
        exact(row, s.PLAYER_COLUMNS)
        unique(seen, uint(row["player_state_net_guid"], MAX_CLOCK))
        check(row["team"] in (*TEAMS, None))
        for key, value in row.items():
            if key.startswith(("last_", "row_of_last_")) and key != "last_player_windows":
                check(value is None or type(value) is int)
            elif key in (
                "score_per_played_round",
                "score_per_confirmed_round",
                "enemy_damage_taken_by_targets",
            ):
                check(value is None or type(value) in (int, float))
            elif key != "team":
                uint(value)
    omissions = {
        "unknown_player_team": "team",
        "players_without_score": "last_score",
        "unknown_kill_counter": "last_kills",
        "unknown_death_counter": "last_deaths",
        "unknown_assist_counter": "last_assists",
    }
    for name, key in omissions.items():
        check(coverage[name] == sum(row[key] is None for row in players))


def summary(doc: dict, receipt: dict) -> dict[int, dict]:
    exact(
        doc,
        (
            "schema_version",
            "replay_build",
            "teams",
            "confirmed_teams",
            "players",
            "rounds",
            "counts",
            "coverage",
            *_COUNTERS,
        ),
    )
    check(header(doc) == header(receipt))
    for key in ("coverage", "counts"):
        check(canonical(doc[key]) == canonical(receipt[key]))
    for key in _COUNTERS:
        uint(doc[key])
    c, source, coverage = doc["counts"], receipt["source_counts"], doc["coverage"]
    total = len(array(doc["rounds"]))
    check(doc["played_rounds"] == doc["started_rounds"] == total == c["rounds"])
    check(doc["confirmed_played_rounds"] == source["played_rounds"])
    check(doc["started_awards"] == source["started_awards"] == c["started_awards"] == c["played_surrenders"])
    check(
        doc["score_awards"] == source["awarded_unplayed"] == doc["started_awards"] + doc["awarded_unplayed"]
    )
    check(doc["unknown_results"] == source["unknown_results"])
    check(total == doc["confirmed_played_rounds"] + doc["started_awards"] + doc["unknown_results"])
    check(coverage["players"] == len(array(doc["players"])))
    check(coverage["player_rounds"] == coverage["players"] * total)
    _players(doc["players"], coverage)
    compact = {}
    for row in doc["rounds"]:
        exact(row, (*s.SHARED, *s.COMPACT_ONLY))
        n = uint(row["round_number"])
        check(n < total and n not in compact)
        compact[n] = row
    return compact


def _outcome(r):
    if r["plant_ms"] is None:
        return None
    if r["winning_role"] == "defender" and r["defuse_ms"] is not None and r["defuse_ms"] > r["plant_ms"]:
        return "defender_defuse"
    return {"attacker": "attacker_win", "defender": "defender_win"}.get(r["winning_role"])


def _projection(row: dict, compact: dict) -> None:
    """Compare both the all-starts and confirmed projections, even when their flags agree."""
    played, award = row["result"] in PLAYED, row["result"] == "surrendered"
    check(row["has_played_result"] is (played if played or award else None))
    check(row["score_award"] is (award if played or award else None))
    if row["result_index"] is None:
        check(all(row[key] is None for key in ("result", "winning_team", "winning_role")))
    else:
        check(uint(row["result_index"]) == row["round_number"])
    opener, winner = row["opening_team"], row["winning_team"]
    opening_win = opener == winner if opener in TEAMS and winner in TEAMS else None
    outcome = _outcome(row)
    check(row["opening_team_won"] is (opening_win if played else None))
    check(row["post_plant_outcome"] == (outcome if played else None))
    for key in ("first_contact_pair_opened", "first_contact_damager_opened", "site_agrees_with_destination"):
        check(row[key] is None or type(row[key]) is bool)
    check(type(row["unlinked_live_death"]) is bool)
    optional(
        row,
        (
            "first_contact_ms",
            "opening_death_ms",
            "opening_trade_player",
            "first_contact_damager",
            "first_contact_victim",
            "opening_killer",
            "opening_victim",
        ),
        MAX_CLOCK,
    )
    if row["opening_trade_delay_ms"] is not None:
        check(uint(row["opening_trade_delay_ms"], 5000) > 0)
    transition = row["transition_to_round"] or {}
    penalties = array(row["penalty_updates"])
    projected = {key: row[key] for key in s.SHARED}
    projected.update(
        opening_team_won=opening_win,
        post_plant_outcome=outcome,
        confirmed_opening_team_won=row["opening_team_won"],
        confirmed_post_plant_outcome=row["post_plant_outcome"],
        clutch_player=(row["clutch_award"] or {}).get("player_state_net_guid"),
        transition_type=transition.get("type_code"),
        teams_on_match_point=transition.get("teams_on_match_point"),
        penalized_players=sorted({p for entry in penalties for p in entry["players"]}) if penalties else None,
    )
    check(canonical(projected) == canonical(compact))


def _objectives(row, events, observed):
    ordinals = row["objective_event_ordinals"]
    exact(ordinals, OBJECTIVES)
    for key in OBJECTIVES:
        check((ordinals[key] is None) == (row[key] is None))
        if ordinals[key] is not None:
            unique(events, uint(ordinals[key]))
            observed["objective_events"] += 1
    site = row["site_source"]
    check(site in (None, "property", "rpc", "both", "omitted", "ambiguous", "incomplete", "unreadable"))
    optional(row, ("observed_site_index",), 2)
    if site in ("property", "rpc", "both"):
        check(row["observed_site_index"] is not None and row["observed_site_index"] == row["plant_site"])
    else:
        check(row["observed_site_index"] is None and row["plant_site"] == (0 if site == "omitted" else None))
    planted = row["plant_ms"] is not None
    observed["observed_plants"] += planted
    observed["observed_retakes"] += row["post_plant_outcome"] == "defender_defuse"
    observed["plants_without_known_winner"] += planted and row["post_plant_outcome"] is None


def _lineup(row, buy_phases, observed, roster_size):
    key = row["buy_end_row_ordinal"]
    if key is not None:
        check(uint(key) not in buy_phases and row["buy_end_ms"] is not None)
        buy_phases[key] = row["buy_end_ms"]
    players: set[int] = set()
    for p in array(row["players_at_buy_end"]):
        unique(players, uint(p["player_state_net_guid"], MAX_CLOCK))
        observed["unresolved_starting_team"] += p["team"] is None
        observed["unresolved_starting_body"] += p["body"] is None
    check(len(players) == (0 if key is None else roster_size))
    for entry in row["penalty_updates"]:
        ids(entry["players"])
        observed["penalty_lists"] += 1
        observed["penalty_references"] += len(entry["players"])
    observed["missing_buy_lineup"] += key is None
    observed["incomplete_live_window"] += key is None or row["post_round_ms"] is None


def rounds(records, compact, recording: Recording, receipt, events) -> dict:
    observed: Counter[str] = Counter()
    phases: dict[int, int] = {}
    previous = None
    for index, row in enumerate(records):
        exact(row, (*s.SHARED, *s.DETAIL_ONLY))
        check(uint(row["round_number"]) == index == uint(row["round_ordinal"]))
        _projection(row, compact[index])
        start = uint(row["start_ms"], MAX_CLOCK)
        opening = start if row["reset_ms"] is None else row["reset_ms"]
        unique(events, uint(row["start_event_ordinal"]))
        if previous:
            phase(previous[0], previous[1], opening)
            check(previous[0]["start_event_ordinal"] < row["start_event_ordinal"])
        previous = row, opening
        _objectives(row, events, observed)
        _lineup(row, phases, observed, receipt["coverage"]["players"])
        observed["unknown_round_winner"] += row["winning_team"] is None
        observed["unknown_attacking_team"] += row["attacker_team"] is None
        for key in _LIVE:
            observed[key] += uint(row[key])
        check(row["live_enemy_kills"] <= uint(row["live_deaths"]))
        recording.add(row)
    if previous is None:
        raise ConflictError
    phase(previous[0], previous[1], None)
    source, totals = receipt["source_counts"], recording.totals
    check(totals["starts"] == source["started_rounds"])
    for key in ("unknown_results", "started_awards"):
        check(totals[key] == source[key])
    for section, fields in (
        ("counts", _TOTALS),
        ("source_counts", ("objective_events",)),
        ("coverage", ("unknown_round_winner", "unknown_attacking_team")),
        ("participant_counts", ("penalty_lists", "penalty_references")),
    ):
        check(all(observed[k] == receipt[section][k] for k in fields))
    return phases


def _team(name: str, rows: list[dict]) -> dict:
    won = [r for r in rows if r["winning_team"] == name]
    attack = [r for r in rows if r["attacker_team"] == name]
    defense = [r for r in rows if r["attacker_team"] == OPPONENT[name]]
    opened = [r for r in rows if r["opening_team"] == name]
    plants = [r for r in attack if r["plant_ms"] is not None]
    faced = [r for r in defense if r["plant_ms"] is not None]

    def fewer(group, own, opposing):
        return [
            r
            for r in group
            if r[own] is not None and r[opposing] is not None and len(array(r[own])) < len(array(r[opposing]))
        ]

    fewer_plants = fewer(plants, "attackers_at_plant", "defenders_at_plant")
    fewer_faced = fewer(faced, "defenders_at_plant", "attackers_at_plant")
    return {
        "team": name,
        "played_round_wins": len(won),
        "attack_rounds": len(attack),
        "defense_rounds": len(defense),
        "attack_wins": sum(r["winning_role"] == "attacker" for r in won),
        "defense_wins": sum(r["winning_role"] == "defender" for r in won),
        "opening_kills": len(opened),
        "opening_wins": sum(r["opening_team_won"] is True for r in opened),
        "openers_traded": sum(r["opening_trade_player"] is not None for r in opened),
        "plants": len(plants),
        "plant_wins": sum(r["winning_team"] == name for r in plants),
        "plants_faced": len(faced),
        "retakes": sum(r["post_plant_outcome"] == "defender_defuse" for r in faced),
        "plants_outnumbered": len(fewer_plants),
        "plant_wins_outnumbered": sum(r["winning_team"] == name for r in fewer_plants),
        "plants_faced_outnumbered": len(fewer_faced),
        "retakes_outnumbered": sum(r["post_plant_outcome"] == "defender_defuse" for r in fewer_faced),
    }


def validate_teams(doc):
    for key in ("teams", "confirmed_teams"):
        played = [r for r in doc["rounds"] if key == "teams" or r["has_played_result"]]
        actual = array(doc[key])
        check(len(actual) == 2 and {team["team"] for team in actual} == set(TEAMS))
        for row in actual:
            check(canonical(row) == canonical(_team(row["team"], played)))


def check_stream(name, records, receipt, events, phases):
    seen: set[int] = set()
    signals: Counter[str] = Counter()
    for row in records:
        if name in ("ultimate_events", "contacts", "trades") and row["round_number"] is not None:
            check(uint(row["round_number"]) < receipt["counts"]["rounds"])
        if name == "ultimate_events":
            unique(events, uint(row["event_row_ordinal"]))
            delay = row["event_minus_write_ms"]
            check(delay is None or type(delay) is int and abs(delay) <= 100)
        elif name == "contacts":
            unique(seen, uint(row["damage_row_ordinal"]))
            uint(row["time_ms"], MAX_CLOCK)
        elif name == "trades":
            unique(seen, uint(row["reply_damage_row_ordinal"]))
            check(row["round_number"] is not None and uint(row["delay_ms"], 5000) > 0)
        elif name == "scoreboard":
            uint(row["player_state_net_guid"])
            if row["score_row_ordinal"] is not None:
                unique(seen, uint(row["score_row_ordinal"]))
        elif name == "signals":
            key = uint(row["first_row_ordinal"])
            unique(seen, key)
            signals[s.SIGNALS[row["name"]]] += 1
            if key in phases:
                check(row["name"] == "MulticastSetPhase" and uint(row["value"]) == 4)
                check(uint(row["time_ms"]) == phases.pop(key))
        else:
            check(False)
    if name == "signals":
        check(not phases and all(signals[k] == receipt["source_counts"][k] for k in s.SIGNALS.values()))
