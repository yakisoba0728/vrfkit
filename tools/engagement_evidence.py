"""Player-body damage and fatal-call evidence, preserving all candidate joins."""
from __future__ import annotations

from collections import Counter, defaultdict
from math import dist

from tactical_rounds import live, side
from tactical_signals import ALARM, KILL

COUNTS = ("damage_calls", "non_body_damage", "body_damage", "unplaced_damage", "positive_enemy_damage",
          "unknown_damage_team", "unresolved_equippable", "fatal_body", "unique_death_event",
          "missing_death_event", "ambiguous_death_event", "unlinked_death_events", "unlinked_notifications",
          "unlinked_alarms", "controlled_notifications", "missing_notification", "missing_alarm",
          "ambiguous_notification", "ambiguous_alarm", "notification_credit_disagreements",
          "notification_unknown_credit", "killer_in_sightings", "killer_absent_from_sightings",
          "unknown_sighting_list", "unknown_killer_team", "self_kills", "team_kills", "enemy_kills",
          "outside_live", "live_enemy_kills", "wall_penetration_kills", "unknown_wall_parameter",
          "unresolved_killer_body", "death_at_plant", "post_plant_kills", "assist_entries",
          "report_confirmed_assists", "ambiguous_assist_reports", "missing_assist_report",
          "assist_type_disagreements", "untagged_assists", "confirmed_blind_assists",
          "confirmed_smoke_assists", "confirmed_other_tagged_assists")


def _team(match, state, row, ordinal):
    witness = side(match.teams, state, row, ordinal)
    return witness["name"] if witness else None


def _enemy(state, victim, team, other):
    if state == victim:
        return False
    return team != other if team and other else None


def _assist(entry, counts):
    found = entry["reports"]
    confirmed = entry["report_type_agrees"] is True
    tag = entry.get("tag_name")
    counts["assist_entries"] += 1
    counts["untagged_assists"] += tag is None
    if not found:
        counts["missing_assist_report"] += 1
    elif len(found) != 1:
        counts["ambiguous_assist_reports"] += 1
    elif not confirmed:
        counts["assist_type_disagreements"] += 1
    else:
        counts["report_confirmed_assists"] += 1
        if tag:
            label = {"Assist.Blind": "blind", "Assist.Smoke": "smoke"}.get(tag, "other_tagged")
            counts["confirmed_" + label + "_assists"] += 1
    return {"player_state_net_guid": entry["Assister"], "assist_type": entry["AssistType"], "tag": tag,
            "confirmed": confirmed, "opposes_victim": entry["opposes_victim"],
            "report_row_ordinals": [r["parent_row_ordinal"] for r in found],
            "prior_damage_row_ordinals": entry["prior_damage_row_ordinals"]}


def _damage(match, hit, item, counts):
    i, values = hit["first_row_ordinal"], hit["parameters"]
    victim = hit["victim"]["player_state_net_guid"]
    who, equippable = values["DamagerPlayerState"], values["EquippableUsed"]
    source = _team(match, who, hit, i)
    target = _team(match, victim, hit, i)
    enemy = _enemy(who, victim, source, target)
    positive = values["DamageTaken"] > 0
    counts["body_damage"] += 1
    counts["unknown_damage_team"] += enemy is None
    counts["positive_enemy_damage"] += positive and enemy is True
    counts["unplaced_damage"] += item is None
    equipment = match.roster.actors.at(equippable, hit) if equippable else None
    counts["unresolved_equippable"] += bool(equippable and not equipment)
    origin, impact = values["DamageOrigin"], values.get("DamageImpactLocation")
    return {"damage_row_ordinal": i, "last_row_ordinal": hit["last_row_ordinal"],
            "time_ms": hit["time_ms"], "packet_id": hit["packet_id"], "function": hit["function"],
            "round_number": item["round_number"] if item else None,
            "live_damage": bool(item and live(item, hit["time_ms"])),
            "damager": who or None, "damager_team": source, "victim": victim, "victim_team": target,
            "victim_character": hit["actor_net_guid"], "victim_respawn": values["VictimRespawnNumber"],
            "damage_taken": values["DamageTaken"], "damage_dealt": values["DamageDealt"],
            "enemy_damage": enemy, "damage_type_net_guid": values["DamageType"] or None,
            "equippable_net_guid": equippable or None,
            "equippable_class": equipment["class_path"] if equipment else None,
            "damage_origin": origin, "impact_location": impact,
            "origin_to_impact": dist(origin, impact) if impact is not None else None,
            "wall_penetration": values.get("bIsWallPenetration"), "regional_damage": values["RegionalDamage"],
            "fatal": values["bDamageKilledTarget"]}


def _unique(candidates, key, counts, *, repeated=False):
    if len(candidates) == 1 and not repeated:
        return candidates[0]
    counts[("ambiguous_" if candidates else "missing_") + key] += 1
    return None


class Evidence:
    def __init__(self, match, counts):
        self.match, self.counts = match, counts
        calls = match.signals
        self.candidates = defaultdict(list)
        self.links = {KILL: {}, ALARM: {}}
        self.events = set()
        self.claims, self.bodies = Counter(), Counter()
        for name, key in ((KILL, "killed_net_guid"), (ALARM, "caller_net_guid")):
            for call in calls[name]:
                self.candidates[name, call["time_ms"], call[key]].append(call)
        for hit in match.combat.hits:
            if hit["victim"] and hit["parameters"]["bDamageKilledTarget"]:
                self.bodies[hit["time_ms"], hit["actor_net_guid"]] += 1
                data = match.combat.links_by_hit[hit["first_row_ordinal"]]
                self.claims.update(e["event_row_ordinal"] for e in data["death_events"])

    def _signal(self, name, label, record):
        key = record["time_ms"], record["victim_character"]
        rows = self.candidates[name, *key]
        item = _unique(rows, label, self.counts, repeated=self.bodies[key] != 1)
        if item:
            self.links[name][item["first_row_ordinal"]] = record["damage_row_ordinal"]
        record[label + "_row_ordinals"] = [row["first_row_ordinal"] for row in rows]
        return item

    def _join(self, record, links):
        events = links["death_events"]
        shared = any(self.claims[e["event_row_ordinal"]] != 1 for e in events)
        event = _unique(events, "death_event", self.counts, repeated=shared)
        record["event_row_ordinals"] = [e["event_row_ordinal"] for e in events]
        record["death_ms"] = record["time_ms"] - event["lag_ms"] if event else None
        if event:
            self.events.add(event["event_row_ordinal"])
            self.counts["unique_death_event"] += 1
        kill = self._signal(KILL, "notification", record)
        alarm = self._signal(ALARM, "alarm", record)
        record["multikill_level"] = kill["multikill_level"] if kill else None
        agreement = seen = None
        if kill:
            self.counts["controlled_notifications"] += kill["controlled_pawn"]
            if record["killer_character"] and not kill["controlled_pawn"]:
                agreement = record["killer_character"] == kill["killer_net_guid"]
                self.counts["notification_credit_disagreements"] += not agreement
            else:
                self.counts["notification_unknown_credit"] += 1
            if alarm and alarm["sightings"] is not None:
                seen = any(x["character_net_guid"] == kill["killer_net_guid"] for x in alarm["sightings"])
                self.counts["killer_in_sightings" if seen else "killer_absent_from_sightings"] += 1
        self.counts["unknown_sighting_list"] += seen is None
        record["notification_body_agrees"] = agreement
        record["notified_killer_in_sightings"] = seen

    def contact(self, hit, item):
        counts = self.counts
        counts["damage_calls"] += 1
        if not hit["victim"]:
            counts["non_body_damage"] += 1
            return None
        record = _damage(self.match, hit, item, counts)
        if not record["fatal"]:
            return record
        counts["fatal_body"] += 1
        i = record["damage_row_ordinal"]
        links = self.match.combat.links_by_hit[i]
        killer = links["credit_player_state_net_guid"] or None
        pawn = self.match.roster.current_body(killer, hit, i) if killer else None
        team = _team(self.match, killer, hit, i)
        enemy = _enemy(killer, record["victim"], team, record["victim_team"])
        counts["unresolved_killer_body"] += pawn is None
        counts["unknown_killer_team"] += enemy is None
        if enemy is not None:
            own = killer == record["victim"]
            counts["enemy_kills" if enemy else "self_kills" if own else "team_kills"] += 1
        record.update(killer=killer, killer_character=pawn["character_net_guid"] if pawn else None,
                      killer_team=team, enemy_kill=enemy, explicit_credit=links["has_kill_credit_parameter"],
                      credit_matches_damager=links["credit_matches_damager"],
                      damager_opposes_victim=links["damager_opposes_victim"],
                      kill_data_rows=[k["parent_row_ordinal"] for k in links["kill_data"]],
                      assists=[_assist(a, counts) for a in links["assists"]])
        self._join(record, links)
        time = record["death_ms"]
        record["live_kill"] = record["live_damage"] and time is not None and live(item, time)
        plant = item["plant_ms"] if item else None
        record["post_plant"] = None
        if time is not None and item:
            if plant == time:
                counts["death_at_plant"] += 1
            else:
                record["post_plant"] = plant is not None and time > plant
        if record["live_kill"] and enemy:
            counts["live_enemy_kills"] += 1
            counts["post_plant_kills"] += record["post_plant"] is True
            counts["wall_penetration_kills"] += record["wall_penetration"] is True
            counts["unknown_wall_parameter"] += record["wall_penetration"] is None
        elif not record["live_kill"]:
            counts["outside_live"] += 1
        return record

    def unmatched(self):
        self.counts["unlinked_death_events"] = self.match.combat.counts["death_events"] - len(self.events)
        for name, key in ((KILL, "unlinked_notifications"), (ALARM, "unlinked_alarms")):
            self.counts[key] = len(self.match.signals[name]) - len(self.links[name])
