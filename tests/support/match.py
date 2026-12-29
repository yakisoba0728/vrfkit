"""Portable test data for one short phase cycle and independent reciprocal references."""
from __future__ import annotations

import struct

from .evidence import actor, event, export, field, packed, ref

STATE = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C"
GAME = "/Game/GameModes/Bomb/BombGameState.BombGameState_C"
PAWN = "/Game/Characters/Hunter/Hunter_PC.Hunter_PC_C"
CONTROL = "/Game/Characters/_Core/BaseReplayController.BaseReplayController_C"
CACHE = "_ClassNetCache"
SCORE = "/Script/ShooterGame.PlayerScoreComponent"
HELD, ACQUIRED, FLAG = "NumUltimatePoints", "TotalAcquiredUltimatePoints", "bUltimateActive"
IDENTITY = {
    STATE: {198: ("SpawnedCharacter", 1413303948), 200: (FLAG, 451234599), 201: (HELD, 3828482062),
            202: (ACQUIRED, 256783480)},
    SCORE: {2: ("Score", 2734335126)},
    PAWN: {14: ("PlayerState", 3964024390)},
}
PHASES = {
    GAME: {17: ("Phase", 959494593)}, GAME + CACHE: {25: ("MulticastSetPhase", 1520891497)},
    CONTROL + CACHE: {21: ("ClientGamePhaseBegin", 2539044092), 22: ("ClientGamePhaseEnded", 506138309)},
    "/Script/ShooterGame.AresPlayerController:ClientGamePhaseBegin": {0: ("NewPhase", 3954716686)},
    "/Script/ShooterGame.AresPlayerController:ClientGamePhaseEnded": {0: ("OldPhase", 3848100358)},
    "/Script/ShooterGame.ShooterGameState:MulticastSetPhase": {0: ("NewPhase", 3954716686)},
}
EVENTS = {"roundStarted": (2, "RoundStart"), "switchTeams": (3, "SwitchTeams"), "spikePlanted": (4, "SpikePlanted"),
          "spikeDefused": (5, "SpikeDefused"), "spikeExploded": (6, "SpikeExploded"),
          "characterDeath": (8, "CharacterDeath"), "characterUltimateUsed": (11, "CharacterUltimateUsed")}


def observed(group, time, *words, wide=False, **options):
    tag, suffix = EVENTS[group]
    text = "EReplayEventGroup::" + suffix
    label = (text + "\0").encode("utf-16-le" if wide else "utf-8")
    count = len(label) // -2 if wide else len(label)
    raw = struct.pack("<I" + "I" * len(words) + "i", tag, *words, count) + label + struct.pack("<f", time / 1000)
    projection = event(group, time, payload_tag=tag, payload_seconds=struct.unpack("<f", raw[-4:])[0],
                       payload_name=text, raw_payload=raw, payload_size=len(raw))
    projection.update({f"word{i}": value for i, value in enumerate(words)})
    return {**projection, **options}


def declarations(index):
    groups = []
    for path, slots in index.items():
        fields = [dict(handle=h, name=label, compatible_checksum=crc) for h, (label, crc) in slots.items()]
        groups.append(dict(path=path, fields=fields, declared_slots=max(slots, default=-1) + 1))
    return {"net_field_export_groups": groups}


def snapshot(index, fields, actors, registry=(), scope=0):
    header = dict(checkpoint_index=scope, checkpoint_id=f"checkpoint-{scope}")
    groups, members = [], []
    for ordinal, (path, slots) in enumerate(index.items()):
        groups.append(dict(ordinal=ordinal, group_path=path, path_name_index=ordinal, declared_slots=max(slots, default=-1) + 1))
        members.extend(dict(group_ordinal=ordinal, path_name_index=ordinal, handle=h, slot=h,
                            rendered_name=key, compatible_checksum=crc) for h, (key, crc) in slots.items())
    return {"checkpoint_" + key: [dict(r, **header) for r in rows] for key, rows in
            (("fields", fields), ("actors", actors), ("net_guids", registry),
             ("export_groups", groups), ("export_fields", members))}


def phase_cycle():
    items = [field("Phase", 8, 2, 1, group=GAME, handle=17, checksum=959494593, bits=packed("B", 1))]
    for new, stamp in ((2, 60), (3, 100), (4, 160)):
        for delta, (actor_id, group, h, value, parameter) in enumerate(
                ((4, CONTROL, 22, new - 1, "OldPhase"), (2, GAME, 25, new, "NewPhase"), (4, CONTROL, 21, new, "NewPhase"))):
            key = PHASES[group + CACHE][h][0] + "." + parameter
            items.append(field(key, stamp, actor_id, value, group=group + CACHE, handle=h, bits=packed("B", value),
                               checksum=3848100358 if parameter == "OldPhase" else 3954716686, packet_id=stamp + delta))
    return items


def pair(state=6, pawn=8, stamp=200):
    return [field("SpawnedCharacter", stamp, state, pawn, group=STATE, handle=198, checksum=1413303948, bits=ref(pawn)),
            field("PlayerState", stamp + 1, pawn, state, group=PAWN, handle=14, checksum=3964024390, bits=ref(state))]


def points(slot, value, stamp, **changes):
    path = SCORE if slot == 2 else STATE
    key, checksum = IDENTITY[path][slot]
    bits = (bytes([int(value)]), 1) if slot == 200 else packed("i", value)
    return {**field(key, stamp, 6, value, group=path, bits=bits, handle=slot, checksum=checksum,
                    object_net_guid=10 if slot == 2 else None), **changes}


def basic_export(root, *, fields=(), events=(), actors=(), registry=(), groups=None, **options):
    people = [actor(2, GAME), actor(4, CONTROL), actor(6, STATE), actor(8, PAWN), *actors]
    metadata = declarations({**PHASES, **IDENTITY, **(groups or {})})
    return export(root, manifest=metadata, actors=people, fields=[*phase_cycle(), *pair(), *fields],
                  events=[observed("roundStarted", 100, 0), *events], net_guids=registry, **options)


def balance_export(root, **options):
    rows = [points(201, 3, 300), points(202, 3, 300), points(2, 95, 510),
            points(200, True, 720), points(202, 9, 720), points(201, 0, 730), points(200, False, 800)]
    marker = observed("characterUltimateUsed", 700, 8, wide=True)
    feed = [observed("switchTeams", 570, 1), marker, dict(marker, id="second")]
    kwargs = dict(fields=rows, events=feed, registry=[dict(net_guid=10, outer_net_guid=6, path="PlayerScoreComponent")])
    return basic_export(root, **{**kwargs, **options})
