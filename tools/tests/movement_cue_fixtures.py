"""Synthetic movement-related effect assets and command windows."""
from __future__ import annotations

import struct

from cellular_fixtures import BASE, C, SHOT, SHOT_SLOTS, TAGS
from wire_fixtures import BitWriter, array, field_row, packed

PLAY = "MulticastPlayContinuousEffect"
CACHE = BASE + C
SLIDE = "FXC_Sprinter_CrouchSlide_C"
PORTAL = "FXC_Teleporter_CharacterEnter_1P_C"
REG = {202: ("EffectManager", 200), 141: (SLIDE, 143), 145: (PORTAL, 147),
       143: ("/Game/Characters/Sprinter/S0/Ability_E/FXC_Sprinter_CrouchSlide", None),
       147: ("/Game/Blueprints/Environment/FXC_Teleporter_CharacterEnter_1P", None)}
CORE = {k: v for k, v in SHOT_SLOTS.items() if k < 26}
CORE.update({2: ("FloatValues", 1776347100), 3: ("58", 2145146086), 4: ("Float", 3654548506)})
ONE = {**CORE, 26: ("ClientControllerThatTriggered", 176186666),
       27: ("StartMovementTime", 2613419017), 28: ("AllianceFilter", 2270825073)}
CONTINUOUS = {
    **CORE, 26: ("EffectID", 2340855891), 27: ("SourceID", 3091751246),
    28: ("bLocalEffect", 3706366729), 29: ("bTransient", 2114604817),
    30: ONE[26], 31: ONE[27], 32: ONE[28],
}
DECL = {CACHE: {0: (PLAY, 2600637629), 1: (SHOT, 1392462116)},
        BASE + ":" + SHOT: ONE, BASE + ":" + PLAY: CONTINUOUS,
        TAGS: {180: ("FXC.EffectContext", 0)}}


def cue(shot=False, tick=40, rich=False):
    values = {0: packed(145 if shot else 141), 1: packed(0), 22: bytes(24), 23: bytes(24),
              24: struct.pack("<ddd", 1., 1., 1.)}
    if rich:
        values[2] = array([(0, [(3, 16, packed(180)), (4, 32, struct.pack("<f", 2.))])])
        values[10] = array([(0, [(11, 16, packed(180)), (12, 16, packed(200))])])
    if not shot:
        word = b"DedicatedServerWorldSourceID\0"
        fname = BitWriter().write(0, 1).write(len(word), 32).raw(word, len(word) * 8).write(0, 32)
        values.update({26: struct.pack("<q", 412), 27: fname.to_bytes(), 28: (b"\0", 1), 29: (b"\0", 1)})
    end = 27 if shot else 31
    if rich:
        values[end - 1] = packed(34)
    values[end] = struct.pack("<f", tick / 128)
    values[end + 1] = (b"\3", 3)
    records = []
    for idx in sorted(values):
        data = values[idx]
        raw, width = data if isinstance(data, tuple) else (data, len(data) * 8)
        fn, slots = (SHOT, ONE) if shot else (PLAY, CONTINUOUS)
        key, checksum = slots[idx]
        records.append(field_row(time_ms=75, packet_id=9, actor_net_guid=200, channel_index=30,
                                 object_net_guid=202, group_path=CACHE, handle=int(shot),
                                 field_name=fn + "." + key, compatible_checksum=checksum,
                                 raw_bits=raw, bit_count=width))
    return records
