"""Publish an auditable match summary and player, round and player-round Parquet tables.

Includes the engagement report from the same scan. NetGUIDs are local to
this export. A zero is a count of observations, never a substitute for a
missing scoreboard value. Version 1 counts all starts in played_rounds.
Use confirmed_played_rounds and confirmed_teams for completed results only.
"""
from __future__ import annotations

from collections import Counter, defaultdict
import json

import pyarrow as pa
import pyarrow.parquet as pq

from atomic_io import report_tool, sha256_file
import extract_engagements as engagements
from extract_rounds import RESULT_FIELDS, SITE_FIELDS
from match_context import INPUTS, Match
from tactical_rounds import SIDES
from tactical_signals import ACTIVE
import tactical_ultimates as ultimates

METRICS = ("live_enemy_kills", "live_deaths", "opening_kills", "opening_deaths", "opening_team_wins",
           "first_contacts", "first_contacts_received", "first_damager_openings", "opening_trades",
           "traded_opening_deaths", "trades", "traded_deaths", "confirmed_assists", "blind_assists",
           "smoke_assists", "post_plant_kills", "wall_penetration_kills", "last_player_windows",
           "clutch_awards", "penalized_rounds", *ultimates.METRICS)
SCORES = {"AggregateKills": "kills", "AggregateDeaths": "deaths", "AggregateAssists": "assists"}
DIAGNOSTICS = ("players", "player_rounds", "unknown_player_team", "players_without_score",
               "unknown_kill_counter", "unknown_death_counter", "unknown_assist_counter",
               "score_without_prior_binding", "unassigned_assists", "unassigned_penalties",
               "unknown_round_winner", "unknown_attacking_team")
METRIC_COLUMNS = [(key, pa.int64()) for key in METRICS] + [("enemy_damage_taken_by_targets", pa.float64())]
LAST_COLUMNS = tuple(prefix + key for key in (*SCORES.values(), "score")
                     for prefix in ("last_", "row_of_last_"))
IDENTITY = [("player_state_net_guid", pa.uint32()), ("team", pa.string())]
PLAYER_ROUNDS = pa.schema([("round_number", pa.int32()), *IDENTITY, ("role", pa.string()),
                           ("body_at_buy_end", pa.uint32()), ("team_won", pa.bool_()), *METRIC_COLUMNS,
                           ("has_played_result", pa.bool_()), ("confirmed_team_won", pa.bool_())])
PLAYERS = pa.schema([*IDENTITY, ("rounds_with_body", pa.int64()), ("attacking_rounds", pa.int64()),
                     ("defending_rounds", pa.int64()), *METRIC_COLUMNS,
                     *((key, pa.int64()) for key in LAST_COLUMNS),
                     ("score_per_played_round", pa.float64()), ("score_per_confirmed_round", pa.float64()),
                     ("confirmed_attacking_rounds", pa.int64()), ("confirmed_defending_rounds", pa.int64())])
ROUND_FIELDS = {
    "round_number": pa.int32(), "start_ms": pa.uint32(), "buy_end_ms": pa.uint32(),
    "post_round_ms": pa.uint32(), "winning_team": pa.string(), "winning_role": pa.string(),
    "attacker_team": pa.string(), "result": pa.string(), "plant_ms": pa.uint32(),
    "plant_site": pa.int32(), "defuse_ms": pa.uint32(), "explode_ms": pa.uint32(),
    "post_plant_outcome": pa.string(), "plant_lineup_gap": pa.string(),
    "attackers_at_plant": pa.list_(pa.uint32()), "defenders_at_plant": pa.list_(pa.uint32()),
    "first_contact_ms": pa.uint32(), "first_contact_damager": pa.uint32(), "first_contact_victim": pa.uint32(),
    "first_contact_pair_opened": pa.bool_(), "first_contact_damager_opened": pa.bool_(),
    "opening_death_ms": pa.uint32(), "opening_trade_player": pa.uint32(), "opening_trade_delay_ms": pa.uint32(),
    "opening_killer": pa.uint32(), "opening_victim": pa.uint32(),
    "opening_team": pa.string(), "opening_team_won": pa.bool_(), "live_enemy_kills": pa.int64(),
    "live_deaths": pa.int64(), "trades": pa.int64(), "last_player_gap": pa.string(),
    "ceremony": pa.string(), "unlinked_live_death": pa.bool_(),
    **dict.fromkeys((*ultimates.METRICS, "live_ultimate_events"), pa.int64()),
}
ADDITIONAL_FIELDS = {"live_distinct_ultimate_payloads": pa.int64(), **SITE_FIELDS, **RESULT_FIELDS}
ROUNDS = pa.schema([*ROUND_FIELDS.items(), ("clutch_player", pa.uint32()), ("transition_type", pa.int32()),
                    ("teams_on_match_point", pa.list_(pa.int32())), ("penalized_players", pa.list_(pa.uint32())),
                    *ADDITIONAL_FIELDS.items(), ("confirmed_opening_team_won", pa.bool_()),
                    ("confirmed_post_plant_outcome", pa.string())])


def _metrics():
    return {**dict.fromkeys(METRICS, 0), "enemy_damage_taken_by_targets": 0.}


def _round(item):
    transition = item["transition_to_round"] or {}
    penalties = item["penalty_updates"]
    row = {k: item[k] for k in (*ROUND_FIELDS, *ADDITIONAL_FIELDS)}
    row.update(clutch_player=(item["clutch_award"] or {}).get("player_state_net_guid"),
               transition_type=transition.get("type_code"), teams_on_match_point=transition.get("teams_on_match_point"),
               penalized_players=sorted({p for patch in penalties for p in patch["players"]}) if penalties else None,
               confirmed_opening_team_won=item["opening_team_won"],
               confirmed_post_plant_outcome=item["post_plant_outcome"])
    if not row["has_played_result"]:
        # The v1 projections compare the transmitted winner on every started row.
        row["opening_team_won"] = engagements._winner(row, row["opening_team"], confirmed=False)
        row["post_plant_outcome"] = engagements.plant_outcome(row, row["winning_role"])
    return row


def _scores(data, diagnostics):
    """Last published values and source ordinals. Tails remain in scoreboard.ndjson."""
    latest = defaultdict(dict)
    for record in data.rows["scoreboard"]:
        if record["score_row_ordinal"] is not None:
            key = SCORES[record["counter"]]
            player = latest[record["player_state_net_guid"]]
            player["last_" + key] = record["score"]
            player["row_of_last_" + key] = record["score_row_ordinal"]
    bindings = {}
    for record in data.rows["signals"]:
        name, state = record["name"], record["actor_net_guid"]
        if name == "PlayerScoreComponent":
            bindings[state] = record
        elif name == "Score":
            prior = bindings.get(state)
            if (not prior or prior["component_net_guid"] != record["component_net_guid"]
                    or prior["time_ms"] > record["time_ms"] or prior["packet_id"] > record["packet_id"]):
                diagnostics["score_without_prior_binding"] += 1
                continue
            latest[state].update(last_score=record["value"], row_of_last_score=record["first_row_ordinal"])
    return latest


def _player_rounds(item, row, states, diagnostics):
    line = {p["player_state_net_guid"]: p for p in item["players_at_buy_end"]}
    table = {}
    for state in states:
        player = line.get(state, {})
        team = player.get("team") or {}
        table[state] = {"round_number": item["round_number"], "player_state_net_guid": state,
                        "team": team.get("name"), "role": team.get("role"),
                        "body_at_buy_end": (player.get("body") or {}).get("character_net_guid"),
                        "team_won": engagements._winner(row, team.get("name"), confirmed=False),
                        "confirmed_team_won": engagements._winner(item, team.get("name")),
                        "has_played_result": item["has_played_result"], **_metrics()}
    if item["first_contact_damager"] is not None:
        first = table[item["first_contact_damager"]]
        first["first_contacts"] = 1
        first["first_damager_openings"] = int(item["first_contact_damager_opened"] is True)
        table[item["first_contact_victim"]]["first_contacts_received"] = 1
    if item["opening_killer"] is not None:
        opener = table[item["opening_killer"]]
        opener["opening_kills"] = 1
        opener["opening_team_wins"] = int(row["opening_team_won"] is True)
        loss = table[item["opening_victim"]]
        loss["opening_deaths"] = 1
        if item["opening_trade_player"] is not None:
            table[item["opening_trade_player"]]["opening_trades"] = 1
            loss["traded_opening_deaths"] = 1
    for window in item["last_player_windows"] or ():
        table[window["player_state_net_guid"]]["last_player_windows"] += 1
    if row["clutch_player"] is not None:
        table[row["clutch_player"]]["clutch_awards"] = 1
    for state in row["penalized_players"] or ():
        if state in table:
            table[state]["penalized_rounds"] = 1
        else:
            diagnostics["unassigned_penalties"] += 1
    return table


def _contact(table, contact, diagnostics):
    if contact["enemy_damage"] and contact["live_damage"] and contact["damage_taken"] > 0:
        source = table[contact["damager"]]
        source["enemy_damage_taken_by_targets"] += contact["damage_taken"]
    if not contact["fatal"] or not contact["live_kill"]:
        return
    table[contact["victim"]]["live_deaths"] += 1
    if not contact["enemy_kill"]:
        return
    player = table[contact["killer"]]
    player["live_enemy_kills"] += 1
    player["post_plant_kills"] += contact["post_plant"] is True
    player["wall_penetration_kills"] += contact["wall_penetration"] is True
    for entry in contact["assists"]:
        if not entry["confirmed"]:
            continue
        assistant = table.get(entry["player_state_net_guid"])
        if assistant is None:
            diagnostics["unassigned_assists"] += 1
            continue
        assistant["confirmed_assists"] += 1
        assistant["blind_assists"] += entry["tag"] == "Assist.Blind"
        assistant["smoke_assists"] += entry["tag"] == "Assist.Smoke"


def _players(by_round, states, scores, diagnostics):
    for state in states:
        rows = [table[state] for table in by_round.values()]
        played = [r for r in rows if r["has_played_result"]]
        names = {r["team"] for r in rows if r["team"]}
        team = next(iter(names)) if len(names) == 1 else None
        latest = scores[state]
        score = latest.get("last_score")
        diagnostics["unknown_player_team"] += team is None
        diagnostics["players_without_score"] += score is None
        for label in ("kill", "death", "assist"):
            diagnostics[f"unknown_{label}_counter"] += "last_" + label + "s" not in latest
        yield {"player_state_net_guid": state, "team": team,
               "rounds_with_body": sum(r["body_at_buy_end"] is not None for r in rows),
               "attacking_rounds": sum(r["role"] == "attacker" for r in rows),
               "defending_rounds": sum(r["role"] == "defender" for r in rows),
               "confirmed_attacking_rounds": sum(r["role"] == "attacker" for r in played),
               "confirmed_defending_rounds": sum(r["role"] == "defender" for r in played),
               **{k: sum(r[k] for r in rows) for k, _ in METRIC_COLUMNS},
               **{k: latest.get(k) for k in LAST_COLUMNS},
               "score_per_played_round": score / len(rows) if score is not None and rows else None,
               "score_per_confirmed_round": score / len(played) if score is not None and played else None}


def _teams(rounds):
    def outnumbered(plants, own, other):
        return [r for r in plants if r[own] is not None and r[other] is not None and len(r[own]) < len(r[other])]

    for name, opponent in (SIDES, SIDES[::-1]):
        won = [r for r in rounds if r["winning_team"] == name]
        openers = [r for r in rounds if r["opening_team"] == name]
        attack = [r for r in rounds if r["attacker_team"] == name]
        defense = [r for r in rounds if r["attacker_team"] == opponent]
        plants = [r for r in attack if r["plant_ms"] is not None]
        faced = [r for r in defense if r["plant_ms"] is not None]
        fewer = outnumbered(plants, "attackers_at_plant", "defenders_at_plant")
        behind = outnumbered(faced, "defenders_at_plant", "attackers_at_plant")
        yield {"team": name, "played_round_wins": len(won),
               "attack_rounds": len(attack), "defense_rounds": len(defense),
               "attack_wins": sum(r["winning_role"] == "attacker" for r in won),
               "defense_wins": sum(r["winning_role"] == "defender" for r in won),
               "opening_kills": len(openers), "opening_wins": sum(r["opening_team_won"] is True for r in openers),
               "openers_traded": sum(r["opening_trade_player"] is not None for r in openers),
               "plants": len(plants), "plant_wins": sum(r["winning_team"] == name for r in plants),
               "plants_outnumbered": len(fewer), "plant_wins_outnumbered": sum(r["winning_team"] == name for r in fewer),
               "plants_faced": len(faced), "retakes": sum(r["post_plant_outcome"] == "defender_defuse" for r in faced),
               "plants_faced_outnumbered": len(behind),
               "retakes_outnumbered": sum(r["post_plant_outcome"] == "defender_defuse" for r in behind)}


def summarize(data):
    diagnostics = Counter(dict.fromkeys(DIAGNOSTICS, 0))
    states = sorted(data.match.roster.states)
    rounds = list(map(_round, data.rows["rounds"]))
    by_round = {}
    for item, row in zip(data.rows["rounds"], rounds, strict=True):
        diagnostics["unknown_round_winner"] += row["winning_team"] not in SIDES
        diagnostics["unknown_attacking_team"] += row["attacker_team"] not in SIDES
        by_round[row["round_number"]] = _player_rounds(item, row, states, diagnostics)
    for signal in data.rows["signals"]:
        if signal["name"] == ACTIVE:
            for key in ultimates.metrics(signal):
                by_round[signal["round_number"]][signal["actor_net_guid"]][key] += 1
    for contact in data.rows["contacts"]:
        n = contact["round_number"]
        if n is not None:
            _contact(by_round[n], contact, diagnostics)
    for trade in data.rows["trades"]:
        table = by_round[trade["round_number"]]
        table[trade["reply_player"]]["trades"] += 1
        table[trade["lost_player"]]["traded_deaths"] += 1
    players = list(_players(by_round, states, _scores(data, diagnostics), diagnostics))
    player_rounds = [r for table in by_round.values() for r in table.values()]
    diagnostics.update(players=len(players), player_rounds=len(player_rounds))
    counts = data.match.counts
    played = [r for r in rounds if r["has_played_result"]]
    report = {"schema_version": 1, "replay_build": data.match.roster.build,
              "played_rounds": len(rounds), "awarded_unplayed": counts["awarded_unplayed"] - counts["started_awards"],
              "confirmed_played_rounds": len(played), "score_awards": counts["awarded_unplayed"],
              **{k: counts[k] for k in ("started_rounds", "started_awards", "unknown_results")},
              "teams": list(_teams(rounds)), "confirmed_teams": list(_teams(played)),
              "players": players, "rounds": rounds,
              "counts": data.counts, "coverage": diagnostics}
    return report, player_rounds


def write(export, stage):
    data = engagements.Analysis(Match(export))
    receipt = engagements.write(stage, data, __file__)
    if data.match.rejections:
        return receipt
    report, rows = summarize(data)
    receipt["coverage"] = report["coverage"]
    doc = stage / "match.json"
    doc.write_text(json.dumps(report, indent=2, allow_nan=False) + "\n", encoding="utf-8", newline="\n")
    hashes = receipt["output_sha256"]
    hashes[doc.name] = sha256_file(doc)
    for name, contents, schema in (("rounds", report["rounds"], ROUNDS), ("players", report["players"], PLAYERS),
                                   ("player_rounds", rows, PLAYER_ROUNDS)):
        path = stage / f"{name}.parquet"
        pq.write_table(pa.Table.from_pylist(contents, schema=schema), path, compression="zstd")
        hashes[path.name] = sha256_file(path)
    return receipt


extract, main = report_tool(__doc__, "match", INPUTS, write, prefix=".match-")


if __name__ == "__main__":
    raise SystemExit(main())
