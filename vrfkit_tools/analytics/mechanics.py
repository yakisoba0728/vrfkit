"""Anonymous first-bullet mechanics and round outcomes.

Inputs are an export directory or a v1 match report (directory, JSON, or
dictionary). Optional report streams are shots (player, round_number, time_ms,
velocity, yaw, damage_ms, kill_ms), movement (see sensitivity_profiles), flashes
(player, eye, yaw, pitch, point) and ultimates (player, round_number, full,
cast). Player references in evidence are local player-state keys. Output uses
one-based roster positions only. Times are milliseconds, positions cm, speeds
cm/s and angles degrees. Missing observations are never inferred as hits.
"""
from __future__ import annotations

import math
from bisect import bisect_right
from collections import Counter, defaultdict
from itertools import combinations, groupby
from operator import itemgetter
from pathlib import Path
from statistics import fmean
from typing import TypedDict

from ..core.errors import MissingDependency, require, service
from .inputs import Match, Source, load_match, optional
from .sensitivity import sensitivity_profiles

_TEAMS = ("Blue", "Red")
_STATE = "player_state_net_guid"
_TIME = itemgetter("time_ms")


class MechanicsReport(TypedDict, total=False):
    players: list[dict]
    rounds: list[dict]
    duos: list[dict]
    sensitivity: list[dict]


def movement_state(velocity, yaw, *, airborne=False, threshold=10., deadzone=100.):
    """Classify the speed band, then the dominant local axis. No keypress is implied."""
    x, y, z = velocity
    require(all(math.isfinite(v) for v in (x, y, z, yaw, threshold, deadzone)) and 0 <= threshold <= deadzone)
    if airborne or abs(z) > 1:
        return "airborne"
    speed = math.hypot(x, y)
    if speed <= threshold:
        return "standing"
    if speed <= deadzone:
        return "counter_strafe_deadzone"
    c, s = math.cos(math.radians(yaw)), math.sin(math.radians(yaw))
    return "lateral_ad" if abs(y * c - x * s) > abs(x * c + y * s) else "forward_back_ws"


def _angle(eye, yaw, pitch, point):
    x, y, z = (b - a for a, b in zip(eye, point, strict=True))
    distance = math.hypot(x, y, z)
    require(all(math.isfinite(v) for v in (distance, yaw, pitch)))
    if not distance:
        return None
    yaw = math.radians(yaw)
    pitch = (pitch + 180) % 360 - 180
    projected = x * math.cos(yaw) + y * math.sin(yaw)
    dot = (projected * math.cos(math.radians(pitch)) + z * math.sin(math.radians(pitch))) / distance
    dot = min(1., max(-1., dot))
    return dict(distance_cm=round(distance, 2), dot=round(dot, 6),
                angle_deg=round(math.degrees(math.acos(dot)), 3),
                elevation_delta_deg=round(math.degrees(math.atan2(z, math.hypot(x, y))) - pitch, 3))


def bang3d(eye, yaw, pitch, point, *, radius_cm=6500.):
    """Geometric gaze only, without an occlusion or flash-duration claim."""
    require(math.isfinite(radius_cm) and radius_cm > 0)
    view = _angle(eye, yaw, pitch, point)
    if not view or view["distance_cm"] > radius_cm:
        return None
    angle = view["angle_deg"]
    return dict(view, gaze="looked_at" if angle <= 45 else "partial_turn" if angle < 90 else "dodged")


def segment_shots(shots, *, gap_ms=350):
    """Group one player's shots within one round. Only linked impacts count."""
    require(type(gap_ms) is int and gap_ms >= 0)
    groups = []
    for shot in sorted(shots, key=_TIME):
        if (not groups or shot["time_ms"] - groups[-1][-1]["time_ms"] > gap_ms
                or shot.get("weapon") != groups[-1][-1].get("weapon")):
            groups.append([])
        groups[-1].append(shot)
    results = []
    for group in groups:
        first, n = group[0], len(group)
        start = first["time_ms"]
        state = None
        if first.get("velocity") is not None and first.get("yaw") is not None:
            state = movement_state(first["velocity"], first["yaw"], airborne=first.get("airborne", False))

        def delay(key):
            return min((r[key] - start for r in group if r.get(key) is not None and r[key] >= r["time_ms"]),
                       default=None)

        target = next((s["target"] for s in group if s.get("target") is not None), None)
        point = first.get("targets", {}).get(target)
        prior = first.get("pre_aim")
        pre_angle = None
        if prior and target in prior["targets"]:
            view = _angle(prior["eye"], prior["yaw"], prior["pitch"], prior["targets"][target])
            pre_angle = view and view["angle_deg"]
        angle = None
        if point is not None and first.get("eye") is not None:
            view = _angle(first["eye"], first["yaw"], first["pitch"], point)
            angle = view and view["angle_deg"]
        results.append(dict(start_ms=start, shots=n, pattern="tap" if n == 1 else "burst" if n <= 4 else "spray",
                            movement=state, aim_error_deg=angle, pre_aim_error_deg=pre_angle,
                            time_to_damage_ms=delay("damage_ms"),
                            time_to_kill_ms=delay("kill_ms")))
    return results


def round_reason(row):
    """Highest-priority supported tag. Economy inputs are mean starting loadouts."""
    if row.get("winning_team") not in _TEAMS:
        return None
    ceremony = row.get("ceremony")
    if ceremony == "AceCeremony_C" or row.get("max_kills", 0) >= 5:
        return "Ace"
    if ceremony == "ClutchCeremony_C" or row.get("clutch_player"):
        return "Clutch"
    if ceremony == "FlawlessCeremony_C" or row.get("winner_deaths") == 0:
        return "Flawless"
    if row.get("result") == "defuse" or row.get("defuse_ms") is not None:
        return "Retake"
    if row.get("result") == "detonate" or row.get("plant_ms") is not None:
        return "Post-Plant"
    if row.get("result") == "time_expired":
        return "Time Expired"
    if row.get("max_deficit", 0) >= 2:
        return "Man-Down Comeback"
    ours, theirs = row.get("winner_loadout"), row.get("loser_loadout")
    if ours is not None and theirs is not None:
        if theirs - ours >= 2500:
            return "Thrifty"
        if ours < 2000 <= theirs:
            return "Eco"
        if theirs < 2000 <= ours:
            return "Anti-Eco"
    if row.get("opening_operator"):
        return "Op First-Pick"
    if row.get("winner_trades", 0) >= 2:
        return "Multi-Trade"
    if row.get("attacker_team") in _TEAMS and 0 <= row.get("duration_ms", math.inf) <= 25000:
        return "Rush" if row["winning_team"] == row["attacker_team"] else "Anti-Rush"
    return "Elimination" if row.get("result") == "elimination" else None


def _mean(values):
    observed = [v for v in values if v is not None]
    return round(fmean(observed), 2) if observed else None


def _numeric(v):
    require(v is None or type(v) in (int, float) and math.isfinite(v) and 0 <= v <= 1e9)
    return v


def _score(player, hits, deaths, rounds):
    state = player[_STATE]
    shots = [h for h in hits if h.get("damager") == state and h.get("regional_damage") in (0, 1, 2)
             and h.get("enemy_damage") and h.get("live_damage") and h.get("damage_taken", 0) > 0
             and str(h.get("equippable_class", "")).startswith("/Game/Equippables/Guns/")]
    kills = [d for d in deaths if d.get("killer") == state and d.get("enemy_kill")]
    damage = _numeric(player.get("enemy_damage_taken_by_targets"))
    result = dict(team=player.get("team") if player.get("team") in _TEAMS else None,
                  acs=_numeric(player.get("score_per_confirmed_round")),
                  adr=round(damage / rounds, 1) if damage is not None and rounds else None,
                  hits=len(shots), head_hits=sum(h["regional_damage"] == 1 for h in shots),
                  observed_kills=len(kills), head_kills=sum(h.get("regional_damage") == 1 for h in kills))
    for key, fallback in (("kills", "live_enemy_kills"), ("deaths", "live_deaths"), ("assists", "confirmed_assists")):
        value = player.get("last_" + key)
        result[key] = _numeric(value if value is not None else player.get(fallback))
    return result


def _rounds(doc, teams, deaths):
    by_round = defaultdict(list)
    trades = Counter((r["round_number"], teams.get(r["reply_player"])) for r in optional(doc, "trades"))
    for hit in sorted(deaths, key=lambda h: h.get("death_ms") or h["time_ms"]):
        by_round[hit["round_number"]].append(hit)
    economy = defaultdict(list)
    for r in optional(doc, "economy"):
        team = teams.get(r.get(_STATE))
        if team and r.get("round_number") is not None:
            economy[r["round_number"], team].append(r)
    for r in doc["rounds"]:
        n = r["round_number"]
        require(type(n) is int and 0 <= n <= 10000)
        winner = r.get("winning_team")
        winner = winner if winner in _TEAMS else None
        kills, losses, deficit = Counter(), Counter(), 0
        enemy = "Red" if winner == "Blue" else "Blue"
        opening = False
        for _, simultaneous in groupby(by_round[n], lambda h: h.get("death_ms") or h["time_ms"]):
            losses.update(teams.get(hit["victim"]) for hit in simultaneous)
            deficit = max(deficit, losses[winner] - losses[enemy])
        for hit in by_round[n]:
            if hit.get("enemy_kill") and teams.get(hit["killer"]) == winner:
                kills[hit["killer"]] += 1
                if (hit["killer"] == r.get("opening_killer")
                        and hit.get("death_ms", hit["time_ms"]) == r.get("opening_death_ms")):
                    opening = "/Boltsniper/" in str(hit.get("equippable_class"))
        means = {}
        for team in _TEAMS:
            records = economy[n, team]
            means[team] = {k: _mean(_numeric(e.get(k)) for e in records) for k in
                           ("start_money", "end_money", "start_loadout_value")}
        facts = dict(r, winner_trades=trades[n, winner], opening_operator=opening,
                     max_kills=max(kills.values(), default=0), max_deficit=deficit,
                     winner_loadout=means.get(winner, {}).get("start_loadout_value"),
                     loser_loadout=means[enemy]["start_loadout_value"])
        if by_round[n] and len(by_round[n]) == r.get("live_deaths") and not r.get("unlinked_live_death"):
            facts["winner_deaths"] = losses[winner]
        if r.get("post_round_ms") is not None and r.get("buy_end_ms") is not None:
            facts["duration_ms"] = r["post_round_ms"] - r["buy_end_ms"]
        yield dict(round_number=n, winner=winner, reason=round_reason(facts), economy=means)


def _duos(teams, deaths, trades, rounds, labels):
    replies = {t["first_damage_row_ordinal"]: t["reply_player"] for t in trades}
    openings = {(r["round_number"], r.get("opening_victim")): r.get("opening_trade_player") for r in rounds}
    for a, b in combinations(teams, 2):
        if not teams[a] or teams[a] != teams[b]:
            continue
        distances = []
        opportunities = traded = paired = 0
        for hit in deaths:
            if hit["victim"] not in (a, b) or not hit.get("enemy_kill"):
                continue
            other = a if hit["victim"] == b else b
            reply = replies.get(hit.get("damage_row_ordinal"))
            opportunities += 1
            traded += reply == other
            if not reply:
                distances.append(_numeric(hit.get("distances", {}).get(other)))
        for (_, victim), partner in openings.items():
            paired += (victim, partner) in ((a, b), (b, a))
        yield dict(players=[labels[a], labels[b]], opportunities=opportunities, trades=traded,
                   trade_rate=round(traded / opportunities, 4) if opportunities else None,
                   opening_pairs=paired, untraded_distance_cm=_mean(distances),
                   distance_samples=sum(d is not None for d in distances))


def _banked(rows):
    previous = None
    result = []
    for row in sorted(rows, key=itemgetter("round_number")):
        n = row["round_number"]
        require(type(n) is int and 0 <= n <= 10000)
        if row.get("full") is True and row.get("cast") is False:
            if previous == n - 1:
                result.append(n)
            previous = n
        else:
            previous = None
    return result


def _mechanics(doc):
    players = doc["players"]
    labels = {p[_STATE]: i for i, p in enumerate(players, 1)}
    require(len(labels) == len(players) and labels)
    hits = optional(doc, "contacts")
    deaths = sorted((h for h in hits if h.get("fatal") and h.get("live_kill")), key=_TIME)
    rounds = [r for r in doc["rounds"] if r.get("has_played_result", True)]
    summaries = []
    for p in players:
        state = p[_STATE]
        score = _score(p, hits, deaths, len(rounds))
        lost = [d for d in deaths if d["victim"] == state]
        shots = sorted((s for s in optional(doc, "shots") if s["player"] == state), key=itemgetter("round_number"))
        bursts = []
        for number, group in groupby(shots, itemgetter("round_number")):
            require(type(number) is int and 0 <= number <= 10000)
            for burst in segment_shots(group):
                for field in ("start_ms", "time_to_damage_ms", "time_to_kill_ms"):
                    _numeric(burst[field])
                bursts.append(dict(burst, round_number=number))
        gazes = []
        for f in optional(doc, "flashes"):
            if f["player"] == state and (view := bang3d(f["eye"], f["yaw"], f["pitch"], f["point"])):
                gazes.append(view)
        balances = [r for r in optional(doc, "ultimates") if r["player"] == state]
        summaries.append(dict(score, player=labels[state], engagements=bursts, flashes=gazes,
                              utility_deaths=sum(d.get("non_gun") is True for d in lost),
                              equipment_observed=sum(d.get("non_gun") is not None for d in lost),
                              reload_deaths=sum(d.get("reloading") is True for d in lost),
                              reload_observed=sum(d.get("reloading") is not None for d in lost),
                              banked_rounds=_banked(balances), charge_observed=len(balances)))
    teams = {p[_STATE]: s["team"] for p, s in zip(players, summaries, strict=True)}
    return dict(players=summaries, rounds=list(_rounds(dict(doc, rounds=rounds), teams, deaths)),
                duos=list(_duos(teams, deaths, optional(doc, "trades"), rounds, labels)))


def _inventory(source, history, deaths):
    from ..parquet.ability_classes import ABILITY_CLASSES, ability_segment
    from ..parquet.equippable_table import EQUIPPABLE_BY_PATH, GUNS

    series = defaultdict(list)
    for event in history:
        field = event["field_name"]
        if field in ("NewCurrentEquippable", "CurrentState"):
            series[event["actor_net_guid"], field].append(event)
    paths = {}
    for _, row in source.records("actors", ("actor_net_guid", "event", "class_path"), text=("event", "class_path")):
        if row["event"] == "open":
            paths[row["actor_net_guid"]] = row["class_path"]

    def prior(actor, field, time):
        seq = series[actor, field]
        end = bisect_right(seq, time, key=_TIME)
        if end and seq[end - 1]["status"] == "decoded":
            return seq[end - 1]
        return {}

    for d in deaths:
        t = d["death_ms"]
        if t is None:
            continue
        held = prior(d["victim_character"], "NewCurrentEquippable", t - 1)
        item = held.get("value")
        path = paths.get(item)
        if not path:
            continue
        label = EQUIPPABLE_BY_PATH.get(path)
        if path.startswith(GUNS) or label and label[0] in ("Headhunter", "Tour de Force"):
            d["non_gun"] = False
        elif label or path in ABILITY_CLASSES or ability_segment(path):
            d["non_gun"] = True
        state = prior(item, "CurrentState", t - 1)
        if state.get("state_path") and state["time_ms"] >= held["time_ms"]:
            d["reloading"] = "reload" in state["state_path"].lower()


def _charges(streams, rounds, participants):
    """Use a consistent observed pre-cast balance as an empirical full-charge proxy."""
    balances, uses = defaultdict(list), defaultdict(set)
    for row in streams["balances"]:
        balances[row["actor_net_guid"]].append(row)
    for event in streams["uses"]:
        if event["status"] == "decoded":
            uses[event[_STATE]].add(event["time_ms"])
    active = {(p[_STATE], p["round_number"]) for p in participants if p["live_ultimate_true_runs"]}
    for player, seq in balances.items():
        def held(t):
            i = bisect_right(seq, t, key=_TIME)
            if i and seq[i - 1]["status"] == "decoded":
                return seq[i - 1]["held"]
            return None

        caps = {held(t - 1) for t in uses[player]} - {None, 0}
        if len(caps) != 1:
            continue
        cap = caps.pop()
        if cap < 5 or any((s.get("held") or 0) > cap for s in seq):
            continue
        for r in rounds:
            start, end, n = r["buy_end_ms"], r["post_round_ms"], r["round_number"]
            if start is None or end is None or held(end) is None:
                continue
            cast = (player, n) in active or any(start <= t <= end for t in uses[player])
            yield dict(player=player, round_number=n, full=held(end) == cap, cast=cast)


def _flashes(entries):
    for entry in entries:
        aligned = (entry.get("motion") or {}).get("aligned") or {}
        view = aligned.get("view")
        target = (entry.get("participants") or {}).get("target") or {}
        player = (target.get("body") or {}).get(_STATE)
        if view and player and aligned.get("samples"):
            pose = aligned["samples"][-1]
            yield dict(player=player, eye=view["eye_cm"], point=view["origin_cm"],
                       yaw=pose["yaw"], pitch=pose["pitch"])


def _shots(streams, doc, participants):
    from ..parquet.equippable_table import FIREARM_CLASSES

    bodies = {(r["round_number"], r["body_at_buy_end"]): r[_STATE] for r in participants if r["body_at_buy_end"]}
    hits = {h["damage_row_ordinal"]: h for h in doc["contacts"] if h["live_damage"] and h["enemy_damage"]}
    spans = [(r["buy_end_ms"], r["post_round_ms"], r["round_number"]) for r in doc["rounds"]
             if r["has_played_result"] and r["buy_end_ms"] is not None and r["post_round_ms"] is not None]
    for shot in streams["shots"]:
        t, firing = shot["time_ms"], shot["firing"]
        n = next((n for start, end, n in spans if start <= t <= end), None)
        p = bodies.get((n, firing["character_net_guid"]))
        if not p or p != firing[_STATE] or not shot["equipment"]["body_agrees"]:
            continue
        if firing.get("weapon_class") and firing["weapon_class"] not in FIREARM_CLASSES:
            continue
        record = dict(player=p, round_number=n, time_ms=t, weapon=firing["weapon_net_guid"])
        for projectile in shot["projectiles"]:
            for link in projectile["direct"]:
                h = hits.get(link["damage_row_ordinal"])
                if not link["unique"] or not h or h["damager"] != p or h["round_number"] != n or h["time_ms"] < t:
                    continue
                if "damage_ms" not in record or h["time_ms"] < record["damage_ms"]:
                    record.update(damage_ms=h["time_ms"], target=h["victim"])
                if h["fatal"] and h["live_kill"] and h["killer"] == p:
                    record["kill_ms"] = min(record.get("kill_ms", math.inf), h["time_ms"])
        yield record


def _attach_poses(doc, poses):
    # Pawn positions are capsule centers. Use a standing eye offset for the
    # pre-shot target proxy. Flash geometry has its own measured pose height.
    def aim(state, n, t):
        pose = poses.get((state, n, t))
        if not pose:
            return None
        targets = {}
        for p in doc["players"]:
            v = poses.get((p[_STATE], n, t))
            if v and p[_STATE] != state:
                targets[p[_STATE]] = (v[0], v[1], v[2] + 76)
        return dict(pitch=pose[6], yaw=pose[7], targets=targets, eye=(pose[0], pose[1], pose[2] + 76))

    for row in doc["shots"]:
        state, n, t = row["player"], row["round_number"], row["time_ms"]
        row["pre_aim"] = aim(state, n, t - 100)
        if current := aim(state, n, t):
            row.update(current, velocity=poses[state, n, t][3:6])
    for row in doc["contacts"]:
        n, t = row["round_number"], row.get("death_ms") or row["time_ms"]
        if not row.get("fatal"):
            continue
        state = row["victim"]
        pose = poses.get((state, n, t))
        if not pose:
            continue
        others = {p[_STATE]: poses[p[_STATE], n, t] for p in doc["players"]
                  if p[_STATE] != state and (p[_STATE], n, t) in poses}
        row["distances"] = {key: math.dist(pose[:3], v[:3]) for key, v in others.items()}


def _export(root, mode):
    from ..extract import _match_report, blinds, economy, engagements, firing, ultimate_balance
    from ..parquet import Export
    from ..wire import WireError
    from .sensitivity import _movement_export

    source = Export.open(root)
    analysis = engagements.analyze(source)
    require(not analysis.counts["analysis_withheld"])
    doc, participants = _match_report.summarize(analysis)
    doc.update(contacts=analysis.rows["contacts"], trades=analysis.rows["trades"])
    requests = defaultdict(set)
    if mode != "sensitivity":
        streams = firing.build(source).streams
        doc["shots"] = list(_shots(streams, doc, participants))
        deaths = [h for h in doc["contacts"] if h["fatal"] and h["live_kill"]]
        _inventory(source, streams["history"], deaths)
        del streams
        for shot in doc["shots"]:
            requests[shot["round_number"]].add(shot["time_ms"] - 100)
        for row in (*doc["shots"], *deaths):
            requests[row["round_number"]].add(row.get("death_ms") or row["time_ms"])
        doc["economy"] = economy.build(source)["round_snapshots"]
        try:
            balances = ultimate_balance.build(source).streams
        except WireError as error:
            if str(error) != "phase_initial":
                raise
            # Partial captures lack the initial phase required to time point balances.
            doc["ultimates"] = []
        else:
            doc["ultimates"] = list(_charges(balances, doc["rounds"], participants))
        doc["flashes"] = list(_flashes(blinds.build(source).streams["entries"]))
    estimates, poses = _movement_export(source, [p[_STATE] for p in doc["players"]], doc["rounds"],
                                        participants, requests, profiles=mode != "mechanics")
    if mode != "sensitivity":
        _attach_poses(doc, poses)
    return doc, estimates


@service
def analyze_match(source: Source, *, mode="all") -> MechanicsReport:
    """Project a report or raw export without returning any source identifiers."""
    require(mode in ("all", "mechanics", "sensitivity"))
    if not isinstance(source, (dict, Match)) and (Path(source) / "manifest.json").is_file():
        try:
            from ..parquet._io import arrow_errors

            with arrow_errors():
                doc, estimates = _export(source, mode)
        except ImportError:
            raise MissingDependency from None
    else:
        doc = load_match(source, profile="report").document
        estimates = []
        if mode != "mechanics":
            estimates = sensitivity_profiles(optional(doc, "movement"), (p[_STATE] for p in doc["players"]))
    result = _mechanics(doc) if mode != "sensitivity" else {}
    if mode != "mechanics":
        result["sensitivity"] = estimates
    return result
