"""Small artificial blind deltas in three historical layouts."""
from __future__ import annotations

import struct

from movement_evidence import Actors
from wire_fixtures import BitWriter, field_row, packed

GROUP = "/Script/ShooterGame.BlindManagerComponent"
PREFIX = "++Ares-Core+release-"
MODERN, MIDDLE, OLD = PREFIX + "13.05", PREFIX + "12.05", PREFIX + "12.04"
BODY = "/Game/Characters/Phoenix/Phoenix_PC.Phoenix_PC_C"
NAMES = {
    2: ("ActiveBlinds", 3853965310), 3: ("BlindId", 2836858544), 4: ("EffectID", 3321413110),
    5: ("SourceID", 4130766059), 6: ("bLocalEffect", 2802682995), 7: ("bTransient", 815378154),
    8: ("InitialDuration", 1370668337), 9: ("StartNetMovementTime", 2358118895),
    10: ("BlindConfig", 4121438116), 11: ("CausingActor", 2370661694),
    13: ("LongestActiveBlindDuration", 3668710569),
}


def declarations(build=MODERN):
    fields = NAMES.copy()
    if build == OLD:
        fields[4], fields[5] = fields[5], fields[4]
    return {GROUP: fields}


def actor(a=200, group=BODY, channel=7, time=10, packet=3, event="open"):
    return dict(event=event, actor_net_guid=a, class_path=group, channel_index=channel, time_ms=time, packet_id=packet)


def decoder(build=MODERN, **options):
    from blind_manager import Decoder

    args = dict(declared=declarations(build), registry={208: ("BlindManagerComponent", 200)}, actors=Actors([actor()]))
    return Decoder(build, **(args | options))


def member(raw, key, value, width=None):
    return raw, width if width is not None else 8 * len(raw), key, value


def item(number=0, effect=84, source=422, duration=1.75, seconds=4.25, build=MODERN):
    text = "DedicatedServerWorldSourceID"
    raw = struct.pack("<i", len(text) + 1) + text.encode("ascii") + bytes(5)
    name, width = BitWriter().write(0, 1).raw(raw, len(raw) * 8).to_bytes()
    fields = {
        3: member(struct.pack("<I", number), "value_i64", number),
        4: member(struct.pack("<q", effect), "value_i64", effect),
        5: member(name, "value_str", text, width),
        6: member(bytes(1), "value_bool", False, 1),
        7: member(bytes(1), "value_bool", False, 1),
        8: member(struct.pack("<f", duration), "value_f64", duration),
        9: member(struct.pack("<f", seconds), "value_f64", seconds),
        10: member(packed(759), "value_i64", 759),
        11: member(packed(source), "value_i64", source),
    }
    if build in (OLD, MIDDLE):
        fields[5] = member(b"\x01\x00", "value_str", "0", 9)
    if build == OLD:
        fields[4], fields[5] = fields[5], fields[4]
    return fields


def parent(t=80, packet=4, **kwargs):
    return field_row(dict(time_ms=t, packet_id=packet, channel_index=7, actor_net_guid=200,
                          object_net_guid=208, group_path=GROUP, handle=2, field_name="ActiveBlinds",
                          compatible_checksum=3853965310), **kwargs)


def longest(value, **args):
    return parent(handle=13, field_name="LongestActiveBlindDuration", compatible_checksum=3668710569,
                  raw_bits=struct.pack("<f", value), bit_count=32, value_f64=value, **args)


def delta(size=1, updates=None, *, index=60, build=MODERN, extra=False, **args):
    rows = []
    writer = BitWriter().packed(size)
    if updates is None:
        updates = [(0, item(build=build))]
    for j, values in updates:
        writer.packed(j + 1)
        for h, (raw, width, key, value) in values.items():
            writer.packed(h + 1).packed(width).raw(raw, width)
            if build == MODERN:
                label = f"ActiveBlinds[{j}].{NAMES[h][0]}"
                rows.append(parent(**args, handle=h, compatible_checksum=None, field_name=label,
                                   bit_count=width, raw_bits=raw, **{key: value}))
        writer.packed(0)
    writer.packed(0)
    if extra:
        writer.packed(0)
    raw, width = writer.to_bytes()
    rows.append(parent(raw_bits=raw, bit_count=width, **args))
    return list(enumerate(rows, index - len(rows) + 1))
