"""Publish auditable match, player and player-round tables from one tactical analysis."""
from __future__ import annotations

from collections import Counter, defaultdict
from dataclasses import replace
from pathlib import Path

from ..parquet import Export, tactical_ultimates
from ..parquet._io import (MAIN, PathArg, cancellation, check_cancel, check_path, digest, generation,
                           hashes, read_document, source_hashes, staging, write_document)
from ..parquet.reader import write_table
from ..parquet.tactical_rounds import SIDES
from ..parquet.tactical_signals import ACTIVE
from ..wire import InputError
from . import engagements
from ._publish import Publication, _directory, _seal_directory

METRICS = (*"""
live_enemy_kills live_deaths opening_kills opening_deaths opening_team_wins first_contacts first_contacts_received
first_damager_openings opening_trades traded_opening_deaths trades traded_deaths confirmed_assists blind_assists
smoke_assists post_plant_kills wall_penetration_kills last_player_windows clutch_awards penalized_rounds
""".split(), *tactical_ultimates.METRICS)
DIAGNOSTICS = """
players player_rounds unknown_player_team players_without_score unknown_kill_counter unknown_death_counter
unknown_assist_counter score_without_prior_binding unassigned_assists unassigned_penalties unknown_round_winner
unknown_attacking_team
""".split()
SCORES = {"AggregateKills": "kills", "AggregateDeaths": "deaths", "AggregateAssists": "assists"}
TOTAL = "enemy_damage_taken_by_targets"
LAST = tuple(prefix + kind for kind in (*SCORES.values(), "score") for prefix in ("last_", "row_of_last_"))
IDENTITY = "player_state_net_guid team:s"
COLUMNS = " ".join(k + ":l" for k in METRICS) + " " + TOTAL + ":d"
PLAYER_ROUNDS = (f"round_number:i {IDENTITY} role:s body_at_buy_end team_won:b {COLUMNS} "
                 "has_played_result:b confirmed_team_won:b")
PLAYERS = (f"{IDENTITY} rounds_with_body:l attacking_rounds:l defending_rounds:l {COLUMNS} "
           + " ".join(k + ":l" for k in LAST)
           + " score_per_played_round:d score_per_confirmed_round:d confirmed_attacking_rounds:l confirmed_defending_rounds:l")
BASIC = """
round_number:i start_ms buy_end_ms post_round_ms winning_team:s winning_role:s attacker_team:s result:s plant_ms
plant_site:i defuse_ms explode_ms post_plant_outcome:s plant_lineup_gap:s attackers_at_plant:U defenders_at_plant:U
first_contact_ms first_contact_damager first_contact_victim first_contact_pair_opened:b first_contact_damager_opened:b
opening_death_ms opening_trade_player opening_trade_delay_ms opening_killer opening_victim opening_team:s
opening_team_won:b live_enemy_kills:l live_deaths:l trades:l last_player_gap:s ceremony:s unlinked_live_death:b
""" + " ".join(k + ":l" for k in (*tactical_ultimates.METRICS, "live_ultimate_events"))
ADDITIONAL = """
live_distinct_ultimate_payloads:l observed_site_index:i site_source:s destination_site:s site_agrees_with_destination:b
result_index has_played_result:b score_award:b
"""
ROUNDS = (BASIC + " clutch_player transition_type:i teams_on_match_point:I penalized_players:U " + ADDITIONAL
          + " confirmed_opening_team_won:b confirmed_post_plant_outcome:s")
KEYS = [field.partition(":")[0] for field in (BASIC + ADDITIONAL).split()]


def _won(row, team):
    return row["winning_team"] == team if team in SIDES and row["winning_team"] in SIDES else None


def _round(item):
    row = {key: item[key] for key in KEYS}
    transition = item["transition_to_round"] or {}
    updates = item["penalty_updates"]
    row.update(clutch_player=(item["clutch_award"] or {}).get("player_state_net_guid"),
               transition_type=transition.get("type_code"), teams_on_match_point=transition.get("teams_on_match_point"),
               penalized_players=sorted({p for edit in updates for p in edit["players"]}) if updates else None,
               confirmed_opening_team_won=item["opening_team_won"], confirmed_post_plant_outcome=item["post_plant_outcome"])
    if not row["has_played_result"]:
        row.update(opening_team_won=_won(row, row["opening_team"]),
                   post_plant_outcome=engagements.plant_outcome(row, row["winning_role"]))
    return row


def _scores(rows, gaps):
    scores, components = defaultdict(dict), {}
    for record in rows["scoreboard"]:
        ordinal = record["score_row_ordinal"]
        if ordinal is not None:
            key = SCORES[record["counter"]]
            state = record["player_state_net_guid"]
            scores[state]["last_" + key] = record["score"]
            scores[state]["row_of_last_" + key] = ordinal
    for row in rows["signals"]:
        player = row["actor_net_guid"]
        if row["name"] == "PlayerScoreComponent":
            components[player] = row
        elif row["name"] == "Score":
            binding = components.get(player)
            if (binding and binding["component_net_guid"] == row["component_net_guid"]
                    and all(binding[k] <= row[k] for k in ("time_ms", "packet_id"))):
                scores[player].update(last_score=row["value"], row_of_last_score=row["first_row_ordinal"])
            else:
                gaps["score_without_prior_binding"] += 1
    return scores


def _lineup(record, row, states, gaps):
    lineup = {entry["player_state_net_guid"]: entry for entry in record["players_at_buy_end"]}
    table = {}
    for state in states:
        member = lineup.get(state, {})
        team = member.get("team") or {}
        won = _won(row, team.get("name"))
        played = row["has_played_result"]
        table[state] = dict(dict.fromkeys(METRICS, 0), round_number=row["round_number"], player_state_net_guid=state,
                            team=team.get("name"), role=team.get("role"), has_played_result=played,
                            body_at_buy_end=(member.get("body") or {}).get("character_net_guid"),
                            team_won=won, confirmed_team_won=won if played else None, enemy_damage_taken_by_targets=0.0)
    if row["first_contact_damager"] is not None:
        table[row["first_contact_damager"]].update(first_contacts=1,
                                                  first_damager_openings=int(row["first_contact_damager_opened"] is True))
        table[row["first_contact_victim"]]["first_contacts_received"] = 1
    if row["opening_killer"] is not None:
        table[row["opening_killer"]].update(opening_kills=1, opening_team_wins=int(row["opening_team_won"] is True))
        table[row["opening_victim"]]["opening_deaths"] = 1
        if row["opening_trade_player"] is not None:
            table[row["opening_trade_player"]]["opening_trades"] = 1
            table[row["opening_victim"]]["traded_opening_deaths"] = 1
    for window in record["last_player_windows"] or ():
        table[window["player_state_net_guid"]]["last_player_windows"] += 1
    if row["clutch_player"] is not None:
        table[row["clutch_player"]]["clutch_awards"] = 1
    for player in row["penalized_players"] or ():
        if player in table:
            table[player]["penalized_rounds"] = 1
        else:
            gaps["unassigned_penalties"] += 1
    return table


def _damage(table, row, gaps):
    if row["live_damage"] and row["enemy_damage"] and row["damage_taken"] > 0:
        table[row["damager"]][TOTAL] += row["damage_taken"]
    if not row["fatal"] or not row["live_kill"]:
        return
    table[row["victim"]]["live_deaths"] += 1
    if not row["enemy_kill"]:
        return
    killer = table[row["killer"]]
    killer["live_enemy_kills"] += 1
    killer["post_plant_kills"] += row["post_plant"] is True
    killer["wall_penetration_kills"] += row["wall_penetration"] is True
    for credit in row["assists"]:
        if credit["confirmed"]:
            assistant = table.get(credit["player_state_net_guid"])
            if assistant is None:
                gaps["unassigned_assists"] += 1
            else:
                assistant["confirmed_assists"] += 1
                assistant["blind_assists"] += credit["tag"] == "Assist.Blind"
                assistant["smoke_assists"] += credit["tag"] == "Assist.Smoke"


def _player(state, rounds, last, gaps):
    teams = {row["team"] for row in rounds if row["team"]}
    side = next(iter(teams)) if len(teams) == 1 else None
    score = last.get("last_score")
    gaps["unknown_player_team"] += side is None
    gaps["players_without_score"] += score is None
    for noun in ("kill", "death", "assist"):
        gaps[f"unknown_{noun}_counter"] += f"last_{noun}s" not in last
    confirmed = [r for r in rounds if r["has_played_result"]]
    metrics = {k: sum(r[k] for r in rounds) for k in (*METRICS, TOTAL)}
    result = dict(metrics, player_state_net_guid=state, team=side,
                  rounds_with_body=sum(r["body_at_buy_end"] is not None for r in rounds))
    result.update({key: last.get(key) for key in LAST})
    for key, rows in (("played", rounds), ("confirmed", confirmed)):
        prefix = "" if key == "played" else "confirmed_"
        result[prefix + "attacking_rounds"] = sum(row["role"] == "attacker" for row in rows)
        result[prefix + "defending_rounds"] = sum(row["role"] == "defender" for row in rows)
        result[f"score_per_{key}_round"] = score / len(rows) if score is not None and rows else None
    return result


def _teams(rounds):
    for name, opponent in (SIDES, SIDES[::-1]):
        counts = Counter()
        keys = ("played_round_wins attack_rounds defense_rounds attack_wins defense_wins opening_kills opening_wins "
                "openers_traded plants plant_wins plants_outnumbered plant_wins_outnumbered plants_faced retakes "
                "plants_faced_outnumbered retakes_outnumbered").split()
        counts.update(dict.fromkeys(keys, 0))
        for row in rounds:
            won = row["winning_team"] == name
            attack = row["attacker_team"] == name
            defense = row["attacker_team"] == opponent
            counts["played_round_wins"] += won
            counts["attack_rounds"] += attack
            counts["defense_rounds"] += defense
            counts["attack_wins"] += won and row["winning_role"] == "attacker"
            counts["defense_wins"] += won and row["winning_role"] == "defender"
            if row["opening_team"] == name:
                counts["opening_kills"] += 1
                counts["opening_wins"] += row["opening_team_won"] is True
                counts["openers_traded"] += row["opening_trade_player"] is not None
            if row["plant_ms"] is None:
                continue
            a, b = row["attackers_at_plant"], row["defenders_at_plant"]
            measured = a is not None and b is not None
            if attack:
                behind = measured and len(a) < len(b)
                counts["plants"] += 1
                counts["plant_wins"] += won
                counts["plants_outnumbered"] += behind
                counts["plant_wins_outnumbered"] += won and behind
            if defense:
                behind = measured and len(b) < len(a)
                retake = row["post_plant_outcome"] == "defender_defuse"
                counts["plants_faced"] += 1
                counts["retakes"] += retake
                counts["plants_faced_outnumbered"] += behind
                counts["retakes_outnumbered"] += retake and behind
        yield dict(counts, team=name)


def summarize(analysis: engagements.Analysis) -> tuple[dict, list[dict]]:
    source, match = analysis.rows, analysis.match
    gaps = Counter(dict.fromkeys(DIAGNOSTICS, 0))
    states = sorted(match.roster.states)
    tables, rounds = {}, []
    for record in source["rounds"]:
        check_cancel()
        row = _round(record)
        rounds.append(row)
        gaps["unknown_round_winner"] += row["winning_team"] not in SIDES
        gaps["unknown_attacking_team"] += row["attacker_team"] not in SIDES
        tables[row["round_number"]] = _lineup(record, row, states, gaps)
    for signal in source["signals"]:
        if signal["name"] == ACTIVE:
            for key in tactical_ultimates.metrics(signal):
                tables[signal["round_number"]][signal["actor_net_guid"]][key] += 1
    for hit in source["contacts"]:
        if hit["round_number"] is not None:
            _damage(tables[hit["round_number"]], hit, gaps)
    for trade in source["trades"]:
        table = tables[trade["round_number"]]
        table[trade["reply_player"]]["trades"] += 1
        table[trade["lost_player"]]["traded_deaths"] += 1
    latest = _scores(source, gaps)
    players = [_player(state, [table[state] for table in tables.values()], latest[state], gaps) for state in states]
    rows = [p for table in tables.values() for p in table.values()]
    gaps.update(players=len(players), player_rounds=len(rows))
    counts = match.counts
    played = [r for r in rounds if r["has_played_result"]]
    report = dict(schema_version=1, replay_build=match.roster.build, played_rounds=len(rounds),
                  awarded_unplayed=counts["awarded_unplayed"] - counts["started_awards"],
                  confirmed_played_rounds=len(played), score_awards=counts["awarded_unplayed"],
                  started_rounds=counts["started_rounds"], started_awards=counts["started_awards"],
                  unknown_results=counts["unknown_results"], teams=list(_teams(rounds)), confirmed_teams=list(_teams(played)),
                  players=players, rounds=rounds, counts=analysis.counts, coverage=gaps)
    return report, rows


def _tables(folder, data):
    summary, rows = summarize(data)
    target = folder / "match.json"
    checksum = write_document(target, summary)
    if read_document(target) != summary:
        raise InputError("invalid match document")
    sealed = {target.name: checksum}
    for name, records, schema in (("rounds", summary["rounds"], ROUNDS), ("players", summary["players"], PLAYERS),
                                  ("player_rounds", rows, PLAYER_ROUNDS)):
        check_cancel()
        path = folder / f"{name}.parquet"
        write_table(path, records, schema)
        sealed[path.name] = digest(path)
    return summary["coverage"], sealed


def publish(root: PathArg, *, out: PathArg, cancel=None, cancel_file=None) -> Publication:
    with cancellation(cancel, cancel_file):
        base = check_path(Path(root))
        stamps = generation(base, MAIN)
        before = hashes(base, MAIN)
        sources = source_hashes()
        source = Export.open(base)

        sealed = {}

        def verify():
            sealed.update(_seal_directory(folder, source, before, stamps, seal))
            if source_hashes() != sources:
                raise InputError("implementation changed during read")

        with staging(base, out, directory=True, verify=verify) as (folder,):
            data = engagements.analyze(source)
            report = data.report()
            files = {}
            if not report.problems:
                coverage, files = _tables(folder, data)
                report = replace(report, metadata=dict(report.metadata, coverage=coverage))
            seal = _directory(folder, report, source=source, before=before, sources=sources, extra_files=files)
        return Publication("match_report", Path(out), report.counts, sealed, report.problems)
