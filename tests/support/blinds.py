"""A direct recipient with manager updates, independent RPCs and cast observations."""
from __future__ import annotations

from . import abilities, effects
from .evidence import actor, delta, export, field, packed, ref
from .match import CACHE, CONTROL, GAME, IDENTITY, PAWN, PHASES, STATE, declarations, observed, pair, phase_cycle, snapshot

BODY = effects.asset("Breach/Breach_PC")
ITEM = effects.asset("Breach/S0/Ability_Q/Ability_Breach_Q_Flash")
CAUSE = effects.asset("Breach/S0/Ability_Q/Projectile_Breach_Q_ThroughWalls_Flash")
MANAGER = "/Script/ShooterGame.BlindManagerComponent"
PLAY = "MulticastPlayContinuousEffect"
STOP = effects.STOP
BASE = effects.BASE
LABELS = ["ActiveBlinds", "BlindId", "EffectID", "SourceID", "bLocalEffect", "bTransient", "InitialDuration",
          "StartNetMovementTime", "BlindConfig", "CausingActor"]
BLIND = dict(enumerate(zip(LABELS, (3853965310, 2836858544, 3321413110, 4130766059, 2802682995, 815378154,
                                   1370668337, 2358118895, 4121438116, 2370661694)), 2))
BLIND[13] = ("LongestActiveBlindDuration", 3668710569)
POINTERS = {11: ("Owner", 1022089157), 13: ("Instigator", 220456479)}
ARG = {0: ("EffectContainer", 2464220081), 1: ("WaitOnReplicationActor", 320507500),
       6: ("VectorValues", 303434240), 7: ("58", 359220249), 8: ("59", 364538706),
       22: ("249", 747197698), 23: ("Translation", 2235276067), 24: ("Scale3D", 2983776962),
       26: ("EffectID", 2340855891), 27: ("SourceID", 3091751246), 28: ("bLocalEffect", 3706366729),
       29: ("bTransient", 2114604817), 31: ("StartMovementTime", 2613419017), 32: ("AllianceFilter", 2270825073)}
GROUPS = {**IDENTITY, **PHASES, **abilities.GROUPS, BODY: {**IDENTITY[PAWN], 58: ("bCrouchHeld", 1111509696)},
          ITEM: POINTERS, CAUSE: POINTERS, MANAGER: BLIND, BASE + CACHE: {0: (PLAY, 2600637629), 2: (STOP, 3464519559)},
          BASE + ":" + PLAY: ARG, BASE + ":" + STOP: {**effects.GROUPS[BASE + ":" + STOP], 6: ("StopMovementTime", 244888268)},
          "NetworkGameplayTagNodeIndex": {1: ("FXC.FinalLocation", 0)}}
ROOT = "/Game/Characters/Breach/S0/Ability_Q/"
REGISTRY = [dict(net_guid=guid, path=label, outer_net_guid=owner) for guid, label, owner in (
    (24, "BlindManagerComponent", 8), (26, "EffectManager", 8),
    (129, "BlindConfig_Breach_Q_Flash_C", 131), (131, ROOT + "BlindConfig_Breach_Q_Flash", None),
    (133, "FXC_Breach_Q_Blind_C", 135), (135, ROOT + "FXC_Breach_Q_Blind", None))]
NAME = "DedicatedServerWorldSourceID"


def values(blind=5, effect=7, cause=22, seconds=.75, time=1.0):
    return {3: (blind, packed("I", blind)), 4: (effect, packed("q", effect)), 5: (NAME, effects.source_name()),
            6: (False, (b"\0", 1)), 7: (False, (b"\0", 1)), 8: (seconds, packed("f", seconds)),
            9: (time, packed("f", time)), 10: (129, ref(129)), 11: (cause, ref(cause))}


def array(ms, *updates, longest=None):
    rows, writes = [], []
    for index, patch in enumerate(updates):
        writes.append((index, [(h, bits) for h, (_, bits) in patch.items()]))
        rows.extend(field(f"ActiveBlinds[{index}].{BLIND[h][0]}", ms, 8, item, group=MANAGER, bits=bits, handle=h,
                          object_net_guid=24) for h, (item, bits) in patch.items())
    rows.append(field("ActiveBlinds", ms, 8, bits=delta(*writes), group=MANAGER, handle=2,
                      checksum=3853965310, object_net_guid=24))
    if longest is not None:
        rows.append(field(BLIND[13][0], ms, 8, longest, bits=packed("f", longest), handle=13, group=MANAGER,
                          checksum=3668710569, object_net_guid=24))
    return rows


def command(ms=410, stop=False, effect=7, **overrides):
    name, slot = (STOP, 2) if stop else (PLAY, 0)
    identity = [values(effect=effect)[i] for i in (4, 5, 6, 7)]
    if stop:
        args = {**dict(enumerate(identity)), 6: (1.75, packed("f", 1.75))}
    else:
        vector = delta((0, [(7, ref(1)), (8, packed("ddd", 500, 0, 76))]))
        args = {0: (133, ref(133)), 1: (0, ref(0)), 6: ('[{"tag":1,"value":{"x":500,"y":0,"z":76}}]', vector),
                22: ("(0,0,0)", packed("ddd", 0, 0, 0)), 23: ("(0,0,0)", packed("ddd", 0, 0, 0)),
                24: ("(1,1,1)", packed("ddd", 1, 1, 1)), **dict(enumerate(identity, 26)),
                31: (1., packed("f", 1.)), 32: (3, (b"\3", 3))}
    result = []
    for n, (value, bits) in args.items():
        label, crc = GROUPS[BASE + ":" + name][n]
        row = field(name + "." + label, ms, 8, value, group=BASE + CACHE, bits=bits, handle=slot, checksum=crc,
                    object_net_guid=26, packet_id=ms - 1)
        result.append({**row, **overrides})
    return result


def bound():
    rows = [*phase_cycle(), *pair(), *abilities.setup_fields()]
    for row in rows:
        if row["group_path"] == PAWN:
            row["group_path"] = BODY
        if row["group_path"] == abilities.ABILITY:
            row["group_path"] = ITEM
    for when, a, path, h, value in ((235, 14, ITEM, 13, 8), (300, 22, CAUSE, 11, 14), (300, 22, CAUSE, 13, 8)):
        rows.append(field(POINTERS[h][0], when, a, value, group=path, handle=h, checksum=POINTERS[h][1], bits=ref(value)))
    rows.append(field("bCrouchHeld", 375, 8, False, group=BODY, bits=(b"\0", 1), handle=58, checksum=1111509696))
    return sorted(rows, key=lambda r: r["packet_id"])


def sample(tick, **options):
    return {**dict(character_net_guid=8, timestamp=tick, time_ms=400 + (tick - 127) * 8,
                   packet_id=tick + 260, pos_x=0, pos_y=0, pos_z=0, yaw=0, pitch=0), **options}


def sequence():
    return [*command(), *array(410, values(), longest=.75), *abilities.cast(),
            *command(1160, True), *array(1160, longest=0.)]


def blind_export(root, *, rows=None, **changes):
    people = [actor(2, GAME), actor(4, CONTROL), actor(6, STATE), actor(8, BODY), actor(14, ITEM), actor(22, CAUSE, time=300)]
    saved = snapshot({MANAGER: BLIND}, array(610, values(cause=0)), [actor(8, BODY, time=610)], REGISTRY)
    saved["checkpoint_export_groups"][0]["declared_slots"] = 15
    data = dict(actors=people, manifest=declarations(GROUPS), net_guids=[*REGISTRY, *abilities.REGISTRY],
                fields=[*bound(), *(rows if rows is not None else sequence())], events=[observed("roundStarted", 100, 0)],
                movement=[sample(k) for k in (127, 128, 143, 144)], **saved)
    return export(root, **{**data, **changes})
