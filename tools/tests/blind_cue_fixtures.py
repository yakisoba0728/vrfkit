"""Artificial Guide replay-controller and Stealth decoy payloads."""
from __future__ import annotations

import json
import struct
from types import SimpleNamespace

from blind_fixtures import MODERN, actor
from blind_source_fixtures import DECOY, FLASH, GUIDE, STEALTH
from movement_evidence import Actors
from wire_fixtures import array, field_row, packed

REPLAY = "/Script/ShooterGame.ReplayEffectComponent"
BASE = "/Script/ShooterGame.EffectManagerComponent"
CNC = "_ClassNetCache"
AT = "ReplayPlayOneShotEffectAtLocation"
PLAY = "MulticastPlayOneShotEffect"
TAG = "NetworkGameplayTagNodeIndex"
COMMON = {0: ("EffectContainer", 2464220081), 1: ("WaitOnReplicationActor", 320507500)}
ARGS = COMMON | {10: ("ObjectValues", 2603685570), 11: ("58", 1012937640), 12: ("100", 2873024973),
                 22: ("248", 598402184), 23: ("249", 2526428638),
                 24: ("AllianceFilter", 2270825073), 25: ("StartMovementTime", 2613419017)}
SELF = COMMON | {22: ("249", 747197698), 23: ("Translation", 2235276067), 24: ("Scale3D", 2983776962),
                 27: ("StartMovementTime", 2613419017), 28: ("AllianceFilter", 2270825073)}
HIT, MISS = "FXC_Guide_E_HawkFlash_FlashHitConfirm", "FXC_Guide_E_HawkFlash_FlashNonHit"
BURST = "FXC_Stealth_4_FlashExplosion"
REG = {10: ("ReplayEffect", 2), 204: ("EffectManager", 200),
       301: (HIT+"_C", 303), 303: (GUIDE+HIT, None), 305: (MISS+"_C", 307), 307: (GUIDE+MISS, None),
       309: (BURST+"_C", 311), 311: (STEALTH+BURST, None)}


def roster(build=MODERN, *, legacy=False):
    name = "BaseJanusController" if legacy else "BaseReplayController"
    ctrl = f"/Game/Characters/_Core/{name}.{name}_C"
    openings = [actor(2, ctrl, 1), actor(130, FLASH, 4, 695, 80), actor(200, DECOY, 5, 200, 19)]
    declared = {REPLAY+CNC: {1: (AT, 4190414042)}, BASE+CNC: {1: (PLAY, 1392462116)},
                REPLAY+":"+AT: ARGS.copy(), BASE+":"+PLAY: SELF.copy(),
                TAG: {150: ("FXC.EffectContext", 0)}}
    return SimpleNamespace(actors=Actors(openings), build=build, declared=declared, registry=REG.copy())


def point(x, y, z):
    return struct.pack("<ddd", x, y, z), 192, "value_str", f"({x},{y},{z})"


def command(asset=301, *, guid=130, clock=None, rotation=None, at=60, tag=150):
    decoy = asset == 309
    path, fn, a, o, ch, args = ((BASE, PLAY, 200, 204, 5, SELF) if decoy else (REPLAY, AT, 2, 10, 1, ARGS))
    if clock is None:
        clock = 1.25 if decoy else 4.1259765625
    raw_clock = struct.pack("<f", clock)
    start = raw_clock, 32, "value_f64", struct.unpack("<f", raw_clock)[0]
    alliance = bytes([3]), 3, "value_i64", 3
    members = {0: (packed(asset), 16, "value_i64", asset), 1: (packed(0), 8, "value_i64", 0)}
    if decoy:
        members.update({22: point(*(rotation or (0., 0., .5))), 23: point(0, 0, 0), 24: point(1, 1, 1),
                        27: start, 28: alliance})
    else:
        fields = [(h, 8*len(packed(n)), packed(n)) for h, n in ((11, tag), (12, guid))]
        raw, w = array([(0, fields)])
        text = json.dumps([dict(tag=tag, value=guid)], separators=(",", ":"))
        members.update({10: (raw, w, "value_str", text), 22: point(87.5, -20, 8),
                        23: (bytes(1), 3, "value_str", "rot(0,0,0)"), 24: alliance, 25: start})
    rows = []
    for h, (raw, width, column, value) in members.items():
        name, crc = args[h]
        row = field_row(time_ms=1000, packet_id=120, actor_net_guid=a, object_net_guid=o, channel_index=ch,
                        group_path=path+CNC, handle=1, field_name=fn+"."+name, compatible_checksum=crc,
                        raw_bits=raw, bit_count=width, **{column: value})
        rows.append((at+len(rows), row))
    return rows


def edit(rows, j, **changes):
    return [(n, row | changes if k == j else row) for k, (n, row) in enumerate(rows)]
