"""Replay-effect calls, controller inputs and independent damage on the same tick."""
from __future__ import annotations

from .combat import BASE as DAMAGE, DAMAGE as BASE_ARGS, REGISTRY as VICTIM, damage
from .custody import GUN, INVENTORY
from .effects import source_name
from .evidence import Window, actor, delta, field, packed, ref
from .match import CACHE, CONTROL, IDENTITY, PAWN, PHASES, STATE, basic_export, pair

BASE = "/Script/ShooterGame.ReplayEffectComponent"
PLAY, STOP = "ReplayPlayContinuousEffectAtLocation", "ReplayStopContinuousEffectAtLocation"
POINT = "MulticastNotifyDamage_Point"
CAPTURE = "ClientReplayReceiveInputEventProcessingCapture"
CONTROLLER = CONTROL + CACHE
TAGS = "NetworkGameplayTagNodeIndex"
MACHINE = "/Script/ShooterGame.EquippableStateMachineComponent"
AMMO = "/Script/ShooterGame.AmmoComponent"
PUMP = "/Game/Equippables/Guns/Shotguns/PumpShotgun/"
BUCKY = PUMP + "PumpShotgun.PumpShotgun_C"
PLAY_ARGS = {
    0: ("EffectContainer", 2464220081), 1: ("EffectID", 2251343646), 2: ("SourceID", 3053323779),
    3: ("bLocalEffect", 2037285509), 4: ("bTransient", 2529322967), 5: ("WaitOnReplicationActor", 320507500),
    6: ("FloatValues", 1776347100), 7: ("58", 2145146086), 8: ("Float", 3654548506),
    10: ("VectorValues", 303434240), 11: ("58", 359220249), 12: ("59", 364538706),
    14: ("ObjectValues", 2603685570), 15: ("58", 1012937640), 16: ("100", 2873024973),
    26: ("248", 598402184), 27: ("249", 2526428638), 28: ("AllianceFilter", 2270825073),
    29: ("StartMovementTime", 2613419017),
}
STOP_ARGS = {0: ("EffectID", 2340855891), 1: ("SourceID", 3091751246), 2: ("bLocalEffect", 3706366729),
             3: ("bTransient", 2114604817), 4: ("StopMovementTime", 244888268)}
NORMAL = ("FiringState.NumProjectiles", "FiringState.BurstShotNumber", "FiringState.AmmoRemaining",
          "FiringState.RandomSeed", "FiringState.FiringState", "FiringState.FiringPlayerState", "FXC.EffectContext",
          "FXC.Delay")
TAG_NAMES = {**dict(enumerate(NORMAL, 1)), **{i + 10: f"FiringState.AttackVector.{i}" for i in range(1, 16)}}
BEFORE = (373546733, 2411199848, 1627280815, 3523006155, 3181839897, 3250755477, 3533997598,
          3290343956, 3769672885, 4169273793, 314962236, 1435614478, 3234979, 3709621854, 3155865075)
AFTER = (2473927862, 2682914242, 2211868506, 4009348978, 3039481810, 2428555334, 3039845814,
         3084601965, 3358662469, 1364725577, 2201769827)
POINT_ARGS = {
    **{i: (BASE_ARGS[i][0], crc) for i, crc in enumerate(BEFORE)},
    **{i: (BASE_ARGS[i][0], crc) for i, crc in enumerate(AFTER, 16)},
    27: ("DamagedComponent", 187630108), 28: ("DamagedBone", 2979173670),
    29: ("bIsWallPenetration", 269137466), 30: ("FalloffMultiplier", 4122399917),
    31: ("DamageDirection", 1928409662), 32: ("DamageImpactLocation", 1759610743),
    33: ("DamageImpactNormal", 3521208826), 34: ("DamageImpactBoneRelativeLocation", 602636452),
    **{i + 8: value for i, value in BASE_ARGS.items() if i >= 33},
}
GROUPS = {
    BASE + CACHE: {0: (PLAY, 351127592), 2: (STOP, 22432644)}, BASE + ":" + PLAY: PLAY_ARGS,
    BASE + ":" + STOP: STOP_ARGS, TAGS: {tag: (name, 0) for tag, name in TAG_NAMES.items()},
    STATE: {**IDENTITY[STATE], 14: ("PlayerId", 2396673102)},
    CONTROLLER: {**PHASES[CONTROLLER], 0: (CAPTURE, 1158893449)},
    "/Script/ShooterGame.ReplayPlayerController:" + CAPTURE: {0: ("PlayerID", 2396673102), 1: ("InputEventData", 2690731358)},
    INVENTORY: {22: ("NewCurrentEquippable", 3387035138)}, GUN: {11: ("Owner", 1022089157)},
    AMMO: {2: ("AuthResourceAmount", 4065072363)}, MACHINE: {2: ("CurrentState", 4056670932)},
    DAMAGE + CACHE: {1: (POINT, 457657198)}, DAMAGE + ":" + POINT: POINT_ARGS,
}


def tags(head, pairs):
    return delta(*((index, [(head, ref(tag)), (head + 1, payload)]) for index, (tag, payload) in enumerate(pairs)))


def command(*, ms=500, stop=False, ammo=8, count=1, burst=None, noise=False, origin=(0., 0., 0.),
            rays=None, other=False, ids=(34, 6, 8), wait=0, clock=None, alliance=3, effect=7, objects=None):
    fn, args = (STOP, STOP_ARGS) if stop else (PLAY, PLAY_ARGS)
    if stop:
        values = {0: packed("q", effect), 1: source_name(), 2: (b"\0", 1), 3: (b"\1", 1),
                  4: packed("f", -1 if clock is None else clock)}
    else:
        floats = [(1, count), (2, burst), (3, ammo), (4, -628)]
        if rays is None:
            rays = [(1., 0., 0.)] * count
        if objects is None:
            objects = [(5, ids[0]), (6, ids[1]), *(([(65535, 51)]) if noise else []), (7, ids[2])]
        values = {0: ref(41), 1: packed("q", effect), 2: source_name(), 3: (b"\0", 1), 4: (b"\1", 1), 5: ref(wait),
                  6: tags(7, [(k, packed("f", n)) for k, n in floats if n is not None]),
                  10: tags(11, [(index, packed("3d", *ray)) for index, ray in enumerate(rays, 11)]),
                  14: tags(15, [(k, ref(n)) for k, n in objects]), 26: packed("3d", *origin),
                  27: (b"\0", 3), 28: (bytes([alliance]), 3), 29: packed("f", .5 if clock is None else clock)}
        if other:
            del values[6], values[10]
            values[14] = tags(15, [(7, ref(8))])
    return [field(fn + "." + args[k][0], ms, 4, bits=bits, group=BASE + CACHE, checksum=args[k][1],
                  handle=2 if stop else 0, object_net_guid=40) for k, bits in values.items()]


def vector(x, y=0, z=0):
    return Window().put(20, 6).put(1, 1).put(x, 20).put(y, 20).put(z, 20).done()


def point(*, ms=500, direction=(65535, 32768, 32768), impact=250, origin=0, **options):
    rows = damage(ms=ms, packet=ms + 2, **{"EquippableUsed": 10, **options})
    checksums = {key: crc for key, crc in POINT_ARGS.values()}
    for row in rows:
        label = row["field_name"].partition(".")[2]
        row.update(field_name=POINT + "." + label, handle=1, compatible_checksum=checksums.get(label))
        if label == "DamageOrigin":
            raw, size = vector(origin * 100)
            row.update(raw_bits=raw, bit_count=size, value_str=None)
    more = [ref(20), (b"\1\0", 9), (b"\0", 1), packed("f", 1.), packed("3H", *direction),
            vector(impact), packed("3H", 1, 32768, 32768), vector(0)]
    additions = [field(POINT + "." + POINT_ARGS[h][0], ms, 14, bits=bits, checksum=POINT_ARGS[h][1],
                       group=DAMAGE + CACHE, handle=1, packet_id=ms + 2, object_net_guid=18)
                 for h, bits in enumerate(more, 27)]
    return [*rows[:-6], *additions, *rows[-6:]]


def button(code=0, pressed=True, seconds=.5):
    return Window().put(0, 4).put(pressed, 1).put(code, 4).raw(packed("f", seconds)[0]).done()


def calls(body=None, *, ms=500, packet=500, player=1, trailer=0):
    raw, size = body if body is not None else button()
    payload = bytes([size * 2]) + raw + bytes([trailer])
    return [field(CAPTURE + "." + key, ms, 4, group=CONTROLLER, packet_id=packet, bits=bits, checksum=crc)
            for key, bits, crc in [("PlayerID", packed("i", player), 2396673102),
                                   ("InputEventData", (payload, len(payload) * 8), 2690731358)]]


def gear(group, ms, value, **options):
    actor_id, component = {GUN: (10, None), INVENTORY: (8, 38), AMMO: (10, 36), MACHINE: (10, 32), STATE: (6, None)}[group]
    h, (name, crc) = (14, GROUPS[group][14]) if group == STATE else next(iter(GROUPS[group].items()))
    bits = packed("i", value) if group in (AMMO, STATE) else ref(value)
    row = field(name, ms, actor_id, value, group=group, handle=h, checksum=crc, object_net_guid=component, bits=bits)
    return {**row, **options}


def samples():
    return [dict(time_ms=t, packet_id=t, character_net_guid=who, timestamp=stamp, pos_x=x, pos_y=0., pos_z=-50.,
                 pitch=0., yaw=0., vel_x=0., vel_y=0., vel_z=0.) for t, stamp in ((495, 63), (506, 64), (2498, 320))
            for who, x in ((8, 0.), (14, 250.))]


def firing_export(root, *, fields=None, groups=GROUPS, weapon=GUN, state="FiringState", movement=None, extra=(),
                  actors=(), registry=(), **options):
    media = "FXC_PumpShotgun_Alternate_Shot" if weapon == BUCKY else "SampleFire"
    assets = [dict(net_guid=k, path=name, outer_net_guid=outer) for k, name, outer in (
        (32, "EquippableStateMachine", 10), (34, state, 10), (36, "MagazineAmmo", 10), (38, "InventoryComponent", 8),
        (40, "ReplayEffect", 4), (41, media + "_C", 43), (43, PUMP + media, None),
        (51, "WrappedNoiseEventData", 53), (53, "Default__FiringStateComponent", 55), (55, "/Script/ShooterGame", None),
        (57, "DmgType_PumpShotgun_C", 59), (59, PUMP + "DmgType_PumpShotgun", None))]
    people = [actor(10, weapon), actor(12, STATE), actor(14, PAWN), *actors]
    if fields is None:
        fields = [gear(STATE, 210, 1), gear(GUN, 240, 8), gear(INVENTORY, 245, 10), gear(AMMO, 300, 9),
                  *calls(), *command(), gear(MACHINE, 500, 34), gear(AMMO, 500, 8), *point(), *command(stop=True, ms=600)]
    return basic_export(root, actors=people, registry=[*assets, *VICTIM, *registry], groups=groups,
                        fields=[*pair(12, 14, 205), *fields, *extra], movement=samples() if movement is None else movement,
                        **options)
