"""Round-relative joins with explicit gaps for uncertain team and life histories."""
from __future__ import annotations

from collections import Counter, defaultdict
from itertools import groupby
from operator import itemgetter

from .hold_interactions import SPAWN

SIDES = ("Red", "Blue")
TRADE_MS = 5000
RESET = "MulticastResetForRespawn"
RAISE = "MulticastReceivePlayerResurrectEvent"


def live(item, time):
    start, end = item["buy_end_ms"], item["post_round_ms"]
    return start is not None and end is not None and time is not None and start <= time <= end


def side(teams, state, row, i):
    membership = teams.player(state, row, i) if state else None
    if not membership or not membership["team"]:
        return None
    source = membership["team"]
    result = {name: membership[name] for name in ("assignment_row_ordinal", "membership_row_ordinal", "code_row_ordinal")}
    result.update({name: source[name] for name in ("name", "role", "team_state_net_guid")})
    result["role_row_ordinal"] = source["rows"]["TeamRole"]
    return result


def lineup(match, phase):
    if phase is None:
        return []
    row = phase["first_row_ordinal"]
    return [dict(player_state_net_guid=actor, team=side(match.teams, actor, phase, row),
                 body=match.roster.current_body(actor, phase, row)) for actor in sorted(match.roster.states)]


def first(contacts, clock):
    head = min((item[clock] for item in contacts), default=None)
    return [item["damage_row_ordinal"] for item in contacts if item[clock] == head]


def trades(kills, life, counts: Counter) -> list[dict]:
    """The latest kill group supersedes every older one, even if ambiguous."""
    stops, last, replies = defaultdict(list), {}, []
    for call in life:
        stops[call["target"]["player_state_net_guid"]].append(call["time_ms"])
    clock = itemgetter("death_ms")
    for time, batch in groupby(sorted(kills, key=clock), clock):
        hits = list(batch)
        dead = Counter(r["victim"] for r in hits)
        senders = {r["killer"] for r in hits if r["enemy_kill"]}
        for hit in hits:
            if not hit["enemy_kill"]:
                continue
            player, target = hit["killer"], hit["victim"]
            if target in senders:
                counts["same_tick_replies"] += 1
            prior = last.get(target, ())
            if dead[target] != 1:
                counts["ambiguous_replies"] += 1
            elif not prior or time - clock(prior[0]) > TRADE_MS:
                continue
            elif len(prior) > 1:
                counts["ambiguous_replies"] += 1
            else:
                original = prior[0]
                start, lost = clock(original), original["victim"]
                if original["enemy_kill"] is None:
                    counts["reply_unknown_team"] += 1
                elif (lost == player or original["killer_team"] != hit["victim_team"]
                      or original["victim_team"] != hit["killer_team"]):
                    counts["reply_team_or_self"] += 1
                elif (original["killer_character"] != hit["victim_character"]
                      or any(start <= t <= time for actor in (player, target, lost) for t in stops[actor])):
                    counts["reply_life_break"] += 1
                else:
                    replies.append(dict(round_number=hit["round_number"], delay_ms=time - start, lost_player=lost,
                                        traded_player=target, reply_player=player,
                                        first_damage_row_ordinal=original["damage_row_ordinal"],
                                        reply_damage_row_ordinal=hit["damage_row_ordinal"]))
        for victim in dead:
            last.pop(victim, None)
        survivors = defaultdict(list)
        for hit in hits:
            sender = hit["killer"]
            if sender and sender not in dead and hit["enemy_kill"] is not False:
                survivors[sender].append(hit)
        last.update(survivors)
    return replies


def _changed(teams, players, start, end):
    groups = defaultdict(Counter)
    for entry in players:
        state, team = entry["player_state_net_guid"], entry["team"]
        actor = team.get("team_state_net_guid")
        if actor is not None:
            groups[actor][state] += 1
        for key, expected in (("AssignedTeamState", actor), ("241", SIDES.index(team["name"]))):
            for write in teams.fields.get((state, key), ()):
                if start <= write["time_ms"] <= end and write["value"] != expected:
                    return True
    for actor, expected in groups.items():
        for delta in teams.members.get(actor, ()):
            if start <= delta["time_ms"] <= end:
                slots = delta["value"]
                if len(slots) != delta["length"] or Counter(actor for actor, _ in slots.values() if actor) != expected:
                    return True
    return False


def life_gaps(match, item, players):
    start, end = item["buy_end_ms"], item["post_round_ms"]
    if start is None or end is None:
        return "unbounded"
    names, roster = set(), match.roster
    for player in players:
        team, body = player["team"], player["body"]
        if not body or not team or team["name"] not in SIDES:
            return "lineup"
        names.add(team["name"])
        state, pawn = player["player_state_net_guid"], body["character_net_guid"]
        for source, prop, target in ((state, SPAWN, pawn), (pawn, "PlayerState", state)):
            close = roster.actors.closes.get(source)
            if close and start <= close["time_ms"] <= end:
                return "body_change"
            for _, t, _, value in roster.history.get((source, prop), ()):
                if start <= t <= end and value != target:
                    return "body_change"
    if len(names) != 2:
        return "lineup"
    return "team_change" if _changed(match.teams, players, start, end) else None


def _changes(kills, life):
    events, pairs = defaultdict(list), defaultdict(list)
    for call in life:
        if call["function"] not in {RESET, RAISE}:
            return None, "temporary_death"
        link = call["target"]
        pairs[call["time_ms"], link["player_state_net_guid"], link["character_net_guid"]].append(call)
    for (clock, player, _), calls in pairs.items():
        if ([entry["function"] for entry in calls] != [RESET, RAISE]
                or calls[0]["last_row_ordinal"] >= calls[1]["first_row_ordinal"]
                or calls[0]["packet_id"] >= calls[1]["packet_id"]):
            return None, "life_sequence"
        events[clock].append((player, True))
    for kill in kills:
        events[kill["death_ms"]].append((kill["victim"], False))
    return sorted(events.items()), None


def _frames(players, kills, life):
    teams, bodies = {}, {}
    for player in players:
        state = player["player_state_net_guid"]
        teams[state] = player["team"]["name"]
        bodies[state] = player["body"]["character_net_guid"]
    for hit in kills:
        if hit["victim"] in bodies and bodies[hit["victim"]] != hit["victim_character"]:
            return None, "body_change"
        for role in ("killer", "victim"):
            if hit[role] in teams and hit[role + "_team"] and teams[hit[role]] != hit[role + "_team"]:
                return None, "team_change"
    for call in life:
        target = call["target"]
        state = target["player_state_net_guid"]
        if state in bodies and bodies[state] != target["character_net_guid"]:
            return None, "body_change"
    changes, gap = _changes(kills, life)
    if gap:
        return None, gap
    alive = set(teams)

    def snapshot():
        return {name: sorted(p for p in alive if teams[p] == name) for name in SIDES}

    initial, frames = snapshot(), []
    for ms, edits in changes:
        if len({state for state, _ in edits}) < len(edits):
            return None, "simultaneous_life"
        losses = set()
        for player, raised in edits:
            if player not in teams:
                return None, "unknown_player"
            if (player in alive) == raised:
                return None, "life_sequence"
            if raised:
                alive.add(player)
            else:
                losses.add(teams[player])
                alive.remove(player)
        frames.append((ms, losses, snapshot()))
    return (initial, frames), None


def _windows(item, frames):
    opened, result = {}, []
    end, won = item["post_round_ms"], item["winning_team"]
    for time, losses, state in frames:
        for ours, theirs in (SIDES, SIDES[::-1]):
            player = state[ours][0] if len(state[ours]) == 1 and state[theirs] else None
            if ours in opened and player != opened[ours]["player_state_net_guid"]:
                opened.pop(ours)["end_ms"] = time
            if player is not None and ours in losses and time < end and ours not in opened:
                opened[ours] = dict(team=ours, player_state_net_guid=player, start_ms=time, end_ms=end,
                                    opponents_at_start=state[theirs], team_won=ours == won if won in SIDES else None)
                result.append(opened[ours])
    return result


def _plant_gap(item, players, frames):
    t = item["plant_ms"]
    if not live(item, t):
        return "outside_live"
    if item["attacker_team"] not in SIDES:
        return "unknown_role"
    for player in players:
        side = player["team"]
        expected = "attacker" if side["name"] == item["attacker_team"] else "defender"
        if side.get("role") and side["role"] != expected:
            return "role_conflict"
    return "simultaneous_life" if any(ms == t for ms, _, _ in frames) else None


def pressure(item, players, kills, life, gap, counts):
    frameset, gap = (None, gap) if gap else _frames(players, kills, life)
    initial, frames = frameset or ({}, ())
    windows = offense = defense = issue = None
    if gap:
        counts.update(["last_player_unknown", "last_player_" + gap])
    else:
        windows = _windows(item, frames)
        counts["last_player_windows"] += len(windows)
    if item["plant_ms"] is not None:
        issue = gap or _plant_gap(item, players, frames)
        counts["unknown_plant_lineups" if issue else "known_plant_lineups"] += 1
        if not issue:
            active = next((group for stamp, _, group in reversed(frames) if stamp < item["plant_ms"]), initial)
            side = item["attacker_team"]
            other = SIDES[1] if side == SIDES[0] else SIDES[0]
            offense, defense = active[side], active[other]
    return dict(last_player_windows=windows, last_player_gap=gap, plant_lineup_gap=issue,
                attackers_at_plant=offense, defenders_at_plant=defense)
