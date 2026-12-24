"""Synthetic actor lifetimes, routes and samples for movement evidence."""
from __future__ import annotations

import numpy as np

from movement_evidence import Actors
import movement_pipe_fixtures as pipe
import movement_wire as wire

BUILD = pipe.BUILD
OWNER = "/Game/Characters/_Core/BaseReplayController.BaseReplayController_C"
JANUS = "/Game/Characters/_Core/BaseJanusController.BaseJanusController_C"
BODY = "/Game/Characters/Sprinter/Sprinter_PC.Sprinter_PC_C"
PAWN = "/Game/Characters/Smonk/Smonk_PostDeath_PC.Smonk_PostDeath_PC_C"
RPC = "ReplaysClientReceiveRemoteCharacterUpdatesSingleArrayNoAutonomous"
ARGS = "/Script/ShooterGame.ReplayPlayerController:" + RPC


def groups(owner=OWNER, slot=3):
    return {owner + "_ClassNetCache": {slot: (RPC, 1292596038)},
            ARGS: {1: ("RemoteCharacterUpdates", 3517287995), 2: ("ShooterCharacterNetGuidValue", 1346155746),
                   3: ("ComponentDataStream", 639077222)}}


def actor(a=200, path=BODY, channel=30, p=1, t=2, event="open"):
    return dict(event=event, actor_net_guid=a, class_path=path, channel_index=channel, packet_id=p, time_ms=t)


def roster(*more, controller=None, player=None):
    return Actors([controller or actor(34, OWNER, 22), player or actor(), *more])


def rows(n=1, **change):
    source = (*pipe.SOURCE[:7], 3, 0, 1, 1, 0, 2)
    data = pipe.row(wire=(18, 1, 7, 7, 32768, 65535, 32768), source=source)
    moves = np.frombuffer(n * data, wire.ROW).copy()
    for key, value in change.items():
        moves[key] = value
    return moves


def write(key="bCrouchHeld", mode=3):
    data = actor(p=10, t=80)
    del data["event"], data["class_path"]
    data.update(group_path=BODY, object_net_guid=None, field_name=key, value_i64=None,
                value_bool=None, value_str=None, value_f64=None)
    if key == "bCrouchHeld":
        data.update(handle=58, compatible_checksum=1111509696, bit_count=1, raw_bits=b"\x01", value_bool=True)
    else:
        data.update(handle=30, compatible_checksum=2666583754, bit_count=8, raw_bits=bytes([mode]), value_i64=mode)
    return data


def tracks(**overrides):
    from movement_timeline import Timeline

    values = {
        "character_net_guid": [200, 202, 200, 202, 200],
        "packet_id": [8, 9, 11, 11, 40],
        "time_ms": [71, 75, 85, 86, 1400],
        "timestamp": [39, 39, 40, 40, 40],
        "rotation_yaw_multiplier": [16, 0, 2, 0, 0],
        "unused_byte": [1, 1, 3, 1, 5],
        "valid": [True] * 5,
        "marker": [0, 0, 1, 1, -1],
        "posture": [-1, 20, 20, 40, -1],
        "pos_x": [0, 1, 3, 1, 10],
        "pos_y": [0, 2, 4, 2, 10],
        "pos_z": [15, 3, 15, 3, 10],
        "vel_x": [100, 0, 1, 0, 1],
        "vel_y": [101, 0, 2, 0, 2],
        "vel_z": [0, 3, 3, 4, 0],
    }
    values.update(overrides)
    for k, v in values.items():
        kind = ("?" if k == "valid" else "<i2" if k in ("marker", "posture")
                else "<f4" if k.startswith(("pos_", "vel_")) else "<u4")
        values[k] = np.array(v, dtype=kind)
    return Timeline(values)
