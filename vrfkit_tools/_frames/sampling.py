"""Join observed movement and state within half-open round intervals."""
from __future__ import annotations

import heapq
from bisect import bisect_right
from operator import itemgetter

from . import _TICKS, _empty, _number, _rows, _time
from .convert import _rate


def _rounds(view):
    result = []
    for i, row in enumerate(_rows(view, "rounds"), 1):
        start, end = _time(row.get("start")), row.get("end")
        if end is not None and _time(end) <= start:
            raise ValueError("empty or reversed replay round")
        if result:
            prior = result[-1]
            if prior["end_ms"] is None:
                prior["end_ms"] = start
            if start <= prior["start_ms"] or start < prior["end_ms"]:
                raise ValueError("overlapping replay rounds")
        result.append(dict(round_number=_time(row.get("number", i)), source_number=row.get("sourceNumber"),
                           start_ms=start, end_ms=end, live_ms=row.get("live"), post_ms=row.get("post"),
                           attack=row.get("attack"), winner=row.get("winner"), result=row.get("result")))
    return result


def _round_at(rounds, ms):
    return _interval(rounds, ms)[1]


def _interval(rounds, ms):
    if ms is not None:
        i = bisect_right(rounds, ms, key=itemgetter("start_ms"))
        if i:
            row = rounds[i - 1]
            if row["end_ms"] is not None and ms >= row["end_ms"]:
                return row["end_ms"], {}
            return row["start_ms"], row
    return 0, {}


def _poses(track):
    samples = track.get("samples", ())
    if not isinstance(samples, (list, tuple)) or len(samples) % 6:
        raise ValueError("expected six values per movement sample")
    prior = None
    for i in range(0, len(samples), 6):
        ms = _time(samples[i])
        if prior is not None:
            if ms < prior[0]:
                raise ValueError("unordered movement track")
            if ms != prior[0]:
                yield prior
        xyz = map(_number, samples[i + 1:i + 4])
        angles = (None if v is None else _number(v) for v in samples[i + 4:i + 6])
        prior = (ms, *xyz, *angles)
    if prior is not None:
        yield prior


def _sample(poses, hz, boundaries):
    """First pose per time bin plus endpoints and both sides of each transition."""
    if hz in (0, 1000):
        yield from poses
        return
    previous, keep = None, True
    for pose in poses:
        if previous is not None:
            a, b = previous[0], pose[0]
            transition = (b - a > 1000 or bisect_right(boundaries, a) != bisect_right(boundaries, b)
                          or sum((pose[i] - previous[i]) ** 2 for i in (1, 2, 3)) >= 250_000)
            if keep or transition:
                yield previous
            keep = transition or a * hz // 1000 != b * hz // 1000
        previous = pose
    if previous is not None:
        yield previous


def _track(track, hz, boundaries):
    player = _time(track.get("p"))
    for ms, *pose in _sample(_poses(track), hz, boundaries):
        yield ms, player, *pose


def _tick_table(view, rounds, players, fields, hz):
    columns = _empty(fields)
    selected = [(_TICKS.index(key), values) for key, values in columns.items()]
    tracks = _rows(view, "tracks")
    if not tracks or not selected:
        return columns
    source_hz = (view.get("provenance") or {}).get("sampleHz")
    if source_hz and _rate(source_hz) <= hz:
        hz = 0
    boundaries = [r[k] for r in rounds for k in ("start_ms", "live_ms", "post_ms", "end_ms")
                  if r[k] is not None]
    boundaries.extend(view.get("boundaries", ()))
    changes = []
    for state in _rows(view, "states"):
        if any(key in state for key in ("hp", "armor", "weapon", "alive", "has_spike")):
            changes.append((_time(state.get("t")), 1, state))
    for row in _rows(view, "events"):
        kind = row.get("kind")
        if kind in ("kill", "revive"):
            boundaries.append(_time(row.get("t")))
        if kind in ("kill", "revive", "carry", "drop", "plant", "defuse", "explode"):
            changes.append((_time(row.get("t")), 2, row))
    lanes, seen = [], set()
    for track in tracks:
        player = _time(track.get("p"))
        if player in seen or player not in players:
            raise ValueError("duplicate track or unknown player")
        seen.add(player)
        resets = [_time(t) for key in ("cuts", "gaps") for t in track.get(key, ())]
        changes.extend((ms, 0, {"p": player}) for ms in resets)
        lanes.append(_track(track, hz, sorted(boundaries + resets)))

    changes.sort(key=itemgetter(0, 1))
    cursor = 0
    state, previous, spike = {}, None, None
    for ms, player, x, y, z, yaw, pitch in heapq.merge(*lanes):
        start, current = _interval(rounds, ms)
        if previous != start:
            state, previous, spike = {}, start, None
        while cursor < len(changes) and changes[cursor][0] <= ms:
            time, priority, row = changes[cursor]
            cursor += 1
            if time < start:
                continue
            p = row.get("p")
            if priority == 0:
                state.pop(p, None)
            elif priority == 1:
                value = state.setdefault(_time(p), {})
                if "hp" in row:
                    hp = None if row["hp"] is None else _number(row["hp"])
                    value.update(hp=hp, alive=None if hp is None else hp > 0)
                if "armor" in row:
                    value["armor"] = None if row["armor"] is None else _number(row["armor"])
                for name in ("weapon", "alive", "has_spike"):
                    if name in row:
                        value[name] = row[name]
            elif row["kind"] in ("kill", "revive"):
                revive = row["kind"] == "revive"
                target = p if revive else row.get("target")
                if target is not None:
                    value = state.setdefault(_time(target), {})
                    value["alive"] = revive
                    if revive or value.get("hp") != 0:
                        value["hp"] = None
            else:
                spike = row
        info, value = players[player], state.get(player, {})
        carried = value.get("has_spike")
        if spike is not None:
            end = spike.get("end")
            carried = (None if end is not None and ms >= _time(end)
                       else spike["kind"] == "carry" and spike.get("p") == player)
        tick = (ms, current.get("round_number"), player, info.get("team"), info.get("agent"),
                x, y, z, yaw, pitch, value.get("alive"), value.get("hp"), value.get("armor"),
                value.get("weapon"), carried)
        for index, column in selected:
            column.append(tick[index])
    return columns
