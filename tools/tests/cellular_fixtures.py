"""Construct both CellularPatch actors and all node members from scalar values."""
import struct

from movement_evidence import Actors
from wire_fixtures import array, field_row, packed

BUILD = "++Ares-Core+release-"
T = ("/Game/Characters/Thorne/S0/Ability_4/Patch_Thorne_4_SlowField_Production."
     "Patch_Thorne_4_SlowField_Production_C")
P = ("/Game/Characters/Pandemic/S0/Ability_X/Patch_Pandemic_X_Circular."
     "Patch_Pandemic_X_Circular_C")
C = "_ClassNetCache"
FN = "NetMulticastUpdateNodeGrid"
ARGS = "/Script/ShooterGame.CellularPatch:" + FN
PULSE = "CallPlayerMovingInSlowField"
ARG = "PlayerMovingInSlowField"
MEMBERS = {
    0: ("X", 2015810256), 1: ("Y", 2039689165), 2: ("X", 1675081106), 3: ("Y", 1650608271),
    4: ("LowestNode", 640684540), 5: ("HeighestNode", 2293516150), 6: ("MaxDistance", 934544349),
    7: ("NodeArray", 303536822), 8: ("FloorZ", 613356914), 9: ("CeilingZ", 1009425482),
    10: ("Distance", 2487721383), 11: ("Normal", 3801603171), 12: ("bEdgePoint", 2228541529),
    13: ("Status", 2922277532), 15: ("bPatchIsValid", 87046630), 16: ("LineSize", 1192550726),
}
DECL = {T + C: {3: (FN, 29324730), 0: (PULSE, 3422081457)}, P + C: {1: (FN, 29324730)},
        ARGS: MEMBERS, T + ":" + PULSE: {0: (ARG, 2424469202)}}
BIG = struct.unpack("<f", struct.pack("<I", 0x7f7fffff))[0]
OPEN = {"event": "open", "actor_net_guid": 200, "time_ms": 800, "packet_id": 4, "channel_index": 41,
        "class_path": T, "spawn_x": 10., "spawn_y": 20., "spawn_z": 8., "spawn_yaw": 0.}


def actor(owner=T, **kw):
    return Actors([dict(OPEN, class_path=owner, **kw)])


def node(status=4, floor=0., ceiling=0., distance=BIG, normal=(0, 0, 32767), edge=False):
    return [(8, 32, struct.pack("<f", floor)), (9, 32, struct.pack("<f", ceiling)),
            (10, 32, struct.pack("<f", distance)), (11, 48, struct.pack("<HHH", *(n + 32768 for n in normal))),
            (12, 1, bytes([edge])), (13, 3, bytes([status]))]


def elements(width=5, height=3, pit=False):
    out = []
    for i in range(width * height):
        x, y = i % width - 1, i // width - 1
        if x == y == 0:
            value = node(3, 7., 67., 0., (19660, 0, 26214))
        elif (x, y) == (1, 0):
            value = node(3, 6., 68., 1., edge=pit)
        elif (x, y) == (2, 0):
            value = node(2, 6., 68., 2.)
        elif pit and i == 0:
            value = node(4, 7., 67., 2.)
        elif x <= 2 and y <= 1:
            value = node()
        else:
            value = node(0, distance=0., normal=(0, 0, 0))
        out.append((i, value))
    return out


def grid(owner=T, width=5, height=3, *, valid=True, entries=None, overrides=None):
    vals = {0: -1, 1: -1, 2: width - 2, 3: height - 2, 4: 6., 5: 68., 6: 1., 7: None, 15: True, 16: width}
    if not valid:
        vals = {0: 0, 1: 0, 2: 0, 3: 0, 4: BIG, 5: -BIG, 6: 0., 15: False, 16: 1}
    vals.update(overrides or {})
    rows = []
    for h, value in sorted(vals.items()):
        name, ck = MEMBERS[h]
        if h == 7:
            raw, n = array(elements(width, height, owner == P) if entries is None else entries)
        elif h == 15:
            raw, n = bytes([value]), 1
        else:
            raw, n = struct.pack("<f" if h in (4, 5, 6) else "<i", value), 32
        rows.append((12 + len(rows), field_row(time_ms=835, packet_id=6, channel_index=41, actor_net_guid=200,
                    group_path=owner + C, handle=1 if owner == P else 3, field_name=FN + "." + name,
                    compatible_checksum=ck, raw_bits=raw, bit_count=n)))
    return rows


BASE = "/Script/ShooterGame.EffectManagerComponent"
TAGS = "NetworkGameplayTagNodeIndex"
SHOT = "MulticastPlayOneShotEffect"
PACKAGE = "/Game/Characters/Thorne/S0/Ability_4/FXC_Thorne_4_SlowFieldFootsteps_Production"
FOOT = "FXC_Thorne_4_SlowFieldFootsteps_Production_C"
SHOT_SLOTS = {
    0: ("EffectContainer", 2464220081), 1: ("WaitOnReplicationActor", 320507500),
    10: ("ObjectValues", 2603685570), 11: ("58", 1012937640), 12: ("100", 2873024973),
    22: ("249", 747197698), 23: ("Translation", 2235276067), 24: ("Scale3D", 2983776962),
    27: ("StartMovementTime", 2613419017), 28: ("AllianceFilter", 2270825073),
}
SCHEMA = {**DECL, BASE + C: {1: (SHOT, 1392462116)}, BASE + ":" + SHOT: SHOT_SLOTS,
          TAGS: {180: ("FXC.EffectContext", 0)}}
REG = {102: ("EffectManager", 100), 141: (FOOT, 143), 143: (PACKAGE, None)}
PC = "/Game/Characters/Test/Test_PC.Test_PC_C"
PAWN = "/Game/Characters/Clay/S0/Ability_E/Pawn_Clay_E_Boomba.Pawn_Clay_E_Boomba_C"
OPEN_PC = dict(OPEN, actor_net_guid=100, class_path=PC, channel_index=17, packet_id=1, time_ms=1)


def pulse(present=True, packet=10, ms=903):
    return field_row(time_ms=ms, packet_id=packet, channel_index=41, actor_net_guid=200, group_path=T + C, handle=0,
                     field_name=PULSE + "." + ARG if present else PULSE, compatible_checksum=2424469202 if present else None,
                     raw_bits=b"\1" if present else bytes(2), bit_count=1 if present else 9)


def pair(tag=180, patch=200):
    return [(11, 8 * len(packed(tag)), packed(tag)), (12, 8 * len(packed(patch)), packed(patch))]


def footstep(*, ms=903, packet=9, patch=200, tag=180, clock=1., changed=None):
    values = {
        0: packed(141), 1: packed(0), 10: array([(0, pair(tag, patch))]),
        22: bytes(24), 23: bytes(24), 24: struct.pack("<ddd", 1., 1., 1.),
        27: struct.pack("<f", clock), 28: (b"\3", 3),
    }
    values.update(changed or {})
    out = []
    for h, val in values.items():
        raw, n = val if isinstance(val, tuple) else (val, len(val) * 8)
        key, crc = SHOT_SLOTS[h]
        out.append(field_row(time_ms=ms, packet_id=packet, channel_index=17, actor_net_guid=100, object_net_guid=102,
                             handle=1, group_path=BASE + C, field_name=SHOT + "." + key, compatible_checksum=crc,
                             raw_bits=raw, bit_count=n))
    return list(enumerate(out, 40))


def sample(tick=127, packet=8, ms=900, **kw):
    base = dict(character_net_guid=100, packet_id=packet, timestamp=tick, time_ms=ms,
                pos_x=16., pos_y=100., pos_z=74., vel_x=45., vel_y=60., vel_z=-110., yaw=90.)
    return base | kw
