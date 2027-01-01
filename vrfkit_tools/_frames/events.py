"""Project viewer events and gameplay evidence onto the public table schemas."""
from __future__ import annotations

from operator import itemgetter

from . import _EVENTS, _XYZ, _empty, _number, _rows, _time
from .sampling import _round_at, _rounds, _tick_table

_SPIKE = {"plant", "planting", "defuse", "defusing", "explode", "carry", "drop", "progress", "fuse"}


def _first(*values):
    return next((v for v in values if v is not None), None)


def _append(table, **data):
    for key, column in table.items():
        column.append(data.get(key))


def _point(value):
    if value is None:
        return (None, None, None)
    if not isinstance(value, (list, tuple)) or len(value) != 3:
        raise ValueError("expected a three-dimensional replay point")
    return tuple(_number(v) if v is not None else None for v in value)


def _viewer(view, fields, kinds, hz):
    tables = {name: _empty(_EVENTS[name]) for name in kinds}
    players = {}
    for item in _rows(view, "players"):
        player = _time(item.get("id"))
        if player in players:
            raise ValueError("duplicate player in roster")
        players[player] = item
        if "players" in tables:
            _append(tables["players"], player=player, team=item.get("team"), agent=item.get("agent"))
    rounds = _rounds(view)
    if "rounds" in tables:
        for row in rounds:
            _append(tables["rounds"], **row)
    if fields is not None:
        tables["ticks"] = _tick_table(view, rounds, players, fields, hz)
    if "economy" in tables:
        economy = [dict(time_ms=s["t"], player=s["p"], credits=s["credits"], kind="credits")
                   for s in _rows(view, "states") if "credits" in s]
        for r in _rows(view, "rounds"):
            for kit in _rows(r, "loadouts"):
                economy.append(dict(time_ms=r.get("live"), player=kit["p"], primary=kit.get("primary"),
                                    sidearm=kit.get("sidearm"), armor_type=kit.get("armorType"), kind="loadout"))
        economy.extend(_rows(view, "economy"))
        for row in sorted(economy, key=lambda r: r.get("time_ms") or 0):
            number = _round_at(rounds, row.get("time_ms")).get("round_number")
            _append(tables["economy"], **{"round_number": number, **row})

    stream = tables.get("gameplay_events")
    if stream is not None and "gameplay_events" in view:
        for row in _rows(view, "gameplay_events"):
            _append(stream, **row)
        stream = None
    for ordinal, row in enumerate(_rows(view, "events")):
        ms, kind, p = _time(row.get("t")), row.get("kind"), row.get("p")
        common = dict(time_ms=ms, round_number=_round_at(rounds, ms).get("round_number"))
        if stream is not None:
            _append(stream, **common, ordinal=ordinal, kind=kind, player=p, target=row.get("target"),
                    weapon=row.get("weapon"), end_ms=row.get("end"), slot=row.get("slot"),
                    effect_agent=row.get("effectAgent"))
        name = "spike_events" if kind in _SPIKE else {"kill": "kills", "damage": "damage", "shot": "shots"}.get(kind)
        if name not in tables:
            continue
        x, y, z = _point(row.get("at"))
        common.update(x=x, y=y, z=z, weapon=row.get("weapon"))
        if name == "spike_events":
            _append(tables[name], **common, kind=kind, player=p, site=row.get("site"), end_ms=row.get("end"),
                    active=row.get("active"), seconds=row.get("seconds"), section=row.get("section"))
        elif name == "shots":
            vx, vy, vz = _point(row.get("vector"))
            _append(tables[name], **common, player=p, projectile_count=row.get("projectileCount"),
                    ammo=row.get("ammo"), burst=row.get("burst"), vector_x=vx, vector_y=vy, vector_z=vz)
        else:
            common.update(victim=row.get("target"), hit_region=row.get("hitRegion"), headshot=row.get("head"),
                          zoomed=row.get("zoomed"), wallbang=row.get("wallbang"))
            if name == "kills":
                _append(tables[name], **common, killer=p)
            else:
                _append(tables[name], **common, attacker=p, amount=row.get("amount"), taken=row.get("taken"),
                        credit=row.get("credit"), lethal=row.get("lethal"))
    return tables


def _roster(items, conflicts=()):
    """Keep only public labels. Body conflicts never imply an identity."""
    players, states, bodies = [], {}, {}
    blocked = set(conflicts)
    for i, row in enumerate(items, 1):
        local = _time(row.get("id", i))
        players.append(dict(id=local, team=row.get("team"), agent=row.get("agent")))
        state = row.get("actor_net_guid")
        if state is not None and states.setdefault(_time(state), local) != local:
            raise ValueError("duplicate player state")
        for body in (*row.get("character_net_guids", ()), row.get("character_net_guid")):
            if body and bodies.setdefault(_time(body), local) != local:
                blocked.add(body)
    for body in blocked:
        bodies.pop(body, None)
    return players, states, bodies


def _game_rounds(records, bodies):
    rounds, events = [], []
    for i, row in enumerate(records):
        start = _first(row.get("open_ms"), row.get("reset_ms"), row.get("native_start_ms"), row.get("start_ms"))
        rounds.append(dict(number=row.get("round_ordinal", i) + 1, sourceNumber=row.get("round_number"),
                           start=start, end=row.get("next_open_ms"), live=row.get("buy_end_ms"),
                           post=row.get("post_round_ms"), attack=row.get("attacker_team"),
                           winner=row.get("winning_team"), result=row.get("result")))
        for kind in ("plant", "defuse", "explode"):
            ms = row.get(kind + "_ms")
            if ms is not None:
                actor = {"plant": "planter_guid", "defuse": "defuser_guid"}.get(kind)
                event = dict(t=_time(ms), kind=kind, p=bodies.get(row.get(actor)))
                if kind == "plant":
                    site = row.get("plant_site")
                    event.update(site={0: "A", 1: "B", 2: "C"}.get(site, site),
                                 at=[row.get("plant_" + k) for k in _XYZ])
                events.append(event)
    return rounds, events


def _custody(rows, states, bodies):
    for row in rows:
        holder = row.get("holder_kind")
        p = states.get(row.get("carrier_player_state_guid"), bodies.get(row.get("carrier_pawn_guid")))
        if holder == "loose" or holder in ("player", "proxy") and p is not None:
            yield dict(t=_time(row.get("from_ms")), p=p, kind="drop" if holder == "loose" else "carry",
                       end=row.get("to_ms"))


def _region(value):
    return {0: "normal", 1: "head", 2: "legs"}.get(value)


def _game_view(doc):
    players, states, bodies = _roster(_rows(doc, "players"), doc.get("conflicting_bodies", ()))
    records = _rows(doc, "rounds")
    rounds, events = _game_rounds(records, bodies)
    events.extend(_custody(_rows(doc, "custody"), states, bodies))
    stream = []
    for row in records:
        start = row.get("native_start_ms")
        if start is not None:
            stream.append(dict(time_ms=start, kind="round_started", round_number=row.get("round_number")))
        for kind, key in (("spike_planted", "plant_ms"), ("spike_defused", "defuse_ms"),
                          ("spike_exploded", "explode_ms")):
            if row.get(key) is not None:
                stream.append(dict(time_ms=row[key], kind=kind))

    def resolve(identity):
        if identity.get("status", "resolved") != "resolved":
            return None
        player = states.get(identity.get("player_state_ref"))
        pawn = identity.get("pawn_ref")
        if pawn and (pawn in conflicts or bodies.get(pawn, player) != player):
            return None
        return player

    conflicts = set(doc.get("conflicting_bodies", ()))
    observations = _rows(doc, "kill_data")
    for i, death in enumerate(_rows(doc, "deaths")):
        killer, victim = death.get("killer") or {}, death.get("victim") or {}
        ms = _time(death.get("time_ms"))
        event = dict(t=ms, kind="kill", p=resolve(killer), target=resolve(victim))
        stream.append(dict(ordinal=death.get("event_row_ordinal"), time_ms=ms, kind="character_death",
                           killer_net_guid=killer.get("pawn_ref"), victim_net_guid=victim.get("pawn_ref")))
        index = death.get("observation_index")
        if death.get("kill_data_status") == "matched" and type(index) is int and 0 <= index < len(observations):
            obs = observations[index]
            if obs.get("matched_death") == i:
                region = _region(obs.get("damage_region"))
                event.update(hitRegion=region, head=None if region is None else region == "head")
                if obs.get("damage_taken") is not None:
                    events.append(dict(event, kind="damage", t=obs.get("time_ms", ms),
                                       taken=obs["damage_taken"], lethal=True))
        events.append(event)
    rewards = [dict(time_ms=row.get("first_ms"), player=states.get(row.get("player_state_net_guid")),
                    kind="reward", reward_name=row.get("reward_name"), instances=row.get("instances"))
               for row in _rows(doc, "rewards")]
    return dict(players=players, rounds=rounds, events=sorted(events, key=itemgetter("t")),
                gameplay_events=sorted(stream, key=itemgetter("time_ms")), economy=rewards)
