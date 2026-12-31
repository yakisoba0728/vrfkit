"""Combat evidence for one confirmed round, before population aggregation."""

from __future__ import annotations

import math
from collections import Counter, defaultdict

from ..core.errors import require
from ..core.privacy import TEAMS, unsigned
from .inputs import TRADE_MS, indexed, rows


def bounded(r: dict) -> bool:
    lo, hi = r.get("buy_end_ms"), r.get("post_round_ms")
    return unsigned(lo) and unsigned(hi) and lo < hi


def live(r: dict, time_ms: object) -> bool:
    return unsigned(time_ms) and r["buy_end_ms"] <= time_ms <= r["post_round_ms"]


def guid(value: object) -> bool:
    return unsigned(value) and value > 0


class Evidence:
    """Mutable per-round accumulator. Unknown negative facts remain distinct from zero."""

    def __init__(self, teams: dict) -> None:
        self.teams = teams
        self.active: set[int] = set()
        self.kills: Counter[int] = Counter()
        self.deaths: set[int] = set()
        self.assists: set[int] = set()
        self.uncertain_assists: set[int] = set()
        self.traded: set[int] = set()
        self.complete = self.assists_known = self.trades_known = self.survival_known = False
        self.opening: tuple[int, int] | None = None
        self.opening_known = False
        self.clutches: dict[int, int] | None = None
        self.damage: Counter | None = None
        self.regions: defaultdict[int, list[int | None]] = defaultdict(list)
        self.fatal_regions: defaultdict[int, list[int | None]] = defaultdict(list)

    def record(self, events: list[dict]) -> None:
        opponents = [e for e in events if e["enemy_kill"] is True]
        self.deaths.update(e["victim"] for e in events)
        self.kills.update(e["killer"] for e in opponents)
        if self.complete:
            time = min((e["death_ms"] for e in opponents), default=None)
            first = [(e["killer"], e["victim"]) for e in opponents if e["death_ms"] == time]
            self.opening_known = len(first) <= 1
            self.opening = first[0] if len(first) == 1 else None

    def kast(self, player: int) -> dict[str, bool | None]:
        def known(positive: bool, negative: bool) -> bool | None:
            return True if positive else False if negative else None

        return {
            "K": known(self.kills[player] > 0, self.complete),
            "A": known(
                player in self.assists,
                self.complete and self.assists_known and player not in self.uncertain_assists,
            ),
            "S": False if player in self.deaths else True if self.survival_known else None,
            "T": known(
                player in self.traded, self.complete and (self.trades_known or player not in self.deaths)
            ),
        }


def _native_trades(evidence: Evidence, events: list[dict]) -> None:
    """Resolve only the latest loss in the inclusive window, batching ties by death clock."""
    if len(evidence.deaths) != len(events):
        return
    evidence.trades_known = True
    latest: dict[int, list[dict]] = {}
    for hit in sorted(events, key=lambda e: e["death_ms"]):
        if not hit["enemy_kill"]:
            continue
        time = hit["death_ms"]
        latest.setdefault(time, []).append(hit)
    losses: dict[int, list[dict]] = {}
    for time, replies in latest.items():
        batch = defaultdict(list)
        for reply in replies:
            batch[reply["killer"]].append(reply)
            possible = losses.get(reply["victim"])
            if not possible or time - possible[0]["death_ms"] > TRADE_MS:
                continue
            prior = possible[0]
            if (
                len(possible) == 1
                and guid(prior["killer_character"])
                and guid(reply["victim_character"])
                and prior["killer_character"] == reply["victim_character"]
                and prior["victim"] != reply["killer"]
            ):
                evidence.traded.add(prior["victim"])
            else:
                evidence.trades_known = False
        losses.update(batch)


def _linked_observation(index: int, death: dict, observations: list[dict], teams: dict) -> dict | None:
    who, target = death["killer"], death["victim"]
    k, v = who["player_state_ref"], target["player_state_ref"]
    link = death["observation_index"]
    if not (
        death["round_status"] == who["status"] == target["status"] == "resolved"
        and guid(k)
        and guid(v)
        and teams.get(k) in TEAMS
        and teams.get(v) in TEAMS
        and death["kill_data_status"] == "matched"
        and unsigned(link)
        and link < len(observations)
    ):
        return None
    row = observations[link]
    if not (
        unsigned(row["matched_death"])
        and row["matched_death"] == index
        and unsigned(death["kill_data_candidates"])
        and unsigned(row["candidate_deaths"])
        and death["kill_data_candidates"] == row["candidate_deaths"] == 1
        and guid(row["actor_net_guid"])
        and guid(row["victim_ref"])
        and row["actor_net_guid"] == k
        and row["victim_ref"] == v
        and unsigned(row["round_number"])
        and row["round_number"] == death["round_number"]
        and row.get("revises") is None
        and unsigned(death["replication_lag_ms"])
        and unsigned(row["time_ms"])
        and 0 <= row["time_ms"] - death["time_ms"] <= 50
        and row["time_ms"] - death["time_ms"] == death["replication_lag_ms"]
    ):
        return None
    return row


def gameplay_round(r: dict, teams: dict, deaths: list, observations: list, usable: bool) -> Evidence:
    ev = Evidence(teams)
    if not usable or not bounded(r):
        return ev
    ev.complete = ev.assists_known = True
    linked = []
    for index, death in deaths:
        time = death["time_ms"]
        require(unsigned(time))
        if not live(r, time):
            continue
        observation = _linked_observation(index, death, observations, teams)
        if observation is None:
            ev.complete = False
            continue
        k, v = observation["actor_net_guid"], observation["victim_ref"]
        ev.active.update((k, v))
        enemy = teams[k] != teams[v]
        linked.append(
            {
                "killer": k,
                "victim": v,
                "death_ms": time,
                "enemy_kill": enemy,
                "killer_character": death["killer"].get("pawn_ref"),
                "victim_character": death["victim"].get("pawn_ref"),
            }
        )
        if not enemy:
            continue
        ev.fatal_regions[k].append(observation.get("damage_region"))
        assists = observation.get("assisting_players")
        if not isinstance(assists, list):
            ev.assists_known = False
            continue
        for player in assists:
            if guid(player) and player != k and teams.get(player) == teams[k]:
                ev.assists.add(player)
                ev.active.add(player)
            else:
                ev.assists_known = False
    ev.record(linked)
    ev.survival_known = ev.complete
    if ev.complete:
        _native_trades(ev, linked)
    return ev


def _clutches(r: dict, ev: Evidence, bodies: dict, deaths: list[dict]) -> dict[int, int] | None:
    """Verify last-player windows against all ten lives, including missing windows."""
    windows = r.get("last_player_windows")
    if not (
        ev.complete
        and r.get("last_player_gap", True) is None
        and r.get("life_changes") == []
        and isinstance(windows, list)
        and len(ev.active) == len(ev.teams) == 10
        and Counter(ev.teams.values()) == {"Blue": 5, "Red": 5}
        and len(ev.deaths) == len(deaths)
        and all(e.get("victim_character") == bodies.get(e["victim"]) for e in deaths)
    ):
        return None
    witnessed = {}
    for window in rows(windows):
        player = window["player_state_net_guid"]
        team, time = window["team"], window["start_ms"]
        if (
            not guid(player)
            or team not in TEAMS
            or ev.teams.get(player) != team
            or not live(r, time)
            or time >= r["post_round_ms"]
            or team in witnessed
        ):
            return None
        losses = {e["victim"] for e in deaths if e["death_ms"] <= time}
        allies = {p for p in ev.active - losses if ev.teams[p] == team}
        remaining = ev.active - losses - allies
        others = window["opponents_at_start"]
        if (
            allies != {player}
            or not remaining
            or not isinstance(others, list)
            or not all(map(guid, others))
            or len(others) != len(remaining)
            or set(others) != remaining
        ):
            return None
        if not any(e["death_ms"] == time and ev.teams[e["victim"]] == team for e in deaths):
            return None
        witnessed[team] = (player, len(others))
    for team in TEAMS:
        times = sorted(e["death_ms"] for e in deaths if ev.teams[e["victim"]] == team)
        if team in witnessed or len(times) < 4:
            continue
        fourth = times[3]
        if fourth >= r["post_round_ms"] or (len(times) > 4 and times[4] == fourth):
            continue
        if sum(e["death_ms"] <= fourth and ev.teams[e["victim"]] != team for e in deaths) < 5:
            return None
    return dict(witnessed.values())


def _report_trades(r: dict, ev: Evidence, deaths: list[dict], trades: list[dict]) -> None:
    by_row = {e["damage_row_ordinal"]: e for e in deaths if e["enemy_kill"]}
    ev.trades_known = ev.complete and unsigned(r.get("trades")) and len(trades) == r.get("trades")
    for row in trades:
        if not (
            unsigned(row["first_damage_row_ordinal"], (1 << 64) - 1)
            and unsigned(row["reply_damage_row_ordinal"], (1 << 64) - 1)
            and guid(row["lost_player"])
            and guid(row["reply_player"])
        ):
            ev.trades_known = False
            continue
        first = by_row.get(row["first_damage_row_ordinal"])
        reply = by_row.get(row["reply_damage_row_ordinal"])
        delay = row["delay_ms"]
        if (
            first
            and reply
            and unsigned(delay)
            and 0 < delay <= TRADE_MS
            and reply["death_ms"] - first["death_ms"] == delay
            and first["victim"] == row["lost_player"]
            and first["killer"] == reply["victim"]
            and guid(first.get("killer_character"))
            and guid(reply.get("victim_character"))
            and first["killer_character"] == reply["victim_character"]
            and reply["killer"] == row["reply_player"]
            and first["victim"] != reply["killer"]
        ):
            ev.traded.add(first["victim"])
        else:
            ev.trades_known = False


def _report_damage(ev: Evidence, hits: list[dict], valid: bool) -> None:
    damage: Counter[int] = Counter()
    for hit in hits:
        player, amount = hit["damager"], hit["damage_taken"]
        if type(amount) not in (int, float) or not math.isfinite(amount) or amount < 0:
            valid = False
        elif amount:
            if type(hit["enemy_damage"]) is not bool:
                valid = False
            elif hit["enemy_damage"]:
                if not guid(player) or player not in ev.active:
                    valid = False
                    continue
                damage[player] += amount
                ev.regions[player].append(hit.get("regional_damage"))
    if valid:
        ev.damage = damage


def report_round(r: dict, roster: dict, contacts: list[dict], trades: list[dict]) -> Evidence:
    lineup = indexed(r.get("players_at_buy_end", []), "player_state_net_guid")
    require(lineup.keys() <= roster.keys())
    teams = {p: (row.get("team") or {}).get("name") for p, row in lineup.items()}
    bodies = {p: (row.get("body") or {}).get("character_net_guid") for p, row in lineup.items()}
    ev = Evidence(teams)
    frequencies = Counter(bodies.values())
    ev.active.update(
        p for p, body in bodies.items() if guid(body) and frequencies[body] == 1 and teams[p] in TEAMS
    )
    if not bounded(r):
        return ev
    hits = [h for h in contacts if h["live_damage"] is True]
    deaths = [e for e in hits if e["fatal"] is True and e["live_kill"] is True]
    valid = bool(hits) and all(live(r, e["time_ms"]) for e in hits) and r.get("unlinked_live_death") is False
    _report_damage(ev, hits, valid)
    ev.complete = (
        valid
        and unsigned(r.get("live_deaths"))
        and r["live_deaths"] == len(deaths)
        and unsigned(r.get("live_enemy_kills"))
        and r["live_enemy_kills"] == sum(e["enemy_kill"] is True for e in deaths)
        and all(not e["fatal"] or e["live_kill"] for e in hits)
    )
    ev.assists_known = True
    for hit in deaths:
        k, v = hit["killer"], hit["victim"]
        require((k is None or unsigned(k)) and (v is None or unsigned(v)))
        if (
            not live(r, hit["death_ms"])
            or v not in ev.active
            or type(hit["enemy_kill"]) is not bool
            or hit["enemy_kill"]
            and (k not in ev.active or teams[k] == teams[v])
        ):
            ev.complete = False
        if hit["enemy_kill"] is not True:
            continue
        ev.fatal_regions[k].append(hit.get("regional_damage"))
        if hit.get("assists") is None:
            ev.assists_known = False
        for assist in hit.get("assists") or ():
            p = assist["player_state_net_guid"]
            if not guid(p) or p not in roster:
                ev.assists_known = False
            elif (
                assist["confirmed"] is True
                and p not in (k, v)
                and assist.get("opposes_victim") is not False
                and teams.get(p) in (None, teams.get(k))
            ):
                ev.assists.add(p)
            else:
                ev.uncertain_assists.add(p)
    ev.record(deaths)
    if (ev.opening or (None, None)) != (r.get("opening_killer"), r.get("opening_victim")):
        ev.opening_known = False
    ev.survival_known = ev.complete and r.get("last_player_gap", True) is None
    _report_trades(r, ev, deaths, trades)
    if len(roster) == 10:
        ev.clutches = _clutches(r, ev, bodies, deaths)
    return ev
