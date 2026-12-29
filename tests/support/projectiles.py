"""Generate mixed raw predictions, measured movement and explicit command boundaries."""
from __future__ import annotations

import json

from .evidence import Window, actor, delta, export, field, packed
from .match import CACHE, declarations

PROJECTILE = ("/Game/Characters/Phoenix/S0/Ability_E/Production/"
              "Projectile_Phoenix_E_FlareCurve_Synced.Projectile_Phoenix_E_FlareCurve_Synced_C")
PRECALC = "/Script/ShooterGame.PrecalculatedProjectileMovementComponent"
PATH = "MulticastSetPath.NetworkedProjectilePath"
STOP = "MulticastStopProjectile"
DECL = {
    PRECALC + ":MulticastSetPath": {0: ("NetworkedProjectilePath", 2930105559), 1: ("Timestamp", 428236735),
                                   2: ("248", 3297288707), 3: ("Velocity", 3164680651)},
    PRECALC + CACHE: {0: ("MulticastSetPath", 2336552129)},
    PROJECTILE: {10: ("ReplicatedMovement", 2749104612)}, PROJECTILE + CACHE: {3: (STOP, 3372807587)},
}


def path(time=130, *, expansion="verified", end=0.25):
    rows, payload = [], []
    context = dict(group=PRECALC + CACHE, object_net_guid=210)
    for index, seconds in enumerate((0.0, end)):
        point = [(1, packed("f", seconds)), (2, packed("ddd", 2.0, 1.0 + index, -1.0)), (3, packed("ddd", 0., 4., 0.))]
        payload.append((index, point))
        for (handle, bits), name, value in zip(
                point, ("ElapsedSeconds", "Location", "Velocity"), (seconds, f"(2,{1 + index},-1)", "(0,4,0)"), strict=True):
            rows.append(field(f"{PATH}[{index}].{name}", time, 200, value, bits=bits, **context))
    if expansion == "absent":
        rows.clear()
    elif expansion == "invalid":
        rows[2]["raw_bits"] = packed("ddd", -0., 4., 0.)[0]
    return rows + [field(PATH, time, 200, bits=delta(*payload), checksum=2930105559, **context)]


def motion(t, *, wrong=False):
    pos = (5, t % 17, -4)
    speed = (3, 2, 0)
    bits = Window().put(0, 4)
    for i, seq in enumerate((pos, speed)):
        if i:
            bits.put(0, 3)
        bits.put(0x48, 7)
        for value in seq:
            bits.put(value, 8)
    projected = dict(linear_velocity=dict(zip("xyz", speed)), angular_velocity=None, location=dict(zip("xyz", pos)),
                     rotation=dict(pitch=0, yaw=0, roll=0), server_frame=None, server_physics_handle=None,
                     simulated_physics_sleep=False, rep_physics=False)
    if wrong:
        projected["linear_velocity"]["x"] = 4
    return field("ReplicatedMovement", t, 200, json.dumps(projected), bits=bits.done(),
                 handle=10, checksum=2749104612, group=PROJECTILE)


def projectile_export(root, *, expansion="verified", wrong=False, owner=200, bad_stop=False, end=0.25):
    rows = [motion(110), *path(expansion=expansion, end=end), motion(140, wrong=wrong), motion(160),
            field(STOP, 180, 200, group=PROJECTILE + CACHE, handle=3, bits=(b"\x01", 1) if bad_stop else (None, 0))]
    registry = [dict(net_guid=210, path="PrecalculatedProjectileMovement", outer_net_guid=owner)]
    return export(root, manifest=declarations(DECL), actors=[actor(200, PROJECTILE)], net_guids=registry, fields=rows)
