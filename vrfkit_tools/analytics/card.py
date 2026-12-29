"""Closed-vocabulary card projection, independent of presentation format."""

from __future__ import annotations

from collections import Counter, defaultdict

from ..core.equipment import EQUIPPABLE_LABELS
from ..core.errors import require, service
from ..core.privacy import TEAMS, unsigned
from .card_text import LABELS, RESULTS, render_card, token, trends
from .inputs import Source, load_match, optional
from .models import Card, Language

__all__ = ["render_card", "summary_card"]

AGENTS = [
    "Astra",
    "Breach",
    "Brimstone",
    "Chamber",
    "Clove",
    "Cypher",
    "Deadlock",
    "Fade",
    "Gekko",
    "Harbor",
    "Iso",
    "Jett",
    "KAY/O",
    "Killjoy",
    "Miks",
    "Neon",
    "Omen",
    "Phoenix",
    "Raze",
    "Reyna",
    "Sage",
    "Skye",
    "Sova",
    "Tejo",
    "Veto",
    "Viper",
    "Vyse",
    "Waylay",
    "Yoru",
]
WEAPONS = frozenset(EQUIPPABLE_LABELS.values()) | {"Bandit", "Knife"}
STATS = {
    "kills": "live_enemy_kills",
    "deaths": "live_deaths",
    "assists": "confirmed_assists",
    "plants": None,
    "defuses": None,
    "first_bloods": "opening_kills",
    "damage": "enemy_damage_taken_by_targets",
}


def _integer(value, limit=2**32 - 1):
    return value if unsigned(value, limit) else None


def _label(value, choices):
    if isinstance(value, str):
        return next((name for name in choices if name.lower() == value.lower()), None)
    return None


def _ref(value):
    if isinstance(value, dict) and value.get("status", "resolved") == "resolved":
        for key in ("player_state_ref", "player_state_net_guid", "actor_net_guid", "player_id", "id"):
            if key in value:
                return _ref(value[key])
    return value if type(value) in (int, str) and value else None


def _clock(event):
    if event["time_ms"] is None:
        return -1 if event["kind"] == "plant" else 2**32
    return event["time_ms"]


def _economy(row, entries):
    result = {}
    for metric in ("credits", "equipment"):
        values = row.get(metric) or row.get("team_" + metric) or {}
        per_team = {}
        for team in TEAMS:
            item = (row.get("economy") or entries).get(team) or {}
            value = values.get(team, item.get(metric, item.get(metric + "_value")))
            if value is None and metric == "equipment":
                value = item.get("loadout_value")
            per_team[team] = _integer(value, 1_000_000)
        result[metric] = per_team
    return result


def _bind(table, reference, slot):
    key = _ref(reference)
    if key is not None and table.setdefault(key, slot) != slot:
        table[key] = None


class _Roster:
    """A slot can have several bodies. A shared body resolves to no slot."""

    def __init__(self, doc, players, rounds):
        self.states: dict[int, int | None] = {}
        self.bodies: dict[int, int | None] = {}
        self.teams: dict[int, str | None] = {}
        self.counts = defaultdict(Counter)
        for slot, player in enumerate(players, 1):
            _bind(self.states, player, slot)
            self.teams[slot] = _label(player.get("team"), TEAMS)
            _bind(self.bodies, player.get("character_net_guid"), slot)
            for body in player.get("character_net_guids") or ():
                _bind(self.bodies, body, slot)
        for row in rounds:
            for member in optional(row, "players_at_buy_end"):
                _bind(self.bodies, (member.get("body") or {}).get("character_net_guid"), self.slot(member))
        for body in doc.get("conflicting_bodies") or ():
            self.bodies[_ref(body)] = None

    def slot(self, who):
        return self.states.get(_ref(who))

    def friendly(self, killer, victim):
        return killer == victim or (self.teams.get(killer) and self.teams[killer] == self.teams.get(victim))

    def kills(self, doc):
        observations = optional(doc, "kill_data")
        replies = {_integer(t.get("reply_damage_row_ordinal")) for t in optional(doc, "trades")} - {None}

        def linked(index, event):
            i = _integer(event.get("observation_index"))
            if event.get("kill_data_status") == "matched" and i is not None and i < len(observations):
                update = observations[i]
                if _integer(update.get("matched_death", index)) == index:
                    return update
            return None

        if any(isinstance(doc.get(name), list) for name in ("contacts", "deaths", "kills")):
            complete = (
                isinstance(doc.get("deaths"), list)
                and isinstance(doc.get("kill_data"), list)
                and (doc.get("coverage") or {}).get("kill_data_supported", True)
                and all(linked(i, row) is not None for i, row in enumerate(doc["deaths"]))
            )
            for slot in self.teams:
                self.counts[slot].update(kills=0, deaths=0)
                if complete:
                    self.counts[slot]["assists"] = 0

        stream = next((name for name in ("contacts", "deaths") if name in doc), "kills")
        for index, row in enumerate(optional(doc, stream)):
            if stream == "contacts" and (row.get("fatal") is not True or row.get("live_kill") is False):
                continue
            killer, victim = self.slot(row.get("killer")), self.slot(row.get("victim"))
            update = linked(index, row) or {}
            if victim:
                self.counts[victim]["deaths"] += 1
            if not self.friendly(killer, victim):
                if killer:
                    self.counts[killer]["kills"] += 1
                for slot in {self.slot(a) for a in update.get("assisting_players") or ()} - {None}:
                    self.counts[slot]["assists"] += 1
            weapon = _label(row.get("weapon") or row.get("weapon_name") or update.get("weapon"), WEAPONS)
            when = _integer(row.get("death_ms"))
            number = (
                _integer(row.get("round_number"), 999)
                if row.get("round_status", "resolved") == "resolved"
                else None
            )
            yield (
                number,
                {
                    "kind": "kill",
                    "time_ms": _integer(row.get("time_ms")) if when is None else when,
                    "killer": killer,
                    "victim": victim,
                    "weapon": weapon or EQUIPPABLE_LABELS.get(row.get("equippable_class") or ""),
                    "headshot": row.get("headshot") is True
                    or update.get("headshot") is True
                    or _integer(row.get("regional_damage")) == 1,
                    "trade": row.get("trade") is True or _integer(row.get("damage_row_ordinal")) in replies,
                },
            )

    def opening(self, row, events):
        if "opening_killer" in row:
            return self.slot(row["opening_killer"])
        start, stop = _integer(row.get("buy_end_ms")), _integer(row.get("post_round_ms"))
        by_time = defaultdict(list)
        for hit in events:
            time, killer, victim = hit["time_ms"], hit["killer"], hit["victim"]
            if time is None or (start is not None and time < start) or (stop is not None and time > stop):
                continue
            if not killer or not self.friendly(killer, victim):
                by_time[time].append((killer, victim))
        if by_time:
            first = by_time[min(by_time)]
            k, v = first[0]
            if len(first) == 1 and self.teams.get(k) and self.teams.get(v) and self.teams[k] != self.teams[v]:
                return k
        return None

    def objectives(self, row):
        site = row.get("plant_site")
        letter = "ABC"[site] if unsigned(site, 2) else _label(site, "ABC")
        for event, key, subject in (
            ("plant", "plant_ms", "planter"),
            ("defuse", "defuse_ms", "defuser"),
            ("detonate", "explode_ms", None),
        ):
            when = _integer(row.get(key))
            if when is None and not (letter if event == "plant" else row.get("result") == event):
                continue
            slot = None
            if subject:
                slot = self.slot(row.get(subject)) or self.bodies.get(_ref(row.get(subject + "_guid")))
                if slot:
                    self.counts[slot][event + "s"] += 1
            yield {"kind": event, "player": slot, "site": letter, "time_ms": when}

    def scoreboard(self, players, attacker, labels):
        for slot, player in enumerate(players, 1):
            team = self.teams[slot]
            side = _label(player.get("side"), ("attacker", "defender"))
            if attacker and team:
                side = "attacker" if team == attacker else "defender"
            line = {
                "player": f"{labels['player']} {slot}",
                "team": team,
                "side": side,
                "agent": _label(player.get("agent") or player.get("agent_name"), AGENTS),
            }
            for key, alias in STATS.items():
                options = (player.get("last_" + key), player.get(key), player.get(alias))
                valid = (int, float) if key == "damage" else (int,)
                line[key] = next(
                    (v for v in options if type(v) in valid and 0 <= v <= 1_000_000),
                    self.counts[slot].get(key),
                )
            k, d = line["kills"], line["deaths"]
            line["kd"] = round(k / d, 2) if k is not None and d else None
            yield line


@service
def summary_card(source: Source, *, language: Language | str = Language.EN, lang: str | None = None) -> Card:
    """Project observed counts, objective clocks and allowlisted labels to an anonymous card."""
    require(lang is None or language == Language.EN)
    lang = Language(language if lang is None else lang).value
    doc = load_match(source, purpose="card").document
    labels = LABELS[lang]
    players, rounds = optional(doc, "players"), optional(doc, "rounds")
    roster = _Roster(doc, players, rounds)
    events: defaultdict[int | None, list[dict]] = defaultdict(list)
    economy: defaultdict[int | None, dict[str, dict]] = defaultdict(dict)
    for key, event in roster.kills(doc):
        events[key].append(event)
    for entry in optional(doc, "economy"):
        key, team = _integer(entry.get("round_number"), 999), _label(entry.get("team"), TEAMS)
        if key is not None and team:
            economy[key][team] = entry
    awards = optional(doc, "awarded")
    awarded = Counter(_label(row.get("winning_team"), TEAMS) for row in awards)
    awarded[None] += max(0, (_integer(doc.get("awarded_unplayed"), 1000) or 0) - len(awards))
    confirmed = dict.fromkeys(TEAMS, 0)
    numbers = [_integer(row.get("round_number"), 999) for row in rounds]
    occurrences = Counter(numbers)
    half = next(
        (
            i
            for i, row in enumerate(rounds[:12], 1)
            if unsigned(row.get("side_switch_ms")) or _integer(row.get("switch_events"))
        ),
        12,
    )
    timeline: list[dict] = []
    strips: dict[str, list[str]] = {}
    for index, (row, key) in enumerate(zip(rounds, numbers, strict=True)):
        position = index if key is None else key
        winner = _label(row.get("winning_team"), TEAMS)
        result = _label(row.get("result"), RESULTS)
        if row.get("score_award") is True or row.get("result") == "surrendered":
            awarded[winner] += 1
            status = "awarded"
        elif winner and row.get("has_played_result", result is not None) is True:
            confirmed[winner] += 1
            status = "confirmed"
        else:
            status, winner = "unknown", None
        placed = events.pop(key, []) if key is not None and occurrences[key] == 1 else []
        opener = roster.opening(row, placed)
        if opener:
            roster.counts[opener]["first_bloods"] += 1
            if not placed and "contacts" not in doc and "opening_killer" in row:
                placed.append(
                    {
                        "kind": "kill",
                        "time_ms": _integer(row.get("opening_death_ms")),
                        "killer": opener,
                        "victim": roster.slot(row.get("opening_victim")),
                        "weapon": None,
                        "headshot": False,
                        "trade": False,
                    }
                )
        placed.extend(roster.objectives(row))
        phase = min(position // half, 2)
        item = {
            "round": position + 1,
            "phase": phase,
            "status": status,
            "winner": winner,
            "result": result,
            "events": sorted(placed, key=_clock),
            "economy": _economy(row, economy[key]),
        }
        timeline.append(item)
        strips.setdefault(labels["phases"][phase], []).append(token(item, labels))
    attacker = _label(rounds[0].get("attacker_team"), TEAMS) if rounds else None
    return {
        "lang": lang,
        "title": labels["title"],
        "confirmed": confirmed,
        "awarded": {**{team: awarded[team] for team in TEAMS}, "unknown": awarded[None]},
        "unknown": sum(r["status"] == "unknown" for r in timeline),
        "strips": strips,
        "legend": labels["legend"],
        "trends": trends(timeline, labels),
        "players": list(roster.scoreboard(players, attacker, labels)),
        "rounds": timeline,
        "unplaced": sorted((e for group in events.values() for e in group), key=_clock),
    }
