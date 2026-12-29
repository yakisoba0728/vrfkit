"""Keep every shot candidate and test its wire quantization and forward impact interval."""
from __future__ import annotations

from collections import defaultdict
import math

from .equippable_table import GUNS

PUMP = GUNS + "Shotguns/PumpShotgun/"
DAMAGE = "DmgType_PumpShotgun"
AIR_DISTANCE = 750.


def _same(actual, measured, units):
    def rounded(value):
        part, integer = math.modf(abs(value))
        magnitude = int(integer) + (part >= .5)
        return -magnitude if value < 0 else magnitude

    return len(actual) == len(measured) == 3 and all(
        max(abs(a), abs(b)) <= 2**31 and rounded(a * units) == round(b * units)
        for a, b in zip(actual, measured, strict=True))


def interval(origin, direction, target, *, quantized=False):
    """Intersect the positive ray with all three closed impact-cell slabs.

    Quantized damage coordinates add 0.005 units to the origin uncertainty
    and 0.5/32767 units per unit of distance to the direction uncertainty.
    """
    if (not len(origin) == len(direction) == len(target) == 3
            or not all(map(math.isfinite, (*origin, *direction, *target)))):
        return None
    margin, slope = (.505, .5 / 32767) if quantized else (.5, 0.)
    start, end = 0., math.inf
    for x, v, y in zip(origin, direction, target, strict=True):
        delta = y - x
        for sign in (1, -1):
            rate, bound = sign * v - slope, margin + sign * delta
            if rate < 0:
                start = max(start, bound / rate)
            elif rate > 0:
                end = min(end, bound / rate)
            elif bound < 0:
                return None
    return [start, end] if start <= end and math.isfinite(end) else None


def _split(shot, data, registry):
    f, label = shot["firing"], shot["container_path"]
    if (f["state_path"] != "FiringStateAirBurst" or f["projectile_count"] != 1
            or f["weapon_class"] != PUMP + "PumpShotgun.PumpShotgun_C" or not label.startswith("FXC_PumpShotgun_")
            or "Alternate_" not in label or not shot["container_package"].startswith(PUMP)):
        return None
    firing_ray, = f["attack_vectors"]
    point = [x + AIR_DISTANCE * v for x, v in zip(shot["position"], firing_ray, strict=True)]
    damage = data["DamageType"]
    name, package = registry.get(damage, (None, None))
    matches = bool(damage & 1 and name == DAMAGE + "_C" and package and package & 1
                   and registry.get(package) == (PUMP + DAMAGE, None))
    return dict(distance_cm=AIR_DISTANCE, origin_agrees=_same(point, data["DamageOrigin"], 100), damage_type_agrees=matches)


def _control(shots, data):
    matches = [shot["first_row_ordinal"] for shot in shots if _same(shot["position"], data["DamageOrigin"], 100)
               and any(_same(ray, data["DamageDirection"], 32767) for ray in shot["firing"]["attack_vectors"])]
    return dict(count=len(shots), direct_matches=matches)


def _candidate(shot, hit, registry):
    data = hit["parameters"]
    same = _same(shot["position"], data["DamageOrigin"], 100)
    matches, intersections = [], []
    for index, ray in enumerate(shot["firing"]["attack_vectors"], 1):
        if _same(ray, data["DamageDirection"], 32767):
            matches.append(index)
        if same and (span := interval(shot["position"], ray, data["DamageImpactLocation"])) is not None:
            intersections.append(dict(index=index, distance_cm=span))
    return dict(shot_row_ordinal=shot["first_row_ordinal"], damage_before_play=hit["last_row_ordinal"] < shot["first_row_ordinal"],
                origin_agrees=same, direction_indices=matches, impact_intersections=intersections,
                airburst=_split(shot, data, registry))


class Trajectories:
    def __init__(self, shots, registry):
        self.registry = registry
        self.ticks, self.sources = defaultdict(list), defaultdict(list)
        self.candidates, self.direct, self.bursts = (defaultdict(list) for _ in range(3))
        for shot in shots:
            now, data = shot["time_ms"], shot["firing"]
            key = data["character_net_guid"], data["weapon_net_guid"], data["player_state_net_guid"]
            self.sources[now, key].append(shot)
            self.ticks[now].append(shot)

    def point(self, hit):
        data, now, row = hit["parameters"], hit["time_ms"], hit["first_row_ordinal"]
        key = data["EventInstigatorPawn"], data["EquippableUsed"], data["DamagerPlayerState"]
        matches = [_candidate(s, hit, self.registry) for s in self.sources.get((now, key), ())]
        direct = sum(len(m["direction_indices"]) for m in matches if m["origin_agrees"])
        air = sum(1 for m in matches if m["airburst"] and m["airburst"]["origin_agrees"])
        for match in matches:
            ordinal = match["shot_row_ordinal"]
            self.candidates[ordinal].append(row)
            if match["origin_agrees"]:
                for index in match["direction_indices"]:
                    self.direct[ordinal, index].append(dict(damage_row_ordinal=row, unique=direct == 1))
            if match["airburst"] and match["airburst"]["origin_agrees"]:
                self.bursts[ordinal].append(dict(damage_row_ordinal=row, unique=air == 1))
        others = [s for s in self.ticks.get(now, ()) if s["firing"]["character_net_guid"] != key[0]]
        direction = data["DamageDirection"]
        saturated = all(value in (1., -32768 / 32767) for value in direction)
        span = None if saturated else interval(data["DamageOrigin"], direction, data["DamageImpactLocation"], quantized=True)
        return dict(damage_row_ordinal=row, time_ms=now, candidates=matches, direct_count=direct, airburst_count=air,
                    zero_direction=not any(direction), saturated_direction=saturated, damage_distance_cm=span,
                    plus_2s=_control(self.sources.get((now + 2000, key), ()), data), other_shooter=_control(others, data))

    def shot(self, shot):
        row = shot["first_row_ordinal"]
        indices = range(1, 1 + shot["firing"]["projectile_count"])
        return dict(candidate_damage_row_ordinals=self.candidates.get(row, []), airburst=self.bursts.get(row, []),
                    projectiles=[dict(index=i, direct=self.direct.get((row, i), [])) for i in indices])
