"""Anonymous tactical metrics from gameplay v1 JSON or match_report.py directories.

Every input has its own roster and teams. No cross-replay identity joins.
An eligible unit has a measured outcome, unknown lacks evidence, excluded
is outside the population. Observed is the numerator (or measured total).
Team KAST and multi-kills pool player-rounds. Team ADR is total enemy
damage per measured team-round. FK% uses FK / (FK + FD).

The standard producers do not publish starting buys. An enriched round can
supply starting_economy, a list of {player_state_net_guid, start_money,
start_loadout_value}, and a boolean pistol_round. Require all five players
and both fields. A pistol requires the explicit flag and 800 starting credits.
Otherwise team mean loadout below 1500 is eco, below 3900 half/force,
and 3900 or more full. Never classify from score, round index or end money.
"""
from __future__ import annotations

import argparse
from collections import Counter, defaultdict
from contextlib import redirect_stderr
from dataclasses import dataclass, field
from io import StringIO
import json
import math
from pathlib import Path
import sys

if __package__:
    from . import atomic_io as io
else:
    import atomic_io as io

TEAMS = ("Blue", "Red")
ROLES = ("attack", "defense")
PLAYED = ("elimination", "defuse", "detonate", "time_expired")
TIERS = ("pistol", "eco", "half_force", "full_buy")
SITES = ("A", "B", "C")
TRADE_MS = 5000


def require(condition):
    if not condition:
        raise ValueError("invalid evidence")


def uint(value):
    return type(value) is int and 0 <= value <= 0xffffffff


def guid(value):
    return uint(value) and value > 0


def rows(values):
    require(isinstance(values, list) and all(isinstance(v, dict) for v in values))
    return values


def indexed(values, key):
    result = {}
    for row in rows(values):
        p = row[key]
        require(guid(p) and p not in result)
        result[p] = row
    return result


def grouped(values):
    result = defaultdict(list)
    for row in rows(values):
        n = row["round_number"]
        require(n is None or uint(n))
        result[n].append(row)
    return result


def percent(n, d):
    return round(n * 100 / d, 2) if d else None


@dataclass
class Sample:
    observed: float = 0
    eligible: int = 0
    unknown: int = 0
    excluded: int = 0

    def add(self, value, applies=True):
        if applies is False:
            self.excluded += 1
        elif applies is None or value is None:
            self.unknown += 1
        else:
            self.eligible += 1
            self.observed += value

    def rate(self):
        return {**vars(self), "pct": percent(self.observed, self.eligible)}


@dataclass
class Evidence:
    teams: dict
    active: set = field(default_factory=set)
    kills: Counter = field(default_factory=Counter)
    deaths: set = field(default_factory=set)
    assists: set = field(default_factory=set)
    uncertain_assists: set = field(default_factory=set)
    traded: set = field(default_factory=set)
    complete: bool = False
    assists_known: bool = False
    trades_known: bool = False
    survival_known: bool = False
    opening: tuple | None = None
    opening_known: bool = False
    clutches: dict | None = None
    damage: Counter | None = None
    regions: dict = field(default_factory=lambda: defaultdict(list))
    fatal_regions: dict = field(default_factory=lambda: defaultdict(list))

    def record(self, events):
        for event in events:
            self.deaths.add(event["victim"])
            if event["enemy_kill"] is True:
                self.kills[event["killer"]] += 1
        if self.complete:
            enemies = [e for e in events if e["enemy_kill"]]
            first = min((e["death_ms"] for e in enemies), default=None)
            candidates = [e for e in enemies if e["death_ms"] == first]
            self.opening_known = len(candidates) <= 1
            if len(candidates) == 1:
                e, = candidates
                self.opening = e["killer"], e["victim"]


def bounded(r):
    start, end = r.get("buy_end_ms"), r.get("post_round_ms")
    return uint(start) and uint(end) and start < end


def live(r, t):
    return uint(t) and r["buy_end_ms"] <= t <= r["post_round_ms"]


def buy_lineup(r, roster):
    players = indexed(r.get("players_at_buy_end", []), "player_state_net_guid")
    require(players.keys() <= roster.keys())
    teams = {p: (entry.get("team") or {}).get("name") for p, entry in players.items()}
    bodies = {p: (entry.get("body") or {}).get("character_net_guid") for p, entry in players.items()}
    counts = Counter(bodies.values())
    active = {p for p, body in bodies.items() if guid(body) and counts[body] == 1 and teams[p] in TEAMS}
    return Evidence(teams, active), bodies


def clutch_windows(r, ev, bodies, deaths):
    """Accept the producer's validated windows only for a continuous 5v5.

    The compact summary loses the opponent list. An award alone cannot
    establish the size of a clutch. Exclude even resolved life transitions
    here to avoid treating multiple last-player windows as separate attempts.
    """
    windows = r.get("last_player_windows")
    if (not ev.complete or r.get("last_player_gap", True) is not None
            or r.get("life_changes") != [] or not isinstance(windows, list)
            or len(ev.teams) != 10 or len(ev.active) != 10
            or Counter(ev.teams.values()) != {"Blue": 5, "Red": 5}
            or len(ev.deaths) != len(deaths)
            or any(e.get("victim_character") != bodies.get(e["victim"]) for e in deaths)):
        return None
    result = {}
    for w in rows(windows):
        p, team, t = w["player_state_net_guid"], w["team"], w["start_ms"]
        if (not guid(p) or team not in TEAMS or ev.teams.get(p) != team
                or not live(r, t) or t >= r["post_round_ms"] or team in result):
            return None
        alive = ev.active - {e["victim"] for e in deaths if e["death_ms"] <= t}
        allies = {q for q in alive if ev.teams[q] == team}
        opponents = w["opponents_at_start"]
        if (allies != {p} or not opponents or len(opponents) != len(alive) - 1
                or set(opponents) != alive - allies
                or not any(e["death_ms"] == t and ev.teams[e["victim"]] == team for e in deaths)):
            return None
        result[team] = (p, len(opponents))
    # Missing windows cannot establish zero attempts. On a continuous
    # timeline only the fourth death on each side can open a window.
    for team in TEAMS:
        losses = sorted(e["death_ms"] for e in deaths if ev.teams[e["victim"]] == team)
        if len(losses) >= 4:
            t = losses[3]
            remaining = sum(e["death_ms"] <= t for e in deaths if ev.teams[e["victim"]] != team)
            alone = len(losses) == 4 or losses[4] > t
            if alone and remaining < 5 and t < r["post_round_ms"] and team not in result:
                return None
    return dict(result.values())


def report_evidence(r, roster, contacts, trades):
    ev, bodies = buy_lineup(r, roster)
    if not bounded(r):
        return ev
    hits = [h for h in contacts if h["live_damage"] is True]
    deaths = [h for h in hits if h["fatal"] is True and h["live_kill"] is True]
    valid = bool(hits) and all(live(r, h["time_ms"]) for h in hits)
    ev.complete = (valid and r.get("unlinked_live_death") is False
                   and r.get("live_deaths") == len(deaths)
                   and r.get("live_enemy_kills") == sum(e["enemy_kill"] is True for e in deaths)
                   and all(not h["fatal"] or h["live_kill"] for h in hits))
    ev.assists_known = True
    damage = Counter()
    for h in hits:
        p, amount = h["damager"], h["damage_taken"]
        if (type(amount) not in (float, int) or not math.isfinite(amount) or amount < 0
                or (amount and type(h["enemy_damage"]) is not bool)):
            valid = False
        elif amount and h["enemy_damage"] is True:
            if p not in ev.active:
                valid = False
            else:
                damage[p] += amount
                ev.regions[p].append(h.get("regional_damage"))
    if valid and r.get("unlinked_live_death") is False:
        ev.damage = damage
    for e in deaths:
        k, v = e["killer"], e["victim"]
        if (not live(r, e["death_ms"]) or v not in ev.active or type(e["enemy_kill"]) is not bool
                or (e["enemy_kill"] and (k not in ev.active or ev.teams[k] == ev.teams[v]))):
            ev.complete = False
        if e["enemy_kill"] is True:
            ev.fatal_regions[k].append(e.get("regional_damage"))
            if e.get("assists") is None:
                ev.assists_known = False
            for assist in e.get("assists") or ():
                p = assist["player_state_net_guid"]
                if (assist["confirmed"] is True and p in roster and p not in (k, v)
                        and assist.get("opposes_victim") is not False
                        and ev.teams.get(p) in (None, ev.teams.get(k))):
                    ev.assists.add(p)
                elif p in roster:
                    ev.uncertain_assists.add(p)
                else:
                    ev.assists_known = False
    ev.record(deaths)
    if (ev.opening or (None, None)) != (r.get("opening_killer"), r.get("opening_victim")):
        ev.opening_known = False
    ev.survival_known = ev.complete and r.get("last_player_gap", True) is None
    ev.trades_known = ev.complete and len(trades) == r.get("trades")
    by_row = {e["damage_row_ordinal"]: e for e in deaths if e["enemy_kill"]}
    for trade in trades:
        prior = by_row.get(trade["first_damage_row_ordinal"])
        reply = by_row.get(trade["reply_damage_row_ordinal"])
        delay = trade["delay_ms"]
        if (not prior or not reply or not uint(delay) or not 0 < delay <= TRADE_MS
                or reply["death_ms"] - prior["death_ms"] != delay
                or prior["victim"] != trade["lost_player"] or prior["killer"] != reply["victim"]
                or not guid(prior.get("killer_character")) or prior["killer_character"] != reply["victim_character"]
                or reply["killer"] != trade["reply_player"] or prior["victim"] == reply["killer"]):
            ev.trades_known = False
        else:
            ev.traded.add(prior["victim"])
    if len(roster) == 10:
        ev.clutches = clutch_windows(r, ev, bodies, deaths)
    return ev


def gameplay_trades(events, ev):
    """One reply for the unique latest loss. Batch equal clocks implicitly."""
    if len(ev.deaths) != len(events):
        return
    ev.trades_known = True
    for reply in events:
        if not reply["enemy_kill"]:
            continue
        t, target = reply["death_ms"], reply["victim"]
        prior = [e for e in events if e["enemy_kill"] and e["killer"] == target
                 and 0 < t - e["death_ms"] <= TRADE_MS]
        if not prior:
            continue
        latest = max(e["death_ms"] for e in prior)
        candidates = [e for e in prior if e["death_ms"] == latest]
        if len(candidates) != 1:
            ev.trades_known = False
            continue
        loss, = candidates
        if (not guid(loss["killer_character"]) or loss["killer_character"] != reply["victim_character"]
                or loss["victim"] == reply["killer"]):
            ev.trades_known = False
        else:
            ev.traded.add(loss["victim"])


def gameplay_evidence(r, teams, deaths, observations, usable):
    """Only mutually linked KillData can establish player kill credit."""
    ev = Evidence(teams)
    if not bounded(r) or not usable:
        return ev
    ev.complete = ev.assists_known = True
    events = []
    for i, d in deaths:
        t = d["time_ms"]
        require(uint(t))
        if not live(r, t):
            continue
        killer, victim = d["killer"], d["victim"]
        k, v = killer["player_state_ref"], victim["player_state_ref"]
        index = d["observation_index"]
        if (d["round_status"] != "resolved" or killer["status"] != "resolved"
                or victim["status"] != "resolved" or not guid(k) or not guid(v)
                or teams.get(k) not in TEAMS or teams.get(v) not in TEAMS
                or d["kill_data_status"] != "matched" or not uint(index) or index >= len(observations)):
            ev.complete = False
            continue
        o = observations[index]
        if (not uint(o["matched_death"]) or o["matched_death"] != i
                or d["kill_data_candidates"] != 1 or o["candidate_deaths"] != 1
                or o["actor_net_guid"] != k or o["victim_ref"] != v
                or o["round_number"] != r["round_number"] or o.get("revises") is not None
                or not uint(o["time_ms"]) or not 0 <= o["time_ms"] - t <= 50
                or d["replication_lag_ms"] != o["time_ms"] - t):
            ev.complete = False
            continue
        ev.active.update((k, v))
        enemy = teams[k] != teams[v]
        events.append(dict(killer=k, victim=v, death_ms=t, enemy_kill=enemy,
                           killer_character=killer.get("pawn_ref"), victim_character=victim.get("pawn_ref")))
        if enemy:
            ev.fatal_regions[k].append(o.get("damage_region"))
            if not isinstance(o.get("assisting_players"), list):
                ev.assists_known = False
                continue
            for p in o["assisting_players"]:
                if guid(p) and p != k and teams.get(p) == teams[k]:
                    ev.assists.add(p)
                    ev.active.add(p)
                else:
                    ev.assists_known = False
    ev.record(events)
    ev.survival_known = ev.complete
    if ev.complete:
        gameplay_trades(events, ev)
    return ev


def economy(r, ev, team):
    data = r.get("starting_economy")
    pistol = r.get("pistol_round")
    if data is None or type(pistol) is not bool or team not in TEAMS:
        return None
    entries = indexed(data, "player_state_net_guid")
    members = [p for p in ev.teams if ev.teams[p] == team]
    if len(members) != 5 or not all(p in entries for p in members):
        return None
    loads = [entries[p].get("start_loadout_value") for p in members]
    money = [entries[p].get("start_money") for p in members]
    if not all(map(uint, loads + money)):
        return None
    if pistol:
        return "pistol" if all(m == 800 for m in money) else None
    return "eco" if sum(loads) < 7500 else "half_force" if sum(loads) < 19500 else "full_buy"


def site(r):
    """False excludes a non-plant. None means unverifiable site or placement."""
    plant, index = r.get("plant_ms"), r.get("plant_site")
    if not bounded(r) or r.get("objective_loss"):
        return None
    if plant is None:
        if (r["result"] in ("detonate", "defuse")
                or any(r.get(key) is not None for key in ("plant_site", "defuse_ms", "explode_ms", "planter_guid"))):
            return None
        return False
    if not live(r, plant) or not uint(index) or index >= len(SITES):
        return None
    if "site_source" in r:
        if (r["site_source"] not in ("property", "rpc", "both") or r.get("observed_site_index") != index
                or r.get("site_agrees_with_destination") is False):
            return None
    elif r.get("plant_site_source") not in ("timed_bomb", "plant_rpc", "both"):
        return None
    return SITES[index]


def retake(r, defender_won):
    # Terminal replication can trail post_round_ms within the same round.
    defuse, explode = r.get("defuse_ms"), r.get("explode_ms")
    for t in (defuse, explode):
        if t is not None and (not uint(t) or t <= r["plant_ms"]
                              or (r.get("next_open_ms") is not None and t >= r["next_open_ms"])):
            return None
    if defender_won and defuse is not None and explode is None and r["result"] == "defuse":
        return True
    if defender_won is False and defuse is None and r["result"] in ("elimination", "detonate"):
        return False
    return None


def selected(actual, expected):
    return None if actual is None else actual == expected


def scope(parent, child):
    return child if parent is True else parent


def regions(sample, values):
    for value in values:
        sample.add(value == 1 if uint(value) and value <= 2 else None)


class Metrics:
    """Separate player-round opportunities from team-round outcomes."""

    def __init__(self):
        self.kast = Sample()
        self.parts = {k: Sample() for k in "KAST"}
        self.damage = Sample()
        self.hits = Sample()
        self.fatal = Sample()
        self.multi = Sample()
        self.buckets = dict.fromkeys(("2K", "3K", "4K", "5K+"), 0)
        self.duels = {k: Sample() for k in ("all", *ROLES)}
        self.fd = Counter()
        self.clutch = Sample()
        self.attempts = {f"1v{i}": Sample() for i in range(1, 6)}
        self.attempt_counts = Counter()
        self.buys = {k: Sample() for k in TIERS}
        self.roles = {k: Sample() for k in ROLES}
        self.sites = {s: {k: Sample() for k in (*ROLES, "post_plant", "retake")} for s in SITES}

    def player_round(self, ev, p, applies):
        # A confirmed assist can be independently linked even when a
        # player's body at buy end is missing. Only use that positive fact.
        assist_only = applies is None and p in ev.assists
        kills = ev.kills[p]
        flags = (
            bool(kills) if kills or ev.complete else None,
            True if p in ev.assists else (
                False if ev.complete and ev.assists_known and p not in ev.uncertain_assists else None),
            False if p in ev.deaths else True if ev.survival_known else None,
            True if p in ev.traded else False if ev.complete and (ev.trades_known or p not in ev.deaths) else None,
        )
        for (key, sample), flag in zip(self.parts.items(), flags, strict=True):
            sample.add(flag, True if assist_only and key == "A" else applies)
        self.kast.add(True if any(flags) else None if None in flags else False, True if assist_only else applies)
        self.multi.add(kills >= 2 if ev.complete else None, applies)
        if applies and ev.complete and kills >= 2:
            self.buckets[f"{kills}K" if kills < 5 else "5K+"] += 1

    def round(self, r, ev, members, team, applies, tier, planted):
        winner, attacker = r.get("winning_team"), r.get("attacker_team")
        win = team == winner if team in TEAMS and winner in TEAMS else None
        role = None
        if team in TEAMS and attacker in TEAMS:
            role = "attack" if team == attacker else "defense"
            if (winner in TEAMS and r.get("winning_role") is not None
                    and r["winning_role"] != ("attacker" if attacker == winner else "defender")):
                role = None
        for key, sample in self.roles.items():
            sample.add(win, scope(applies, selected(role, key)))
        for key, sample in self.buys.items():
            # A complete five-player snapshot itself identifies the players
            # in that buy, including participants absent from the kill feed.
            sample.add(win, selected(tier, key) if tier is not None else scope(applies, None))
        for name, rates in self.sites.items():
            at_site = scope(applies, selected(planted, name))
            attack = scope(at_site, selected(role, "attack"))
            defense = scope(at_site, selected(role, "defense"))
            rates["attack"].add(win, attack)
            rates["defense"].add(win, defense)
            rates["post_plant"].add(win, attack)
            rates["retake"].add(retake(r, win) if defense else None, defense)

        damage = None
        if ev.damage is not None and members:
            damage = sum(ev.damage[p] for p in members)
        self.damage.add(damage, applies)
        if applies:
            for p in members:
                regions(self.hits, ev.regions.get(p, ()))
                regions(self.fatal, ev.fatal_regions.get(p, ()))
        for key, sample in self.duels.items():
            include = applies if key == "all" else scope(applies, selected(role, key))
            fk, fd = ev.opening or (None, None)
            sample.add(fk in members if ev.opening_known else None, include)
            if include and ev.opening_known and fd in members:
                self.fd[key] += 1

        size = None
        if ev.clutches is not None:
            size = next((ev.clutches[p] for p in members if p in ev.clutches), 0)
        self.clutch.add(bool(size) if size is not None else None, applies)
        if applies and size:
            self.attempt_counts[f"1v{size}"] += 1
        for i, sample in enumerate(self.attempts.values(), 1):
            sample.add(win, scope(applies, selected(size, i)))

    def output(self):
        duels = {}
        for key, sample in self.duels.items():
            fk, fd = sample.observed, self.fd[key]
            duels[key] = {**vars(sample), "fk": fk, "fd": fd, "fk_pct": percent(fk, fk + fd)}
        return {
            "kast": {**self.kast.rate(), "breakdown": {k: v.rate() for k, v in self.parts.items()}},
            "adr": {**vars(self.damage), "value": round(self.damage.observed / self.damage.eligible, 2)
                    if self.damage.eligible else None},
            "hs": {**self.hits.rate(), "unknown_rounds": self.damage.unknown},
            "fatal_hs": self.fatal.rate(),
            "opening": duels,
            "multi_kills": {**vars(self.multi), **self.buckets},
            "clutches": {**vars(self.clutch), **{
                k: {**s.rate(), "attempts": self.attempt_counts[k], "wins": s.observed}
                for k, s in self.attempts.items()}},
            "economy": {k: v.rate() for k, v in self.buys.items()},
            "sides": {k: v.rate() for k, v in self.roles.items()},
            "sites": {s: {k: v.rate() for k, v in rates.items()} for s, rates in self.sites.items()},
        }


def confirmed(r, report):
    if r.get("score_award") is True or r.get("result") == "surrendered":
        return False
    if not uint(r.get("round_number")) or r.get("result") not in PLAYED:
        return None
    if report:
        return True if r.get("has_played_result") is True else None
    start, native = r.get("start_ms"), r.get("native_start_ms")
    if uint(start) and uint(native) and 0 <= start - native <= 1 and r.get("winning_team") in TEAMS:
        return True
    return None


def summarize(roster, rounds, evidence, awards, report):
    players = {p: Metrics() for p in roster}
    teams = {t: Metrics() for t in TEAMS}
    seen = set()
    counts = Sample(excluded=awards)
    for r in rounds:
        n = r.get("round_number")
        if n is not None:
            require(uint(n) and n not in seen)
            seen.add(n)
        played = confirmed(r, report)
        counts.add(True, played)
        ev = evidence(r) if played else Evidence({})
        planted = site(r) if played else None
        tiers = {t: economy(r, ev, t) for t in TEAMS}
        for p, metrics in players.items():
            team = ev.teams.get(p)
            applies = scope(played, True if p in ev.active else None)
            metrics.player_round(ev, p, applies)
            metrics.round(r, ev, {p}, team, applies, tiers.get(team), planted)
            # A stable roster team may identify an unknown player-round,
            # but cannot supply participation, a survival or a buy lineup.
            assigned = team if team in TEAMS else roster[p]
            if assigned in teams:
                teams[assigned].player_round(ev, p, applies)
        for t, metrics in teams.items():
            members = {p for p in players if ev.teams.get(p) == t}
            metrics.round(r, ev, members, t, played, tiers[t], planted)
    names = {t: f"T{i}" for i, t in enumerate(teams, 1)}
    return {"source": "match_report" if report else "gameplay",
            "rounds": vars(counts),
            "players": [{"id": f"P{i}", "team": names.get(roster[p]), **m.output()}
                        for i, (p, m) in enumerate(players.items(), 1)],
            "teams": [{"id": names[t], **m.output()} for t, m in teams.items()]}


def gameplay(doc):
    require(type(doc["schema_version"]) is int and doc["schema_version"] == 1)
    players = indexed(doc["players"], "actor_net_guid")
    teams = {}
    for p, row in players.items():
        team = row.get("team")
        if "blue_reports" in row or "red_reports" in row:
            blue, red = row.get("blue_reports"), row.get("red_reports")
            require(uint(blue) and uint(red))
            expected = "Blue" if blue and not red else "Red" if red and not blue else None
            require(team == expected)
        teams[p] = team
    coverage = doc.get("coverage", {})
    counts = doc.get("counts", {})
    usable = (coverage.get("block_verdict") == "passed" and coverage.get("kill_data_supported") is True
              and coverage.get("team_reports_supported") is True
              and all(coverage.get(k) == 0 for k in ("partial_rows", "decode_errors", "unknown_events")))
    deaths = defaultdict(list)
    observations = rows(doc.get("kill_data", []))
    ordinals = set()
    for i, d in enumerate(rows(doc.get("deaths", []))):
        ordinal = d["event_row_ordinal"]
        require(uint(ordinal) and ordinal not in ordinals)
        ordinals.add(ordinal)
        require(d["round_number"] is None or uint(d["round_number"]))
        deaths[d["round_number"]].append((i, d))
    usable = (usable and "deaths" in doc and "kill_data" in doc and not deaths[None]
              and counts.get("deaths", len(doc["deaths"])) == len(doc["deaths"]))
    rounds = rows(doc["rounds"])
    awards = rows(doc.get("awarded", []))
    for key, table in (("players", players), ("played", rounds), ("awarded", awards)):
        require(counts.get(key, len(table)) == len(table))
    if (counts.get("unplaced_spike_events") or counts.get("repeated_spike_values")
            or coverage.get("partial_rows") or coverage.get("decode_errors") or coverage.get("unknown_events")):
        rounds = [dict(r, objective_loss=True) for r in rounds]

    def evidence(r):
        return gameplay_evidence(r, teams, deaths[r["round_number"]], observations, usable)

    return summarize(teams, rounds, evidence, len(awards), False)


def read_json(path):
    doc = io.strict_json_loads(path.read_text(encoding="utf-8"))
    require(isinstance(doc, dict))
    return doc


def read_report(path):
    """Load the checked streams once for all downstream projections."""
    receipt = read_json(path / "receipt.json")
    require(uint(receipt["schema_version"]) and receipt["schema_version"] == 1
            and receipt["trade_window_ms"] == TRADE_MS)
    require(not receipt["counts"].get("rejected") and not receipt["counts"].get("analysis_withheld"))

    def checked(name):
        source = path / name
        require(io.sha256_file(source) == receipt["output_sha256"][name])
        return source

    def stream(name):
        data = list(io.iter_json_objects(checked(name + ".ndjson")))
        require(len(data) == receipt["counts"][name])
        return data

    doc = read_json(checked("match.json"))
    require(uint(doc["schema_version"]) and doc["schema_version"] == 1)
    rounds = stream("rounds")
    for compact, r in zip(rows(doc["rounds"]), rounds, strict=True):
        for key in ("round_number", "has_played_result", "result", "winning_team", "attacker_team"):
            require(compact[key] == r[key])
        # Keep the confirmed-result extensions from match.json.
        for key, value in compact.items():
            r.setdefault(key, value)
    return dict(doc, rounds=rounds, contacts=stream("contacts"), trades=stream("trades"))


def match_report(path):
    return report_metrics(read_report(path))


def report_metrics(doc):
    """Compact summaries lack lineup and combat streams. Keep those rates unknown."""
    roster = indexed(doc["players"], "player_state_net_guid")
    rounds = rows(doc["rounds"])
    records = rows(doc.get("contacts", []))
    require(len({h["damage_row_ordinal"] for h in records}) == len(records))
    contacts, trades = grouped(records), grouped(doc.get("trades", []))

    def evidence(r):
        n = r["round_number"]
        if "contacts" not in doc:
            return Evidence({p: row.get("team") for p, row in roster.items()})
        return report_evidence(r, roster, contacts[n], trades[n])

    awards = doc["awarded_unplayed"]
    require(uint(awards))
    return summarize({p: row.get("team") for p, row in roster.items()}, rounds, evidence, awards, True)


DEFINITIONS = (
    "Labels are local to one input. Repeated inputs are separate matches.",
    "Observed is the numerator or measured total. Eligible units have known outcomes. "
    "Unknown lacks evidence. Excluded is outside the population. Unstarted awards appear only in round totals.",
    "K/A/S/T count rounds with enemy kill, confirmed assist, no live death, or a trade within 5000 ms. "
    "Team KAST and multi-kills pool player-rounds. Team ADR sums enemy damage per measured team-round.",
    "HS uses positive enemy hits with region 0, 1 or 2. Fatal HS uses killing blows only. "
    "Gameplay JSON only establishes participation through linked deaths, kills and assists. "
    "It lacks all-hit damage and continuous lineup evidence.",
    "FK% uses FK / (FK + FD). Clutches require continuous 5v5 starting lineups and verified windows.",
    "Site rates require an explicitly observed site. Retake wins require a subsequent defuse.",
    "Economy requires five starting snapshots and an explicit pistol flag. Non-pistol mean loadout "
    "thresholds are 1500 for half/force and 3900 for full buy.",
)


def markdown(doc):
    lines = ["# Tactical metrics", "", "vrfkit.tactical_metrics v1", "", *("- " + d for d in DEFINITIONS), "",
             "Rates show observed/eligible followed by unknown and excluded counts.", ""]

    def number(value, unit=""):
        return "?" if value is None else f"{value:g}{unit}"

    def rate(s):
        return f"{number(s['pct'], '%')} ({s['observed']}/{s['eligible']}, {s['unknown']}?, {s['excluded']} out)"

    for i, match in enumerate(doc["matches"], 1):
        rounds = match["rounds"]
        lines.extend([f"## Match {i} ({match['source']})", "",
                      f"{rounds['eligible']} confirmed rounds, {rounds['unknown']} unknown, "
                      f"{rounds['excluded']} excluded.", "",
                      "| Label | Team | KAST | ADR | HS | FK | FD | FK% | Clutches |",
                      "|---|---|---:|---:|---:|---:|---:|---:|---:|"])
        for m in match["teams"] + match["players"]:
            opening, clutch = m["opening"]["all"], m["clutches"]
            attempts = clutch["observed"] if clutch["eligible"] else "?"
            lines.append(f"| {m['id']} | {m.get('team') or '-'} | {number(m['kast']['pct'], '%')} "
                         f"| {number(m['adr']['value'])} | {number(m['hs']['pct'], '%')} "
                         f"| {opening['fk']} | {opening['fd']} | {number(opening['fk_pct'], '%')} | {attempts} |")
        lines.append("")
        for m in match["teams"] + match["players"]:
            kast, adr, multi = m["kast"], m["adr"], m["multi_kills"]
            lines.extend([f"### {m['id']} {m.get('team') or ''}".rstrip(), "",
                          f"- KAST {rate(kast)}",
                          "- " + ", ".join(f"{k} {rate(v)}" for k, v in kast["breakdown"].items()),
                          f"- ADR {number(adr['value'])} over {adr['eligible']} rounds, {adr['unknown']} unknown",
                          f"- HS {rate(m['hs'])}, fatal HS {rate(m['fatal_hs'])}",
                          "- " + ", ".join(f"{k} {multi[k]}" for k in ("2K", "3K", "4K", "5K+"))
                          + f" over {multi['eligible']} player-rounds, {multi['unknown']} unknown"])
            for name, d in m["opening"].items():
                lines.append(f"- Opening {name} FK {d['fk']}, FD {d['fd']}, FK% {number(d['fk_pct'], '%')} "
                             f"over {d['eligible']} rounds, {d['unknown']} unknown")
            for label, group in (("Clutch", {k: v for k, v in m["clutches"].items() if k.startswith("1v")}),
                                 ("Buy", m["economy"]), ("Side", m["sides"]), *m["sites"].items()):
                lines.append(f"- {label} " + " / ".join(f"{k} {rate(v)}" for k, v in group.items()))
            lines.append("")
    return "\n".join(lines)


class Parser(argparse.ArgumentParser):
    def error(self, message):
        # argparse otherwise quotes invalid options, choices and paths.
        self.exit(2, "Invalid tactical metrics arguments. Use --help for usage.\n")


class Input(argparse.Action):
    def __call__(self, parser, namespace, values, option_string=None):
        if namespace.sources is None:
            namespace.sources = []
        namespace.sources.append((self.const, values))


def document(matches):
    return {"schema": "vrfkit.tactical_metrics", "schema_version": 1,
            "definitions": list(DEFINITIONS), "matches": matches}


def publish(args):
    inputs = [p for kind, p in args.sources if kind == "gameplay"]
    reports = [p.resolve() for kind, p in args.sources if kind == "report"]
    path = args.output
    targets = [path]
    if args.format == "both":
        base = path.with_suffix("") if path.suffix in (".json", ".md") else path
        targets = [Path(str(base) + ext) for ext in (".json", ".md")]
    for target in targets:
        io.refuse_input_path(target, inputs)
        require(not any(io.output_entry(target).is_relative_to(p) for p in reports))
        io.require_regular_output(target)
    matches = [gameplay(read_json(p)) if kind == "gameplay" else match_report(p) for kind, p in args.sources]
    doc = document(matches)
    if args.format == "both":
        with io.staged_pair(*targets) as (first, second):
            io.atomic_write_json(first, doc, allow_nan=False)
            io.atomic_write_text(second, markdown(doc))
    elif args.format == "json":
        io.atomic_write_json(path, doc, allow_nan=False)
    else:
        io.atomic_write_text(path, markdown(doc))


def main(argv=None):
    parser = Parser(prog="tactical_metrics", description=__doc__, allow_abbrev=False)
    parser.add_argument("--gameplay-json", dest="sources", action=Input, const="gameplay", type=Path, metavar="FILE")
    parser.add_argument("--match-report", dest="sources", action=Input, const="report", type=Path, metavar="DIR")
    parser.add_argument("--format", choices=("json", "markdown", "both"), default="json")
    parser.add_argument("--output", required=True, type=Path, metavar="PATH",
                        help="Output file. With both, write sibling PATH.json and PATH.md (replace .json or .md).")
    args = parser.parse_args(argv)
    if not args.sources:
        parser.error("missing input")
    try:
        # Even cleanup diagnostics from staged_pair can contain private paths.
        with redirect_stderr(StringIO()):
            publish(args)
    except (OSError, ValueError, KeyError, TypeError, AttributeError, OverflowError, RecursionError, IndexError):
        print("Tactical metrics input or publication failed.", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
