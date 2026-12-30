"""Synthetic controller, projectile, indicator and placed-actor channels."""
from .effects import asset
from .evidence import actor, delta, field, packed, ref
from .match import CACHE, declarations
from .projectiles import STOP, motion

REPLAY = "/Script/ShooterGame.ReplayEffectComponent"
SPEED = "/Script/ShooterGame.FiniteSpeedMovementComponent"
INDICATOR = "/Game/Abilities/GrenadeExplodeIndicator.GrenadeExplodeIndicator_C"
EXPLODE = "MulticastTriggerExplodeIndicator"
SHOT = "ReplayPlayOneShotEffectAtLocation"
ARGS = {0: ("EffectContainer", 2464220081), 1: ("WaitOnReplicationActor", 320507500),
        10: ("ObjectValues", 2603685570), 11: ("58", 1012937640), 12: ("100", 2873024973),
        22: ("248", 598402184), 23: ("249", 2526428638), 24: ("AllianceFilter", 2270825073),
        25: ("StartMovementTime", 2613419017)}
REFERENCES = {11: ("Owner", 1022089157), 13: ("Instigator", 220456479)}
POINT = (9.04, -0.01, 10.02)
RICOCHET = (12., -2., 0.)


def cue(package_id, point, stamp, packet):
    parts = {0: ref(package_id), 1: ref(0), 10: delta((0, [(11, ref(150)), (12, ref(200))])),
             22: packed("3d", *point), 23: (b"\0", 3), 24: (b"\3", 3), 25: packed("f", .5)}
    return [field(SHOT + "." + ARGS[i][0], stamp, 2, group=REPLAY + CACHE, handle=1, bits=bits,
                  checksum=ARGS[i][1], packet_id=packet, object_net_guid=20) for i, bits in parts.items()]


def pointer(path, who, handle, target, stamp, packet):
    key, crc = REFERENCES[handle]
    return field(key, stamp, who, target, bits=ref(target), group=path, handle=handle, checksum=crc, packet_id=packet)


def indicator(stamp, packet, component, xyz):
    return field(EXPLODE + ".IndicatorLocation", stamp, 200, group=INDICATOR + CACHE, bits=packed("3d", *xyz),
                 checksum=2537364069, packet_id=packet, object_net_guid=component)


def count(stamp, packet, number):
    return field("NumCollisions", stamp, 200, number, group=SPEED, checksum=4158096383, handle=7,
                 bits=packed("I", number), packet_id=packet, object_net_guid=210)


def flight(variant="recon", *, bounce=False, child_packet=104, instigator=8, duplicate=False, owner=200):
    recon = variant == "recon"
    ability = "Hunter/S0/Ability_Q/" if recon else "Hunter/S0/Ability_4/"
    weapon = asset(ability + ("Ability_Hunter_Q_RevealBolt_Signature" if recon else "Ability_Hunter_4_BoltExplosive"))
    directory, suffix = (("AnimationUpdatePrototype/", "_PrototypeBalance") if variant == "prototype" else ("", ""))
    projectile = "Projectile_Hunter_Q_RevealBolt" if recon else "Projectile_Hunter_4_ExplosiveBolt"
    path = asset(ability + directory + projectile + suffix)
    placed = "GameObject_Hunter_Q_SonarBolt" if recon else "GameObject_Hunter_4_ExplosiveBolt_Explosion"
    destination = asset(ability + directory + placed + suffix)
    effect = "/Game/Characters/" + ability + ("FXC_Hunter_Q_SonarBolt" if recon else "FXC_Hunter_4_MolotovBolt_")
    groups = {path: {**REFERENCES, 10: ("ReplicatedMovement", 2749104612), 15: ("TrailPosition", 3110715024)},
              path + CACHE: {3: (STOP, 3372807587)}, destination: REFERENCES,
              REPLAY + CACHE: {1: (SHOT, 4190414042)}, REPLAY + ":" + SHOT: ARGS,
              "NetworkGameplayTagNodeIndex": {150: ("FXC.EffectContext", 0)},
              INDICATOR + CACHE: {0: (EXPLODE, 370073493)},
              INDICATOR + ":" + EXPLODE: {0: ("IndicatorLocation", 2537364069)},
              SPEED: {7: ("NumCollisions", 4158096383)}}
    registry = [(20, "ReplayEffect", 2), (210, "FiniteSpeedMovement", 200),
                (212, "GrenadeExplodeIndicator_Bounce", 200), (214, "GrenadeExplodeIndicator_Destroy", 200)]
    for guid, role in ((301, "Hit"), (305, "Ricochet")):
        package = effect + role
        registry.extend([(guid, package.rsplit("/", 1)[1] + "_C", guid + 2), (guid + 2, package, None)])
    actors = [actor(2, asset("_Core/BaseReplayController")), actor(4, weapon), actor(8, asset("Hunter/Hunter_PC")),
              actor(200, path, 900, packet_id=90)]
    rows = [pointer(path, 200, 11, 4, 900, 91), pointer(path, 200, 13, 8, 900, 91),
            field("TrailPosition", 900, 200, bits=packed("3d", 0, 0, 0), group=path,
                  handle=15, checksum=3110715024, packet_id=92)]
    if bounce:
        rows.extend([*cue(305, RICOCHET, 950, 94), indicator(950, 95, 212, (7, 8, 9)),
                     count(950, 96, 1), dict(motion(950), group_path=path, packet_id=97),
                     dict(rows[-1], time_ms=950, packet_id=98, raw_bits=packed("3d", *RICOCHET)[0])])
    rows.extend([*cue(301, POINT, 1000, 100), field(STOP, 1000, 200, group=path + CACHE, handle=3, packet_id=101),
                 indicator(1000, 102, 212, (11, 12, 13))])
    if recon:
        rows.append(count(1000, 103, 1 + int(bounce)))
    for child in ((300, 302) if duplicate else (300,)):
        actors.append(actor(child, destination, 1000, packet_id=child_packet, spawn_x=9., spawn_y=0., spawn_z=10.))
        rows.extend([pointer(destination, child, 13, instigator, 1000, child_packet),
                     pointer(destination, child, 11, owner, 1000, child_packet)])
    rows.append(indicator(1100, 110, 214, (11, 12, 13)))
    actors.append(actor(200, path, 1100, "close", packet_id=111))
    return dict(manifest=declarations(groups), actors=actors, fields=rows, net_guids=[
        dict(net_guid=guid, path=name, outer_net_guid=parent) for guid, name, parent in registry])
