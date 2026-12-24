"""Compare a smoke release with later placements, poses and movement.

First pair the actors without using a location. Only then compare the
location writes with every zone spawn of the observed class. A late
placement remains late even when it matches the earlier zone exactly.
"""
from __future__ import annotations

from collections import defaultdict
import math

from effect_casts import spawn_axis
from resource_history import ORDER, TIME
from smoke_fields import DOWN, STATE_MACHINE, UP, ZONES
from smoke_geometry import HZ, RANGE, STEP, charge, launch, target

ZONE_WINDOW = 5000


def _integral(states, begin, release):
    """Diagnostic clock estimate. Multiple charge changes can accumulate error."""
    if begin is None:
        return None
    seq = [s for s in states if begin <= ORDER(s) <= ORDER(release)]
    if len(seq) < 2 or ORDER(seq[0]) != begin or ORDER(seq[-1]) != ORDER(release):
        return None
    value, runs = .1, []
    for state, after in zip(seq, seq[1:]):
        start, end = state["seconds"], after["seconds"]
        if start is None or end is None or start > end:
            return None
        sign = {UP: 1, DOWN: -1}.get(state["state"])
        if sign:
            ticks = round((end-start) * HZ)
            value = min(1., max(.015, value + sign*ticks*STEP))
            runs.append(dict(start_row=ORDER(state), end_row=ORDER(after), signed_ticks=sign*ticks))
    return dict(estimated_charge=value, runs=runs)


def _sample(samples, row, origin, aim, velocity, shifted):
    candidates, current, previous = samples.pick(row, shifted=shifted)
    position = tuple(current["pos_"+k] for k in "xyz") if current else None
    fit = launch(row["class_path"], aim, velocity, current, previous) if velocity else None
    return dict(candidate_rows=candidates, sample=current, previous=previous, prediction=fit,
                distance_from_cast_cm=math.dist(position, origin) if origin and position else None)


class Aim:
    def __init__(self, machines, flights, casts, samples):
        self.machines, self.flights = machines, flights
        self.casts, self.samples = casts, samples
        self.states = defaultdict(list)
        for state in machines.states:
            if state["component"] == STATE_MACHINE:
                self.states[state["actor_net_guid"]].append(state)
        self.by_point = defaultdict(list)
        for a, zone in flights.zones.items():
            self.by_point[zone["class_path"], tuple(zone["spawn"])].append((a, TIME(zone)))

    def _trace(self, row, cast, zone):
        if not cast:
            return []
        path = ZONES[row["class_path"]]
        frames = []
        for write in self.casts.placements[cast["cast_index"]]:
            points = []
            for location in write["effect_locations"]:
                point = location["point"]
                rounded = tuple(map(spawn_axis, point))
                matches = self.by_point.get((path, rounded), ())
                at = [a for a, t in matches if 0 <= t-TIME(row) <= ZONE_WINDOW]
                later = [a for a, t in matches if ZONE_WINDOW < t-TIME(row) <= 2*ZONE_WINDOW]
                points.append(dict(row_ordinal=location["row_ordinal"], point=point, rounded=rounded,
                                   at_origin=point == write["cast_location"], zones=at, shifted_zones=later,
                                   matches_linked_zone=bool(zone and zone["actor_net_guid"] in at)))
            frames.append(dict(parent_row_ordinal=write["parent_row_ordinal"], time_ms=TIME(write),
                               after_release_ms=TIME(write)-TIME(row), after_open_ms=TIME(write)-TIME(zone) if zone else None,
                               points=points))
        return frames

    def compare(self, row):
        cast = self.casts.casts.get(row["cast_index"])
        origin = cast["values"]["cast_location"] if cast else None
        proj = self.flights.projectiles.get(row["projectile_net_guid"])
        velocity = proj and proj["first_velocity"]
        zone = self.flights.zones.get(row["zone_net_guid"])
        trace = self._trace(row, cast, zone)
        hits = [(frame, pt) for frame in trace for pt in frame["points"] if pt["matches_linked_zone"]]
        unique = len({tuple(p["point"]) for _, p in hits}) == 1
        point = hits[0][1]["point"] if unique else zone and zone["spawn"]
        aim = target(origin, point, row["pose"], from_spawn=not unique)
        a = row["actor_net_guid"]
        interval = _integral(self.states[a], row["equip_row_ordinal"], row)
        prior, same = None, []
        if aim:
            for q in self.machines.charges[a]:
                if ORDER(q) == row["charge_row_ordinal"]:
                    prior = charge(aim["grid"], q)
                if TIME(q) == TIME(row):
                    same.append(charge(aim["grid"], q))
            if interval:
                interval["error_cm"] = interval["estimated_charge"] * RANGE - aim["grid"]["distance_cm"]
        return dict(release_row=ORDER(row), cast_index=row["cast_index"], zone_net_guid=row["zone_net_guid"],
                    projectile_net_guid=row["projectile_net_guid"], placements=trace, origin=origin, target=aim,
                    first_match_parent=hits[0][0]["parent_row_ordinal"] if hits else None,
                    first_match_lag_ms=hits[0][0]["after_release_ms"] if hits else None,
                    final_point_matches=bool(trace and any(p["matches_linked_zone"] for p in trace[-1]["points"])),
                    prior_charge=prior, same_ms_charges=same, clock_estimate=interval,
                    observed=_sample(self.samples, row, origin, aim, velocity, False),
                    shifted=_sample(self.samples, row, origin, aim, velocity, True))
