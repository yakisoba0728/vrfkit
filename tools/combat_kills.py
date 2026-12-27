"""Independent kill credit, assistant order, report and aggregate witnesses.

Damage calls name player states directly. KillData is keyed by its owning
player state, not by a killer inferred from a weapon, controller or pawn.
Only full element updates are candidates. Keep partial observations in the
source stream and never fill a missing assistant from a later update.
"""
from __future__ import annotations

from collections import Counter, defaultdict

import extract_kill_observations as kills
from wire_bits import VALUE_COLUMNS, InputError, WireError, same_coordinates


def decode(rows, roster):
    if roster.build not in kills.MEASURED_BUILDS or not rows:
        raise WireError("kill_scope")
    parent = rows[-1][1]
    actor, obj = parent["actor_net_guid"], parent["object_net_guid"]
    opening = roster.actors.on_channel(parent)
    if (not same_coordinates(parent, parent) or not opening or actor not in roster.states
            or not obj or obj & 1 or roster.registry.get(obj) != ("PlayerMatchStatsComponent", actor)
            or parent["group_path"] != kills.GROUP or parent["handle"] != 2
            or (parent["field_name"], parent["compatible_checksum"]) != kills.PARENT
            or any(parent[col] is not None for col in VALUE_COLUMNS)):
        raise WireError("kill_source")
    declared = {None: roster.declared.get(kills.GROUP, {})}
    refs = {None: (roster.actors.opens, roster.registry)}
    try:
        updates, counts = kills.extract_rows(rows, "fields", declared, refs)
    except InputError as error:
        raise WireError("kill_array") from error
    if counts["parent_rows"] != 1:
        raise WireError("kill_parent_count")
    return updates


def _kill(row, hit, ordered):
    members, data = row["members"], hit["parameters"]
    assistants = members["assisting_players"]
    refs = [p["ref"] for p in assistants] if assistants is not None else None
    return {"parent_row_ordinal": row["physical_parent_row_ordinal"], "element_index": row["element_index"],
            "after_call": row["physical_parent_row_ordinal"] > hit["last_row_ordinal"],
            "amount_agrees": members["damage_taken"] == data["DamageTaken"],
            "region_agrees": members["damage_region"] == data["RegionalDamage"],
            "assisters": refs, "assister_order_agrees": (refs or []) == ordered,
            "assister_members_agree": Counter(refs or []) == Counter(ordered)}


def _opposes(team, victim):
    return team["code"] != victim["code"] if team and victim else None


def _opposition(fatal, victim, source, victim_team, damager_team):
    if not fatal:
        return None
    if not victim:
        return "unconfirmed_body"
    if not source:
        return "no_damager"
    if not victim_team or not damager_team:
        return "unknown_team"
    return "opposed" if _opposes(damager_team, victim_team) else "same_team"


class Links:
    def __init__(self, roster, reports):
        self.roster, self.reports = roster, reports
        self.kills, self.damage = defaultdict(list), defaultdict(list)

    def add(self, updates):
        for row in updates:
            if row["members_complete"]:
                members = row["members"]
                self.kills[row["time_ms"], row["actor_net_guid"], members["victim_ref"],
                           members["damage_type_ref"]].append(row)

    def _scores(self, actor, key, time):
        return [e["physical_row_ordinal"] for e in self.roster.scores(actor, "Aggregate" + key, time)]

    def _assist(self, item, time, credit, target, life):
        who = item["Assister"]
        prior = self.damage.get((*life, who), ())
        current = self.reports.assists(time, who, target, credit)
        later = self.reports.assists(time + 2000, who, target, credit)
        return {**item, "prior_damage_row_ordinals": [p[0] for p in prior],
                "prior_damage_dealt": sum(p[1] for p in prior) if prior else None,
                "prior_damage_taken": sum(p[2] for p in prior) if prior else None,
                "aggregate_row_ordinals": self._scores(who, "Assists", time),
                "plus_2s_aggregate_row_ordinals": self._scores(who, "Assists", time + 2000),
                "reports": current, "plus_2s_reports": later,
                "report_type_agrees": current[0]["type"] == item["AssistType"] if len(current) == 1 else None}

    def observe(self, hit):
        """Process in physical order, returning one result per damage call."""
        data, victim, time = hit["parameters"], hit["victim"], hit["time_ms"]
        target = victim["player_state_net_guid"] if victim else None
        source = data["DamagerPlayerState"]
        credit = data.get("KillCreditPlayerState", source)
        fatal = data["bDamageKilledTarget"]
        life = hit["actor_net_guid"], data["VictimRespawnNumber"], target
        entries = data.get("AssistsList", [])
        ordered = [e["Assister"] for e in entries]

        def matches(at):
            if not fatal or not target or not credit:
                return []
            key = at, credit, target, data["DamageType"]
            return [_kill(row, hit, ordered) for row in self.kills.get(key, ())]

        assists = [self._assist(entry, time, credit, target, life) for entry in entries]
        player_code = self.roster.teams.player_code
        victim_team = player_code(target, hit) if fatal and target else None
        damager_team = player_code(source, hit) if fatal and source else None
        credit_team = player_code(credit, hit) if fatal and credit else None
        for entry in assists:
            team = player_code(entry["Assister"], hit)
            entry.update(team=team, opposes_victim=_opposes(team, victim_team))
        if source and target:
            self.damage[*life, source].append((hit["first_row_ordinal"], data["DamageDealt"], data["DamageTaken"]))
        return {"credit_player_state_net_guid": credit, "has_kill_credit_parameter": "KillCreditPlayerState" in data,
                "damager_player_state_net_guid": source,
                "credit_matches_damager": credit == source if "KillCreditPlayerState" in data else None,
                "damager_team": damager_team, "victim_team": victim_team, "credit_team": credit_team,
                "opposition_evidence": _opposition(fatal, victim, source, victim_team, damager_team),
                "damager_opposes_victim": _opposes(damager_team, victim_team),
                "credit_opposes_victim": _opposes(credit_team, victim_team),
                "kill_data": matches(time), "plus_2s_kill_data": matches(time + 2000),
                "aggregate_kill_row_ordinals": self._scores(credit, "Kills", time) if fatal and target else [],
                "aggregate_death_row_ordinals": self._scores(target, "Deaths", time) if fatal and target else [],
                "assists": assists}
