"""Measured flash duration checks. The input geometry is independent of recorded duration."""
from __future__ import annotations

import math
from typing import NamedTuple

from .blind_assets import DECOY, GUIDE
from .blind_cues import ACTIVE, BUILDS, BURST
from .export_scan import release_builds

EARLY = release_builds("11.06 11.07")
CAPS = {
    "Breach_Q": (2., 2.25, release_builds("11.06 11.07 11.09 11.11 12.00 12.01 12.02 12.03 12.05 "
                                        "12.07 12.08 12.09 13.01 13.02 13.04 13.05 13.11")),
    "Grenadier": (None, 2.25, release_builds("11.08 11.10 12.02 12.03 12.05 12.06 12.07 12.08 12.09 "
                                            "13.01 13.02 13.04 13.05 13.06 13.10 13.11 china-13.11")),
    "Nox": (2.25, 2., release_builds("11.07 11.09 12.01 12.04 12.08 13.01 13.02 13.04 13.05 13.10 13.11")),
    "Paprika_Q": (None, 1.5, release_builds("13.09 13.10 13.11 china-13.11")),
    "Phoenix_E": (1.5, 1.5, release_builds("11.07 11.08 11.09 11.10 11.11 12.00 12.01 12.02 12.03 12.04 12.05 "
                                         "12.08 12.09 13.01 13.02 13.04 13.05 13.06 13.08 13.10 13.11 china-13.11")),
    "Guide_E": (2.25, 2.25, ACTIVE),
    "Stealth_4": (3., 2., BUILDS[BURST]),
    "Stealth_Q": (1.75, 1.5, BUILDS[BURST]),
}
PROFILES = {"BlindConfig_" + key + "_Flash_C": v for key, v in CAPS.items()}


class Profile(NamedTuple):
    cap: float
    high_floor: bool = False
    flight_ms: int | None = None
    heading: float | None = None


def profile(name, build, *, age_ms=None, heading=None):
    early, recent, builds = PROFILES.get(name, (None, None, ()))
    cap = early if build in EARLY else recent
    if cap is None or build not in builds:
        return None
    if name == GUIDE.config[0]:
        if type(age_ms) is int and age_ms >= 0:
            return Profile(min(cap, 1 + age_ms / 600), flight_ms=age_ms)
        return None
    if name == DECOY.config[0]:
        if heading is not None and 0 <= heading < 360:
            return Profile(cap, True, heading=heading)
        return None
    return Profile(cap, name == "BlindConfig_Stealth_Q_Flash_C" and build in EARLY)


def _clamp(fraction):
    return min(1., max(0., fraction))


def _angles(dx, dy, dz, yaw, pitch):
    yaw, pitch = math.radians(yaw), math.radians(pitch)
    flat = dx * math.cos(yaw) + dy * math.sin(yaw)
    lateral = dy * math.cos(yaw) - dx * math.sin(yaw)
    forward = flat * math.cos(pitch) + dz * math.sin(pitch)
    vertical = dz * math.cos(pitch) - flat * math.sin(pitch)
    horizontal = math.atan2(abs(lateral), forward)
    elevation = math.atan2(abs(vertical), math.hypot(forward, lateral))
    return math.degrees(horizontal), math.degrees(elevation)


def _falloff(high, azimuth, elevation):
    a = _clamp((80 - azimuth) / 30)
    b = _clamp((75 - elevation) / 41)
    if high:
        if elevation > 34 and azimuth < 80:
            return None
        return .0675 + .72 * a * a + .2125 * a * a * a
    return min(.02 + .38 * a * a + .60 * a * a * a, .02 + .24 * b * b + .74 * b * b * b)


def view(model, location, height, before, after):
    if model is None or location is None or height is None or not before or not after:
        return None
    if not all(math.isfinite(v) for v in (*location, height, after["yaw"], after["pitch"])):
        return None
    x, y, z = (.65 * before[k] + .35 * after[k] for k in ("pos_x", "pos_y", "pos_z"))
    eye = x, y, z + height
    origin = (*location[:2], location[2] + (100 if model.heading is not None else 0))
    distance = math.dist(eye, origin)
    if not 0 < distance <= 1e9:
        return None
    dx, dy, dz = (a - b for a, b in zip(origin, eye, strict=True))
    h, v = _angles(dx, dy, dz, after["yaw"], after["pitch"])
    factor = _falloff(model.high_floor, h, v)
    if factor is None:
        return None
    scale = max(.1, (6500 - distance) / 5000)
    strength = _clamp(factor * scale)
    cone, gain = None, 1.
    if model.heading is not None:
        angle = math.radians(model.heading)
        cosine = -(math.cos(angle) * dx + math.sin(angle) * dy) / distance
        cone = math.degrees(math.acos(max(-1., min(1., cosine))))
        edge, full = (math.cos(math.radians(a)) for a in (30, 25.5))
        gain = _clamp((cosine - edge) / (full - edge)) ** 2
    return dict(eye_cm=eye, origin_cm=origin, distance_cm=distance, horizontal_degrees=h, vertical_degrees=v,
                view_factor=factor, range_factor=scale, cone_degrees=cone, cone_factor=gain, cap_s=model.cap,
                heading_degrees=model.heading, flight_ms=model.flight_ms, duration_s=model.cap * strength * gain,
                full_flight_s=2.25 * strength if model.flight_ms is not None else None,
                without_cone_s=model.cap * strength if cone is not None else None, facing_s=model.cap * _clamp(scale) * gain)
