"""Compare firing vectors to point damage without using the impact for selection.

Join on tick, shooter, weapon, and player state. Test the origin and the
direction on their separate wire grids. For each matching vector intersect
the forward ray with the whole-unit impact cell. Several invocations may
share a vector. No candidate is consumed or picked by nearest angle.
"""
from __future__ import annotations

from collections import defaultdict
import math

PUMP = "/Game/Equippables/Guns/Shotguns/PumpShotgun/"
DAMAGE = "DmgType_PumpShotgun"
AIR_DISTANCE = 750.


def _nearest(x):
    """Round ties away from zero, including half a hundredth on the origin grid."""
    fraction, whole = math.modf(abs(x))
    n = int(whole) + (fraction >= .5)
    return -n if x < 0 else n


def _agrees(vector, decoded, scale):
    # A transmitted component is an integer divided by scale. Multiply it
    # back and round to remove the error of representing that quotient.
    return len(vector) == len(decoded) == 3 and all(
        abs(x) <= 1 << 31 and abs(y) <= 1 << 31 and _nearest(x * scale) == round(y * scale)
        for x, y in zip(vector, decoded))


def interval(origin, vector, point, *, quantized=False):
    """Closed forward distance interval consistent with all three coordinates.

    The impact is rounded to one unit. A decoded damage origin also carries
    half a hundredth of uncertainty, and each normalized direction component
    half of 1/32767. At distance t, this widens each side by t times that
    amount. The original f64 shot ray needs neither extra allowance.
    """
    if not (len(origin) == len(vector) == len(point) == 3
            and all(map(math.isfinite, (*origin, *vector, *point)))):
        return None
    half, error = (.505, .5 / 32767) if quantized else (.5, 0.)
    lo, hi = 0., math.inf
    for start, direction, target in zip(origin, vector, point):
        delta = target - start
        # (direction - error) t <= delta + half
        # (-direction - error) t <= -delta + half
        for coeff, bound in ((direction - error, delta + half), (-direction - error, half - delta)):
            if coeff > 0:
                hi = min(hi, bound / coeff)
            elif coeff < 0:
                lo = max(lo, bound / coeff)
            elif bound < 0:
                return None
    # A zero direction has no finite upper bound and cannot identify a ray.
    if lo <= hi and math.isfinite(hi):
        return [lo, hi]
    return None


def _airburst(shot, data, registry):
    firing = shot["firing"]
    # The validated container package and class can name a cosmetic variant.
    # The firing state still belongs to the same weapon class.
    effect = shot["container_path"]
    if (firing["state_path"] != "FiringStateAirBurst" or firing["projectile_count"] != 1
            or firing["weapon_class"] != PUMP + "PumpShotgun.PumpShotgun_C"
            or not effect.startswith("FXC_PumpShotgun_") or "Alternate_" not in effect
            or not shot["container_package"].startswith(PUMP)):
        return None
    # The transmitted vector is for the launch. Do not give a subsequent
    # pellet an invented index or claim that its direction was transmitted here.
    vector, = firing["attack_vectors"]
    split = [x + AIR_DISTANCE * v for x, v in zip(shot["position"], vector)]
    ref = data["DamageType"]
    name, outer = registry.get(ref, (None, None))
    valid = (ref & 1 and name == DAMAGE + "_C" and outer and outer & 1
             and registry.get(outer) == (PUMP + DAMAGE, None))
    return {"distance_cm": AIR_DISTANCE, "origin_agrees": _agrees(split, data["DamageOrigin"], 100),
            "damage_type_agrees": bool(valid)}


def _direct(shot, data):
    return (_agrees(shot["position"], data["DamageOrigin"], 100)
            and any(_agrees(v, data["DamageDirection"], 32767) for v in shot["firing"]["attack_vectors"]))


def _control(shots, data):
    return {"count": len(shots), "direct_matches": [p["first_row_ordinal"] for p in shots if _direct(p, data)]}


def _candidate(shot, hit, registry):
    data = hit["parameters"]
    origin, point = shot["position"], data["DamageImpactLocation"]
    same = _agrees(origin, data["DamageOrigin"], 100)
    directions, crossings = [], []
    for i, v in enumerate(shot["firing"]["attack_vectors"], 1):
        if _agrees(v, data["DamageDirection"], 32767):
            directions.append(i)
        if same and (span := interval(origin, v, point)) is not None:
            crossings.append({"index": i, "distance_cm": span})
    return {"shot_row_ordinal": shot["first_row_ordinal"],
            "damage_before_play": hit["last_row_ordinal"] < shot["first_row_ordinal"],
            "origin_agrees": same, "direction_indices": directions, "impact_intersections": crossings,
            "airburst": _airburst(shot, data, registry)}


class Trajectories:
    """Index decoded firing plays and retain both directions of the comparison."""

    def __init__(self, shots, registry):
        self.registry = registry
        self.by_time, self.by_source = defaultdict(list), defaultdict(list)
        self.direct, self.air, self.candidates = (defaultdict(list) for _ in range(3))
        for shot in shots:
            f, t = shot["firing"], shot["time_ms"]
            self.by_time[t].append(shot)
            self.by_source[t, f["character_net_guid"], f["weapon_net_guid"], f["player_state_net_guid"]].append(shot)

    def point(self, hit):
        data, t, ordinal = hit["parameters"], hit["time_ms"], hit["first_row_ordinal"]
        source = data["EventInstigatorPawn"], data["EquippableUsed"], data["DamagerPlayerState"]
        here = self.by_source.get((t, *source), ())
        later = self.by_source.get((t + 2000, *source), ())
        others = [p for p in self.by_time.get(t, ()) if p["firing"]["character_net_guid"] != source[0]]
        candidates = [_candidate(p, hit, self.registry) for p in here]
        direct = sum(len(c["direction_indices"]) for c in candidates if c["origin_agrees"])
        bursts = sum(1 for c in candidates if c["airburst"] and c["airburst"]["origin_agrees"])
        for candidate in candidates:
            i = candidate["shot_row_ordinal"]
            self.candidates[i].append(ordinal)
            if candidate["origin_agrees"]:
                for index in candidate["direction_indices"]:
                    self.direct[i, index].append({"damage_row_ordinal": ordinal, "unique": direct == 1})
            if (air := candidate["airburst"]) and air["origin_agrees"]:
                self.air[i].append({"damage_row_ordinal": ordinal, "unique": bursts == 1})
        # A verified corner of the fixed-point grid has magnitude near
        # sqrt(3), even when all three components are positive.
        saturated = all(x in (1., -32768 / 32767) for x in data["DamageDirection"])
        distance = None if saturated else interval(data["DamageOrigin"], data["DamageDirection"],
                                                   data["DamageImpactLocation"], quantized=True)
        return {"damage_row_ordinal": ordinal, "time_ms": t, "candidates": candidates,
                "direct_count": direct, "airburst_count": bursts,
                "zero_direction": not any(data["DamageDirection"]),
                "saturated_direction": saturated, "damage_distance_cm": distance,
                "plus_2s": _control(later, data), "other_shooter": _control(others, data)}

    def shot(self, shot):
        i = shot["first_row_ordinal"]
        return {"candidate_damage_row_ordinals": self.candidates.get(i, []),
                "airburst": self.air.get(i, []),
                "projectiles": [{"index": j, "direct": self.direct.get((i, j), [])}
                                for j in range(1, shot["firing"]["projectile_count"] + 1)]}
