"""Compare observed smoke launches and positions to empirical motion models.

All units are centimetres, seconds and degrees. A model never creates an
actor, changes a cast location, supplies a hit or decides a reference.
"""
from __future__ import annotations

from bisect import bisect_left
import math
import struct

from firing_motion import _angle, _forward
from resource_history import ORDER, TIME
from smoke_fields import MAGE, PROJECTILES, WRAITH
from wire_bits import WireError

HZ = 128
STEP = struct.unpack("<f", struct.pack("<f", .35))[0] / HZ
RANGE = 8000
BASES = (.1, .015, 1.)
BLEND = .275 * HZ
PRECISE_CM = .002
SPAWN_CM = .09


def height(rows, at):
    """Integrate only prior hold writes, including partial reversals.

    The initial model is standing. Once a hold window is damaged that
    assumption no longer describes a complete observed sequence.
    """
    stop = bisect_left(rows, ORDER(at), key=ORDER)
    ticks = 0.
    for j in range(stop):
        row = rows[j]
        after = rows[j+1] if j+1 < stop else at
        if (row["status"] != "decoded" or row["packet_id"] > after["packet_id"]
                or TIME(row) > TIME(after) or ORDER(row) >= ORDER(after)):
            return None
        elapsed = round((TIME(after) - TIME(row)) * HZ / 1000)
        ticks = min(BLEND, max(0., ticks + (elapsed if row["value"] else -elapsed)))
    return {"height_cm": 76 - 18 * ticks / BLEND, "hold_writes": stop, "pose_ticks": ticks,
            "last_hold_ordinal": ORDER(rows[stop-1]) if stop else None,
            "last_held": rows[stop-1]["value"] if stop else None}


def grid(distance):
    """Closest observed charge progression. Return the residual even on a miss."""
    if not math.isfinite(distance) or distance < 0 or distance > 1e9:
        raise WireError("smoke_distance")
    candidates = []
    for base in BASES:
        steps = round((distance / RANGE - base) / STEP)
        estimate = RANGE * (base + steps * STEP)
        candidates.append((abs(distance - estimate), base, steps, estimate))
    error, base, steps, estimate = min(candidates)
    return {"distance_cm": distance, "anchor": base, "steps": steps, "estimate_cm": estimate,
            "error_cm": error, "in_range": RANGE * min(BASES) <= estimate <= RANGE}


def charge(grid_point, write):
    if write is None or write["status"] != "decoded":
        return None
    offset = grid_point["distance_cm"] / RANGE - write["value"]
    n = round(offset / STEP)
    return {"row_ordinal": ORDER(write), "charge": write["value"], "step_difference": n,
            "difference_cm": offset * RANGE, "residual_cm": (offset - n * STEP) * RANGE}


def target(origin, point, pose, *, from_spawn=False):
    """Evaluate the same point from the blended eye and a flag-only control."""
    if origin is None or point is None or pose is None or tuple(origin) == tuple(point):
        return None
    x, y, z = origin
    eye = (x, y, z + pose["height_cm"])
    dist = math.dist(eye, point)
    if not dist:
        return None
    precision = SPAWN_CM if from_spawn else PRECISE_CM
    entry = grid(dist)
    alt = grid(math.dist((x, y, z + (58 if pose["last_held"] else 76)), point))
    return {"source": "zone_spawn" if from_spawn else "effect_location", "eye": eye, "point": point,
            "direction": tuple((v-u) / dist for u, v in zip(eye, point, strict=True)),
            "grid": entry, "flag_only_grid": alt, "tolerance_cm": precision,
            "matches": entry["in_range"] and entry["error_cm"] <= precision,
            "flag_only_matches": alt["in_range"] and alt["error_cm"] <= precision}


def inheritance(sample, previous):
    """Resolve speed along the movement yaw and across it.

    A ramp can change height while the recorded vertical speed stays zero.
    Compare adjacent positions only when their horizontal difference agrees
    with the velocity and the movement clock advances one tick.
    """
    vx, vy, vz = (sample["vel_" + k] for k in "xyz")
    yaw = math.radians(sample["yaw"])
    cx, sy = math.cos(yaw), math.sin(yaw)
    ahead, side = vx * cx + vy * sy, vy * cx - vx * sy
    adjacent = None
    if (not vz and previous and previous["character_net_guid"] == sample["character_net_guid"]
            and previous["timestamp"] + 1 == sample["timestamp"]
            and previous["packet_id"] < sample["packet_id"] and ORDER(previous) < ORDER(sample)
            and 0 < TIME(sample) - TIME(previous) <= 25):
        dx, dy, dz = (HZ * (sample["pos_" + k] - previous["pos_" + k]) for k in "xyz")
        if math.hypot(dx - vx, dy - vy) <= 2.:
            vz = dz
            adjacent = ORDER(previous)
    return {"forward": ahead, "side": side, "vertical": vz, "height_sample_ordinal": adjacent,
            "adjustment": (cx * ahead - sy * side * .1, sy * ahead + cx * side * .1,
                           vz * (.75 if vz > 0 else .375))}


def launch(item, aim, velocity, sample, previous):
    if item not in (WRAITH, MAGE) or aim is None or sample is None or not any(velocity):
        return None
    direction = aim["direction"]
    m = inheritance(sample, previous)
    base = tuple(6400 * d + v for d, v in zip(direction, m["adjustment"], strict=True))
    norm = math.hypot(*base)
    if not norm or not math.isfinite(norm):
        return None
    predicted = tuple(v * 3200 / norm for v in base) if item == WRAITH else base
    view = _forward(sample["pitch"], sample["yaw"])
    return {**m, "sample_ordinal": ORDER(sample), "predicted_velocity": predicted,
            "velocity_error_cm_s": math.dist(velocity, predicted), "angle_deg": _angle(velocity, predicted),
            "unadjusted_angle_deg": _angle(velocity, direction), "view_to_target_deg": _angle(view, direction)}


def flight(path, ms):
    """Distance travelled from the projectile spawn before the stop marker."""
    if ms < 0:
        raise WireError("smoke_flight")
    t = ms / 1000
    if path == PROJECTILES[MAGE]:
        return 6400 * t, 6400.
    if path != PROJECTILES[WRAITH]:
        raise WireError("smoke_flight")
    # Cubic speed fit over the observed transition. Integrate each piece
    # and add a half-tick correction for stepping with the changed speed.
    u = min(1., max(0., (t - .5) / .9))
    speed = 3200 * (1 + 1.758 * u**2 - .758 * u**3)
    path_cm = (3200 * t + 3200 * .9 * (1.758 * u**3 / 3 - .758 * u**4 / 4)
               + 3200 * max(0., t - 1.4) + (speed - 3200) / (2 * HZ))
    return path_cm, speed


def descent(ms):
    """Observed drop before replication ends. No floor or landing inference."""
    t = ms / 1000
    u = min(1.25, max(0., t - .25))
    return 120 * u**3 - 40 * u**4 + 250 * max(0., t - 1.5)
