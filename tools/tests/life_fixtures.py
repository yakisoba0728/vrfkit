"""Synthetic game-state calls and prior reciprocal actor history."""
from __future__ import annotations

import struct

from combat_actors import Roster
from movement_evidence import Actors
from wire_fixtures import field_row, packed

PREFIX = "++Ares-Core+release-"
EARLY, BUILD, LATE = (PREFIX + v for v in ("11.08", "13.05", "13.11"))
GAME = "/Game/GameModes/Bomb/BombGameState.BombGameState_C"
PS = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C"
CNC = GAME + "_ClassNetCache"
RESET = "MulticastResetForRespawn"
RAISE = "MulticastReceivePlayerResurrectEvent"
BASE = "/Script/ShooterGame.ShooterGameState:"
RESET_ARGS = "/Script/ShooterGame.AresGameStateBase:" + RESET
SHAPE = {0: ("ShooterCharacter", 3160740819), 1: ("249", 1874998526),
         2: ("Translation", 131504838), 3: ("Scale3D", 3357891630)}
CAST = {0: ("ResurrectorPlayer", 2881757195), 1: ("ResurrectedPlayer", 2839967083),
        2: ("KillNumberInRoundForResurrector", 3208007951), 3: ("KillNumberInRoundForResurrected", 2047129552)}


def pc(agent):
    return f"/Game/Characters/{agent}/{agent}_PC.{agent}_PC_C"


def actor(guid, path, ch):
    return dict(actor_net_guid=guid, class_path=path, event="open", time_ms=5, packet_id=1, channel_index=ch)


def roster(build=BUILD, *, reset_handle=33, target=300, agent="Phoenix"):
    declared = {CNC: {reset_handle: (RESET, 3355081948), 19: (RAISE, 677580070)},
                RESET_ARGS: SHAPE.copy(), BASE+RAISE: CAST.copy()}
    people = [actor(40, GAME, 2), actor(10, PS, 3), actor(140, PS, 4), actor(80, pc("Thorne"), 5),
              actor(target, pc(agent), 6)]
    r = Roster(build, declared, {}, Actors(people))
    for p, a in ((10, 80), (140, target)):
        r.history[p, "SpawnedCharacter"].append((3, 20, 10, a))
        r.history[a, "PlayerState"].append((4, 21, 11, p))
    return r


def rows(fn, handle, slots, values, *, first=25, packet=55):
    out = []
    for h, (buf, w, typed) in sorted(values.items()):
        name, crc = slots[h]
        r = field_row(actor_net_guid=40, time_ms=2400, channel_index=2, packet_id=packet,
                      group_path=CNC, handle=handle, field_name=fn+"."+name,
                      compatible_checksum=crc, bit_count=w, raw_bits=buf, **typed)
        out.append((first+len(out), r))
    return out


def vector(x, y, z):
    return struct.pack("<ddd", x, y, z), 192, {"value_str": f"({x},{y},{z})"}


def reset(target=300, handle=33, rotation=(0, 0, -.5), scale=(1, 1, 1), **kw):
    return rows(RESET, handle, SHAPE, {0: (packed(target), len(packed(target))*8, {}), 1: vector(*rotation),
                                      2: vector(-10, 1.875, 4), 3: vector(*scale)}, **kw)


def revive(source=10, target=140, left=3, right=1, **kw):
    values = {i: (packed(p), 8 * len(packed(p)), {"value_i64": p}) for i, p in enumerate((source, target))}
    for i, n in enumerate((left, right), 2):
        if n is not None:
            values[i] = struct.pack("<i", n), 32, {"value_i64": n}
    return rows(RAISE, 19, CAST, values, **kw)


def edit(call, j, **changes):
    return [(i, dict(r, **changes) if k == j else r) for k, (i, r) in enumerate(call)]
