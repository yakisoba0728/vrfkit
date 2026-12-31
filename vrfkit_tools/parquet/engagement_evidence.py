"""Connect player damage to independent body, death, alarm and notification witnesses."""
from __future__ import annotations

from collections import Counter, defaultdict
from math import dist

from .match_context import Match
from .tactical_rounds import live, side
from .tactical_signals import ALARM, KILL

COUNTS = """
damage_calls non_body_damage body_damage unplaced_damage positive_enemy_damage unknown_damage_team
unresolved_equippable fatal_body unique_death_event missing_death_event ambiguous_death_event
unlinked_death_events unlinked_notifications unlinked_alarms controlled_notifications missing_notification
missing_alarm ambiguous_notification ambiguous_alarm notification_credit_disagreements notification_unknown_credit
killer_in_sightings killer_absent_from_sightings unknown_sighting_list unknown_killer_team self_kills team_kills
enemy_kills outside_live live_enemy_kills wall_penetration_kills unknown_wall_parameter unresolved_killer_body
death_at_plant post_plant_kills assist_entries report_confirmed_assists ambiguous_assist_reports missing_assist_report
assist_type_disagreements untagged_assists confirmed_blind_assists confirmed_smoke_assists confirmed_other_tagged_assists
""".split()


def _opposes(who, victim, source, target):
    if who == victim:
        return False
    return source != target if source and target else None


def _assist(entry, counts):
    reports = entry["reports"]
    tag = entry.get("tag_name")
    ok = entry["report_type_agrees"] is True
    counts["assist_entries"] += 1
    counts["untagged_assists"] += tag is None
    if not reports:
        counts["missing_assist_report"] += 1
    elif len(reports) > 1:
        counts["ambiguous_assist_reports"] += 1
    elif not ok:
        counts["assist_type_disagreements"] += 1
    else:
        counts["report_confirmed_assists"] += 1
        if tag:
            kind = {"Assist.Smoke": "smoke", "Assist.Blind": "blind"}.get(tag, "other_tagged")
            counts[f"confirmed_{kind}_assists"] += 1
    return dict(player_state_net_guid=entry["Assister"], assist_type=entry["AssistType"], tag=tag,
                confirmed=ok, opposes_victim=entry["opposes_victim"],
                report_row_ordinals=[r["parent_row_ordinal"] for r in reports],
                prior_damage_row_ordinals=entry["prior_damage_row_ordinals"])


class Evidence:
    """Reverse claims prevent two fatal calls from borrowing one event or alarm."""

    def __init__(self, match: Match, counts: Counter):
        self.match, self.counts = match, counts
        self.events = set()
        self.links = {KILL: {}, ALARM: {}}
        self.signals = defaultdict(list)
        self.event_claims, self.fatal_calls = Counter(), Counter()
        for name, member in ((ALARM, "caller_net_guid"), (KILL, "killed_net_guid")):
            for row in match.signals[name]:
                self.signals[name, row["time_ms"], row[member]].append(row)
        for hit in match.combat.hits:
            if hit["victim"] and hit["parameters"]["bDamageKilledTarget"]:
                self.fatal_calls[hit["time_ms"], hit["actor_net_guid"]] += 1
                links = match.combat.by_hit[hit["first_row_ordinal"]]
                self.event_claims.update(e["event_row_ordinal"] for e in links["death_events"])

    def _one(self, records, label, unique):
        if unique and len(records) == 1:
            return records[0]
        self.counts[("ambiguous_" if records else "missing_") + label] += 1
        return None

    def _signal(self, row, name, label):
        key = row["time_ms"], row["victim_character"]
        records = self.signals[name, *key]
        row[label + "_row_ordinals"] = [r["first_row_ordinal"] for r in records]
        signal = self._one(records, label, self.fatal_calls[key] == 1)
        if signal:
            self.links[name][signal["first_row_ordinal"]] = row["damage_row_ordinal"]
        return signal

    def _witnesses(self, row, events):
        indices = [item["event_row_ordinal"] for item in events]
        death = self._one(events, "death_event", all(self.event_claims[k] == 1 for k in indices))
        if death:
            self.events.add(death["event_row_ordinal"])
            self.counts["unique_death_event"] += 1
        row.update(event_row_ordinals=indices, death_ms=row["time_ms"] - death["lag_ms"] if death else None)
        notification = self._signal(row, KILL, "notification")
        alarm = self._signal(row, ALARM, "alarm")
        agrees, visible = None, None
        if notification:
            controlled = notification["controlled_pawn"]
            who = notification["killer_net_guid"]
            self.counts["controlled_notifications"] += controlled
            if row["killer_character"] and not controlled:
                agrees = row["killer_character"] == who
                self.counts["notification_credit_disagreements"] += not agrees
            else:
                self.counts["notification_unknown_credit"] += 1
            if alarm and alarm["sightings"] is not None:
                visible = any(entry["character_net_guid"] == who for entry in alarm["sightings"])
                self.counts["killer_in_sightings" if visible else "killer_absent_from_sightings"] += 1
        self.counts["unknown_sighting_list"] += visible is None
        row.update(multikill_level=notification and notification["multikill_level"], notification_body_agrees=agrees,
                   notified_killer_in_sightings=visible)

    def _team(self, hit, state):
        team = side(self.match.teams, state, hit, hit["first_row_ordinal"])
        return team and team["name"]

    def _damage(self, hit, game):
        values, victim = hit["parameters"], hit["victim"]["player_state_net_guid"]
        source = values["DamagerPlayerState"]
        actor = values["EquippableUsed"]
        team, other = self._team(hit, source), self._team(hit, victim)
        enemy = _opposes(source, victim, team, other)
        item = self.match.roster.actors.at(actor, hit) if actor else None
        origin, impact = values["DamageOrigin"], values.get("DamageImpactLocation")
        self.counts["body_damage"] += 1
        self.counts["unplaced_damage"] += game is None
        self.counts["unknown_damage_team"] += enemy is None
        self.counts["positive_enemy_damage"] += enemy is True and values["DamageTaken"] > 0
        self.counts["unresolved_equippable"] += bool(actor and not item)
        return dict(damage_row_ordinal=hit["first_row_ordinal"], last_row_ordinal=hit["last_row_ordinal"],
                    time_ms=hit["time_ms"], packet_id=hit["packet_id"], function=hit["function"],
                    round_number=game and game["round_number"], live_damage=bool(game and live(game, hit["time_ms"])),
                    damager=source or None, damager_team=team, victim=victim, victim_team=other,
                    victim_character=hit["actor_net_guid"], victim_respawn=values["VictimRespawnNumber"],
                    damage_taken=values["DamageTaken"], damage_dealt=values["DamageDealt"], enemy_damage=enemy,
                    damage_type_net_guid=values["DamageType"] or None, equippable_net_guid=actor or None,
                    equippable_class=item and item["class_path"], damage_origin=origin, impact_location=impact,
                    origin_to_impact=dist(origin, impact) if impact is not None else None,
                    wall_penetration=values.get("bIsWallPenetration"), regional_damage=values["RegionalDamage"],
                    fatal=values["bDamageKilledTarget"])

    def contact(self, hit, game):
        counts = self.counts
        counts["damage_calls"] += 1
        if not hit["victim"]:
            counts["non_body_damage"] += 1
            return None
        row = self._damage(hit, game)
        if not row["fatal"]:
            return row
        counts["fatal_body"] += 1
        i = row["damage_row_ordinal"]
        detail = self.match.combat.by_hit[i]
        killer = detail["credit_player_state_net_guid"] or None
        body = self.match.roster.current_body(killer, hit, i) if killer else None
        team = self._team(hit, killer)
        enemy = _opposes(killer, row["victim"], team, row["victim_team"])
        counts["unresolved_killer_body"] += body is None
        category = ("unknown_killer_team" if enemy is None else "enemy_kills" if enemy
                    else "self_kills" if killer == row["victim"] else "team_kills")
        counts[category] += 1
        row.update(killer=killer, killer_character=body and body["character_net_guid"], killer_team=team,
                   enemy_kill=enemy, explicit_credit=detail["has_kill_credit_parameter"],
                   credit_matches_damager=detail["credit_matches_damager"], damager_opposes_victim=detail["damager_opposes_victim"],
                   kill_data_rows=[k["parent_row_ordinal"] for k in detail["kill_data"]],
                   assists=[_assist(entry, counts) for entry in detail["assists"]])
        self._witnesses(row, detail["death_events"])
        time, plant = row["death_ms"], game and game["plant_ms"]
        row.update(live_kill=row["live_damage"] and live(game, time), post_plant=None)
        if time is not None and game:
            if plant == time:
                counts["death_at_plant"] += 1
            else:
                row["post_plant"] = plant is not None and plant < time
        if not row["live_kill"]:
            counts["outside_live"] += 1
        elif enemy:
            counts["live_enemy_kills"] += 1
            counts["post_plant_kills"] += row["post_plant"] is True
            counts["wall_penetration_kills"] += row["wall_penetration"] is True
            counts["unknown_wall_parameter"] += row["wall_penetration"] is None
        return row

    def unmatched(self):
        self.counts["unlinked_death_events"] = self.match.combat.counts["death_events"] - len(self.events)
        for route, key in ((KILL, "unlinked_notifications"), (ALARM, "unlinked_alarms")):
            self.counts[key] = len(self.match.signals[route]) - len(self.links[route])
