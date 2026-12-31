"""Tiny synthetic traces, assembled only in memory."""

from __future__ import annotations

from copy import deepcopy

from vrfkit_tools.core.mode_evidence import NEGATIVES, OPS, PACKAGE, STATE
from vrfkit_tools.core.privacy import RELEASE_PREFIX

BUILD = RELEASE_PREFIX + "13.11"
RULES = {
    "Team Deathmatch": {"limit": 3},
    "Deathmatch": {"limit": 3},
    "Escalation": {"last_stage": 2, "threshold": 10},
    "Skirmish": {"sizes": [1, 1], "loadout": 6, "victory": "elimination", "spawn": "round"},
    "Bomb": {},
}


def _info(candidate, role, sample):
    custom = candidate == "Custom" and role != "control"
    mode = "Bomb" if custom or role == "control" else candidate
    identity = ["/Game/Example/Source.Source_C", "/Game/Example/Rules", [12, 5, 21]]
    if mode == "Bomb":
        identity = [STATE[mode], PACKAGE[mode], [142, 14, 3576505449]]
    roster = {"Team Deathmatch": [0, 0, 1], "Deathmatch": [0, 1, 2]}.get(mode, [0, 1])
    return {
        "source": "official",
        "capture": sample,
        "ruleset": mode,
        "queue": "custom" if custom else "standard",
        "variant": 2,
        "region": "global",
        "build": BUILD,
        "map": 8,
        "settings": 9,
        "identity": identity,
        "units": roster,
        "unit": "player" if mode == "Deathmatch" else "team",
        "rules": RULES[mode].copy(),
    }


def _events(info, *, timed):
    mode, roster = info["ruleset"], info["units"]
    if info["queue"] == "custom":
        yield "modifiers", 0, 0, 0
    yield "warmup", 10
    if mode == "Deathmatch":
        yield "score", 1, 2
        yield "reset", 10
    yield "live", 6
    for i, unit in enumerate(roster):
        yield "join", i, unit, 2 * i + 100
        yield "spawn", i, 2 * i + 200
        if mode == "Skirmish":
            yield "equip", i, 6
    yield "clock", 2
    if info["queue"] == "custom":
        yield "modifiers", 1, 0, 0
        yield "pause", 1
        yield "clock", 2
        yield "pause", 0
    if mode in ("Team Deathmatch", "Deathmatch"):
        yield "death", 2, 204, 0, 1 if mode == "Team Deathmatch" else None
        yield "death", 1, 202, 1, None
        yield "spawn", 2, 300
    elif mode == "Skirmish":
        yield "reset", 6
        yield "death", 1, 202, 0, None
    if mode in ("Team Deathmatch", "Escalation"):
        yield "stage", 0, 1
        yield "equip", 0, 6
        if mode == "Escalation":
            yield "death", 1, 202, 0, None
            yield "credit", 0, 10
        yield "stage", 0, 2
        yield "equip", 0, 7
    for unit in sorted(set(roster)):
        yield "score", unit, 0
    yield "score", 0, 1 if timed else 3
    if timed:
        yield "clock", 0
    end = {"Skirmish": "elimination", "Escalation": "stage"}.get(mode, "score")
    yield "finish", "time" if timed else end, 0


def _stream(info, *, saved, timed):
    start, index = (300, 0) if saved else (0, None)
    state, mode, (slots, handle, crc) = info["identity"]
    identity = {
        "state": state,
        "actor": 4,
        "channel": 2,
        "packet": 0,
        "name": "GameModeClass",
        "slots": slots,
        "handle": handle,
        "crc": crc,
        "width": 8,
        "raw": "0a",
        "objects": [[7, mode, None], [5, mode.split("/")[-1] + "_C", 7]],
    }
    actors = [[4, state, 2, 0, None], [6, "CANARY", 4, 1, 90]]
    specs, rows = {}, []
    scores = [None] * len(set(info["units"]))
    now = start + info["capture"]
    events = [("live", 10), ("score", 1, 8)] if saved else _events(info, timed=timed)
    for packet, (op, *args) in enumerate(events, start=1):
        slot = sorted(OPS).index(op)
        spec = {"handle": slot, "crc": 100 + slot, "width": 6, "shape": 3}
        specs[op] = dict(spec, receiver="CANARY", slots=20, codes=[1, 2])
        if op == "reset":
            scores = [None] * len(scores)
        delta = None
        if op == "score":
            unit, n = args
            if scores[unit] is not None:
                delta = n - scores[unit]
            scores[unit] = n
        if op != "death" or rows[-1]["op"] != "death":
            now += 2
        rows.append(
            dict(
                spec,
                t=now,
                op=op,
                actor=6,
                channel=4,
                packet=packet,
                used=6,
                raw="10",
                code=1,
                args=args,
                delta=delta,
            )
        )
    ranking = [1, 2, 2] if not saved and info["ruleset"] == "Deathmatch" else []
    outcome = {
        "scores": scores,
        "ranking": ranking,
        "winners": [] if saved else [0],
        "finish": None if saved else rows[-1]["args"][0],
    }
    reader = {
        "build": BUILD,
        "index": index,
        "refusals": dict.fromkeys(NEGATIVES, 1),
        "windows": rows,
        "outcome": outcome,
    }
    return {
        "index": index,
        "start": start,
        "identity": identity,
        "actors": actors,
        "declarations": specs,
        "rust": reader,
        "python": deepcopy(reader),
        "truth": deepcopy(dict(outcome, source="recorded_events")),
    }


def proposal(candidate="Team Deathmatch", *, snapshots=True):
    captures = []
    for i, role in enumerate(("control", "holdout", "discovery"), 1):
        info = _info(candidate, role, i)
        timed = role == "holdout" and candidate in ("Team Deathmatch", "Escalation", "Deathmatch")
        inventory = {
            "chunks": 3,
            "chunk_bytes": 18,
            "header_strings": 5,
            "event_bytes": 0,
            "event_groups": 0,
            "checkpoints": [300] if snapshots else [],
            "duration_ms": 400,
        }
        streams = [_stream(info, saved=False, timed=timed)]
        if snapshots:
            streams.append(_stream(info, saved=True, timed=False))
        captures.append({"role": role, "provenance": info, "inventory": inventory, "streams": streams})
    return {"candidate": candidate, "schema": 1, "captures": captures}
