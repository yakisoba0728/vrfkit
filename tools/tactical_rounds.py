"""Round boundaries, opening contacts, replies and observed last-player windows."""
from __future__ import annotations

from collections import Counter, defaultdict
from itertools import groupby
from operator import itemgetter

from hold_interactions import SPAWN
from life_calls import RAISE, RESET
from life_links import _before
from team_state import NAMES

TRADE_MS = 5000
SIDES = tuple(name.removesuffix("Team") for name in NAMES)


def live(item, time):
    """A missing buy or end phase leaves the competitive interval unknown."""
    start, stop = item["buy_end_ms"], item["post_round_ms"]
    return start is not None and stop is not None and start <= time <= stop


def side(teams, state, row, i):
    """Return a team only on a complete, earlier membership witness."""
    entry = teams.player(state, row, i) if state else None
    if entry and (team := entry["team"]):
        return {"name": team["name"], "role": team["role"], "code_row_ordinal": entry["code_row_ordinal"],
                "team_state_net_guid": team["team_state_net_guid"],
                "assignment_row_ordinal": entry["assignment_row_ordinal"],
                "membership_row_ordinal": entry["membership_row_ordinal"],
                "role_row_ordinal": team["rows"]["TeamRole"]}
    return None


def body(roster, state, row, ordinal):
    pawn, _ = roster._prior(state, SPAWN, row, ordinal)
    link = roster.body(pawn, row, ordinal) if pawn else None
    return link if link and link["player_state_net_guid"] == state else None


def lineup(match, phase):
    if phase is None:
        return []
    i = phase["first_row_ordinal"]
    return [{"player_state_net_guid": state, "team": side(match.teams, state, phase, i),
             "body": body(match.roster, state, phase, i)}
            for state in sorted(match.roster.states)]


def first(contacts, clock):
    """Every row at the minimum time, with no arbitrary within-tick winner."""
    earliest = min((c[clock] for c in contacts), default=None)
    return [c["damage_row_ordinal"] for c in contacts if c[clock] == earliest]


def trades(kills, life, counts):
    """Credit one reply at most once, against a unique latest enemy kill.

    The original killer must be the actual body killed in reply. A down,
    resurrection, intervening death or a different body breaks that link.
    Both teams are checked at both calls, including after side changes.
    """
    history = defaultdict(list)
    deadlines = defaultdict(list)
    for call in life:
        deadlines[call["target"]["player_state_net_guid"]].append(call["time_ms"])
    results = []
    for time, batch in groupby(sorted(kills, key=itemgetter("death_ms")), key=itemgetter("death_ms")):
        batch = list(batch)
        deaths = Counter(k["victim"] for k in batch)
        senders = {k["killer"] for k in batch if k["enemy_kill"]}
        for hit in batch:
            who, target = hit["killer"], hit["victim"]
            if not hit["enemy_kill"]:
                continue
            if target in senders:
                counts["same_tick_replies"] += 1
            if deaths[target] != 1:
                counts["ambiguous_replies"] += 1
                continue
            recent = [k for k in history[target] if time - k["death_ms"] <= TRADE_MS]
            if not recent:
                continue
            latest = recent[-1]["death_ms"]
            candidates = [k for k in recent if k["death_ms"] == latest]
            if len(candidates) != 1:
                counts["ambiguous_replies"] += 1
                continue
            prior, = candidates
            if prior["enemy_kill"] is None:
                counts["reply_unknown_team"] += 1
                continue
            if (prior["victim"] == who or prior["victim_team"] != hit["killer_team"]
                    or prior["killer_team"] != hit["victim_team"]):
                counts["reply_team_or_self"] += 1
                continue
            if (prior["killer_character"] != hit["victim_character"]
                    or any(latest <= t <= time for state in (target, who, prior["victim"])
                           for t in deadlines[state])):
                counts["reply_life_break"] += 1
                continue
            results.append({"round_number": hit["round_number"], "delay_ms": time - latest,
                            "first_damage_row_ordinal": prior["damage_row_ordinal"],
                            "reply_damage_row_ordinal": hit["damage_row_ordinal"],
                            "lost_player": prior["victim"], "traded_player": target, "reply_player": who})
        # All simultaneous deaths end a chain. A kill on the very tick
        # its sender dies cannot establish a surviving target for a reply.
        for target in deaths:
            history.pop(target, None)
        for hit in batch:
            # Keep a possible enemy death until the next confirmed one.
            # Skipping it could credit a reply to an older, easier-to-link kill.
            killer = hit["killer"]
            if killer and killer not in deaths and hit["enemy_kill"] is not False:
                history[killer].append(hit)
    return results


def _team_changes(teams, players, start, end):
    """Check team bytes, assignments and every observed in-round roster delta."""
    expected = defaultdict(Counter)
    for player in players:
        state, team = player["player_state_net_guid"], player["team"]
        actor = team.get("team_state_net_guid")
        if actor is not None:
            expected[actor][state] += 1
        for name, value in (("241", SIDES.index(team["name"])), ("AssignedTeamState", actor)):
            if any(start <= r["time_ms"] <= end and r["value"] != value
                   for r in teams.fields.get((state, name), ())):
                return True
    for actor, members in expected.items():
        for patch in teams.members.get(actor, ()):
            if start <= patch["time_ms"] <= end:
                slots = patch["value"]
                if len(slots) != patch["length"] or Counter(who for who, _ in slots.values() if who) != members:
                    return True
    return False


def life_gaps(match, item, players):
    """Look for changes which would invalidate the starting body population."""
    start, end = item["buy_end_ms"], item["post_round_ms"]
    if start is None or end is None:
        return "unbounded"
    roster = match.roster
    sides = set()
    for player in players:
        link = player["body"]
        if not link or not player["team"] or player["team"]["name"] not in SIDES:
            return "lineup"
        sides.add(player["team"]["name"])
        state, pawn = player["player_state_net_guid"], link["character_net_guid"]
        for actor, field, expected in ((state, SPAWN, pawn), (pawn, "PlayerState", state)):
            if any(start <= time <= end and value != expected
                   for _, time, _, value in roster.history.get((actor, field), ())):
                return "body_change"
            close = roster.actors.closes.get(actor)
            if close and start <= close["time_ms"] <= end:
                return "body_change"
    if sides != set(SIDES):
        return "lineup"
    return "team_change" if _team_changes(match.teams, players, start, end) else None


def _timeline(kills, life):
    ticks = defaultdict(list)
    pairs = defaultdict(list)
    for call in life:
        if call["function"] not in (RESET, RAISE):
            return None, "temporary_death"
        target = call["target"]
        pairs[call["time_ms"], target["player_state_net_guid"], target["character_net_guid"]].append(call)
    for (time, state, _), calls in pairs.items():
        if [c["function"] for c in calls] != [RESET, RAISE] or not _before(*calls):
            return None, "life_sequence"
        ticks[time].append((RAISE, state))
    for hit in kills:
        ticks[hit["death_ms"]].append(("death", hit["victim"]))
    return sorted(ticks.items()), None


def _frames(players, kills, life):
    """Apply simultaneous events together and retain each resulting lineup."""
    teams = {p["player_state_net_guid"]: p["team"]["name"] for p in players}
    bodies = {p["player_state_net_guid"]: p["body"]["character_net_guid"] for p in players}
    for hit in kills:
        if hit["victim"] in bodies and hit["victim_character"] != bodies[hit["victim"]]:
            return None, "body_change"
        for role in ("killer", "victim"):
            if hit[role] in teams and hit[role + "_team"] and hit[role + "_team"] != teams[hit[role]]:
                return None, "team_change"
    for call in life:
        target = call["target"]
        state = target["player_state_net_guid"]
        if state in bodies and target["character_net_guid"] != bodies[state]:
            return None, "body_change"
    remaining = {name: {p for p in teams if teams[p] == name} for name in SIDES}

    def snapshot():
        return {name: sorted(states) for name, states in remaining.items()}

    initial, frames = snapshot(), []
    ticks, gap = _timeline(kills, life)
    if gap:
        return None, gap
    for time, changes in ticks:
        if len({state for _, state in changes}) != len(changes):
            return None, "simultaneous_life"
        for kind, state in changes:
            if state not in teams:
                return None, "unknown_player"
            team = remaining[teams[state]]
            if kind == RAISE and state not in team:
                team.add(state)
            elif kind == "death" and state in team:
                team.remove(state)
            else:
                return None, "life_sequence"
        frames.append((time, {teams[s] for k, s in changes if k == "death"}, snapshot()))
    return (initial, frames), None


def _windows(item, frames):
    opened, windows = {}, []
    for time, losses, remaining in frames:
        for name, other in (SIDES, SIDES[::-1]):
            alone = len(remaining[name]) == 1 and bool(remaining[other])
            current = remaining[name][0] if alone else None
            if name in opened and current != opened[name]["player_state_net_guid"]:
                opened.pop(name)["end_ms"] = time
            if (current is not None and name not in opened and time < item["post_round_ms"]
                    and name in losses):
                won = item["winning_team"]
                record = {"team": name, "player_state_net_guid": current, "start_ms": time,
                          "end_ms": item["post_round_ms"], "opponents_at_start": remaining[other],
                          "team_won": name == won if won in SIDES else None}
                windows.append(record)
                opened[name] = record
    return windows


def _plant_gap(item, players, frames):
    if not live(item, item["plant_ms"]):
        return "outside_live"
    attack = item["attacker_team"]
    if attack not in SIDES:
        return "unknown_role"
    for player in players:
        team = player["team"]
        expected = "attacker" if team["name"] == attack else "defender"
        if team.get("role") and team["role"] != expected:
            return "role_conflict"
    if any(t == item["plant_ms"] for t, _, _ in frames):
        return "simultaneous_life"
    return None


def pressure(item, players, kills, life, gap, counts):
    """A single validated life sequence for last-player windows and the plant."""
    windows = attackers = defenders = plant_gap = None
    timeline, gap = (None, gap) if gap else _frames(players, kills, life)
    initial, frames = timeline or ({}, ())
    if gap:
        counts["last_player_unknown"] += 1
        counts["last_player_" + gap] += 1
    else:
        windows = _windows(item, frames)
        counts["last_player_windows"] += len(windows)
    if item["plant_ms"] is not None:
        plant_gap = gap or _plant_gap(item, players, frames)
        if plant_gap:
            counts["unknown_plant_lineups"] += 1
        else:
            counts["known_plant_lineups"] += 1
            alive = next((state for t, _, state in reversed(frames) if t < item["plant_ms"]), initial)
            attackers = alive[item["attacker_team"]]
            defenders = alive[next(name for name in SIDES if name != item["attacker_team"])]
    return {"last_player_windows": windows, "last_player_gap": gap, "plant_lineup_gap": plant_gap,
            "attackers_at_plant": attackers, "defenders_at_plant": defenders}
