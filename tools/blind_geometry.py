"""Empirical duration checks for independently identified direct targets.

The calculation has no observed duration input. It neither predicts a hit
nor creates a blind. Angles are in degrees, positions in centimetres.
"""
from __future__ import annotations

from dataclasses import dataclass
import math

from blind_assets import DECOY, GUIDE
from blind_cues import BURST_BUILDS, HAWK_BUILDS
from continuous_effects import PREFIX

EARLY = {PREFIX+"11.06", PREFIX+"11.07"}
STEALTH = "BlindConfig_Stealth_Q_Flash_C"


def _releases(s):
    return {PREFIX+v for v in s.split()}


# Direct recipients with a measured cast of this configuration. The
# 11.06/07 profile is separate even on assets with an unchanged cap.
PROFILES = {
    "BlindConfig_Breach_Q_Flash_C": (2., 2.25, _releases(
        "11.06 11.07 11.09 11.11 12.00 12.01 12.02 12.03 12.05 12.07 12.08 12.09 13.01 13.02 13.04 13.05 13.11")),
    "BlindConfig_Grenadier_Flash_C": (None, 2.25, _releases(
        "11.08 11.10 12.02 12.03 12.05 12.06 12.07 12.08 12.09 13.01 13.02 13.04 13.05 13.06 13.10 13.11 china-13.11")),
    "BlindConfig_Nox_Flash_C": (2.25, 2., _releases(
        "11.07 11.09 12.01 12.04 12.08 13.01 13.02 13.04 13.05 13.10 13.11")),
    "BlindConfig_Paprika_Q_Flash_C": (None, 1.5, _releases("13.09 13.10 13.11 china-13.11")),
    "BlindConfig_Phoenix_E_Flash_C": (1.5, 1.5, _releases(
        "11.07 11.08 11.09 11.10 11.11 12.00 12.01 12.02 12.03 12.04 12.05 "
        "12.08 12.09 13.01 13.02 13.04 13.05 13.06 13.08 13.10 13.11 china-13.11")),
    GUIDE.config[0]: (2.25, 2.25, HAWK_BUILDS),
    DECOY.config[0]: (3., 2., BURST_BUILDS),
    STEALTH: (1.75, 1.5, _releases(
        "11.06 11.07 12.00 12.02 12.03 12.04 12.09 13.01 13.02 13.04 13.05 13.06 13.10 13.11 china-13.11")),
}


@dataclass(frozen=True)
class Profile:
    cap: float
    high_floor: bool
    flight_ms: int | None
    heading: float | None


def profile(name, build, *, age_ms=None, heading=None):
    early, later, releases = PROFILES.get(name, (None, None, ()))
    cap = early if build in EARLY else later
    if build not in releases or cap is None:
        return None
    if name == GUIDE.config[0]:
        if type(age_ms) is not int or age_ms < 0:
            return None
        return Profile(min(cap, 1 + age_ms / 600), False, age_ms, None)
    if name == DECOY.config[0]:
        if heading is None or not 0 <= heading < 360:
            return None
        return Profile(cap, True, None, heading)
    return Profile(cap, name == STEALTH and build in EARLY, None, None)


def _clip(t):
    return max(0., min(1., t))


def _angles(x, y, z, yaw, pitch):
    a, b = math.radians(yaw), math.radians(pitch)
    front = x*math.cos(a) + y*math.sin(a)
    right = y*math.cos(a) - x*math.sin(a)
    forward = front*math.cos(b) + z*math.sin(b)
    up = z*math.cos(b) - front*math.sin(b)
    return (math.degrees(math.atan2(abs(right), forward)),
            math.degrees(math.atan2(abs(up), math.hypot(forward, right))))


def _factor(high_floor, h, v):
    x, y = _clip((80-h)/30), _clip((75-v)/41)
    if high_floor:
        # Too few observations for an independent vertical transition.
        if v > 34 and h < 80:
            return None
        return .0675 + .72*x*x + .2125*x*x*x
    return min(.02 + .38*x*x + .60*x*x*x, .02 + .24*y*y + .74*y*y*y)


def _cone(heading, x, y, distance):
    # The orientation belongs to the emitter. Reverse the sightline.
    a = math.radians(heading)
    dot = -(math.cos(a)*x + math.sin(a)*y) / distance
    outer, inner = math.cos(math.radians(30)), math.cos(math.radians(25.5))
    return math.degrees(math.acos(max(-1., min(1., dot)))), _clip((dot-outer)/(inner-outer))**2


def view(model, location, height, previous, current):
    if model is None or location is None or height is None or not current or not previous:
        return None
    yaw, pitch = current["yaw"], current["pitch"]
    if not all(map(math.isfinite, (yaw, pitch, height, *location))):
        return None

    def blend(k):
        return .65 * previous[k] + .35 * current[k]

    eye = (blend("pos_x"), blend("pos_y"), blend("pos_z") + height)
    origin = (location[0], location[1], location[2] + (100 if model.heading is not None else 0))
    distance = math.dist(eye, origin)
    if not 0 < distance <= 1e9:
        return None
    x, y, z = (b-a for a, b in zip(eye, origin, strict=True))
    h, v = _angles(x, y, z, yaw, pitch)
    factor = _factor(model.high_floor, h, v)
    if factor is None:
        return None
    scale = max(.1, (6500-distance) / 5000)
    effective = _clip(factor * scale)
    cone, gain = (None, 1.) if model.heading is None else _cone(model.heading, x, y, distance)
    return dict(eye_cm=eye, origin_cm=origin, distance_cm=distance, horizontal_degrees=h, vertical_degrees=v,
                view_factor=factor, range_factor=scale, cone_degrees=cone, cone_factor=gain, cap_s=model.cap,
                flight_ms=model.flight_ms, heading_degrees=model.heading, duration_s=model.cap * effective * gain,
                without_cone_s=model.cap * effective if cone is not None else None,
                full_flight_s=2.25 * effective if model.flight_ms is not None else None,
                facing_s=model.cap * _clip(scale) * gain)
