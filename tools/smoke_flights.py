"""Trace projectile and zone lifetimes independently of the cast target."""
from __future__ import annotations

from collections import defaultdict
import math

from effect_casts import xyz
from resource_history import ORDER, TIME
from smoke_fields import DISMISS, ITEMS, MAGE, MOTION, PROJECTILES, SHIELD, STOP, ZONES
from smoke_geometry import descent, flight
from smoke_links import SHIFT, _one, _ordered, _ordinal

OPEN_DELAY = 1000
OPEN_TOLERANCE = 50


def _reference(records, opened):
    row = _one(records)
    if (row and row["status"] == "decoded" and row["packet_id"] == opened["packet_id"]
            and TIME(row) == TIME(opened)):
        return row["value"]
    return None


def _track(opened, closed, spawn, fields):
    a, path = opened["actor_net_guid"], opened["class_path"]
    projectile = path in PROJECTILES.values()
    samples = fields[MOTION]
    owner = _reference(fields["Owner"], opened)
    pawn = _reference(fields["Instigator"], opened)
    stop = _one(fields[STOP])
    first = samples[0] if samples else None
    final = samples[-1] if samples else None
    at_launch = first and first["packet_id"] == opened["packet_id"] and TIME(first) == TIME(opened)
    return dict(actor_net_guid=a, class_path=path, open_row_ordinal=ORDER(opened), time_ms=TIME(opened),
                packet_id=opened["packet_id"], spawn=spawn, close_row_ordinal=_ordinal(closed),
                close_ms=closed and TIME(closed), owner_net_guid=owner, instigator_net_guid=pawn,
                owner_rows=list(map(ORDER, fields["Owner"])), instigator_rows=list(map(ORDER, fields["Instigator"])),
                stop_rows=list(map(ORDER, fields[STOP])), stop_ms=stop and TIME(stop),
                shield_rows=list(map(ORDER, fields[SHIELD])), dismiss_rows=list(map(ORDER, fields[DISMISS])),
                first_motion_row=_ordinal(first), last_motion_row=_ordinal(final), samples=len(samples),
                first_velocity=xyz(first["value"]["linear_velocity"]) if projectile and at_launch else None,
                last_motion_minus_stop_ms=TIME(final)-TIME(stop) if final and stop else None)


def _candidates(proj, zones, shift):
    if proj["stop_ms"] is None or not proj["instigator_net_guid"]:
        return []
    t = proj["stop_ms"] + OPEN_DELAY + shift
    path = ZONES[ITEMS[proj["class_path"]]]
    return [a for a, z in zones.items() if z["class_path"] == path
            and z["instigator_net_guid"] == proj["instigator_net_guid"] and abs(TIME(z)-t) <= OPEN_TOLERANCE]


def _owner_matches(proj, zone):
    owner = zone["owner_net_guid"]
    return owner == proj["actor_net_guid"] or owner == 0 and zone["class_path"] == ZONES[MAGE]


class Flights:
    def __init__(self, actors, spawns, observations):
        self.fields = defaultdict(lambda: defaultdict(list))
        self.projectiles, self.zones = {}, {}
        for row in observations:
            a, f = row["actor_net_guid"], row["field_name"]
            _ordered(self.fields[a][f], row)
        for a, spawn in spawns.items():
            opened = actors.opens[a]
            record = _track(opened, actors.closes.get(a), spawn, self.fields[a])
            group = self.projectiles if record["class_path"] in PROJECTILES.values() else self.zones
            group[a] = record
        self._pair()

    def _pair(self):
        reverse = defaultdict(list)
        for a, p in self.projectiles.items():
            candidates = _candidates(p, self.zones, 0)
            feasible = [z for z in candidates if _owner_matches(p, self.zones[z])]
            p.update(timed_zones=candidates, shifted_timed_zones=_candidates(p, self.zones, SHIFT),
                     candidate_zones=feasible, zone_net_guid=None)
            for z in feasible:
                reverse[z].append(a)
        for a, z in self.zones.items():
            p = _one(reverse[a])
            if p is not None and len(self.projectiles[p]["candidate_zones"]) != 1:
                p = None
            if p is not None:
                self.projectiles[p]["zone_net_guid"] = a
            z.update(candidate_projectiles=reverse[a], projectile_net_guid=p,
                     pairing=("explicit_owner" if z["owner_net_guid"] else "null_owner_timing") if p else None,
                     open_minus_stop_ms=TIME(z)-self.projectiles[p]["stop_ms"] if p else None)

    def launches(self, releases):
        """A projectile can open before the item state in the same millisecond."""
        by_class, reverse = defaultdict(list), defaultdict(list)
        for a, p in self.projectiles.items():
            by_class[p["class_path"], TIME(p)].append(a)
        seen = []
        for r in releases:
            path = PROJECTILES[r["class_path"]]
            item, who = r["actor_net_guid"], r["character_net_guid"]
            near = by_class[path, TIME(r)]
            eligible = [a for a in near if who and self.projectiles[a]["owner_net_guid"] == item
                        and self.projectiles[a]["instigator_net_guid"] == who]
            for a in eligible:
                reverse[a].append(ORDER(r))
            seen.append((r, near, eligible))
        for a, p in self.projectiles.items():
            p["release_rows"] = reverse[a]
        for r, near, eligible in seen:
            a = _one(eligible)
            if a is not None and len(reverse[a]) != 1:
                a = None
            yield dict(r, concurrent_projectiles=near, candidate_projectiles=eligible,
                       projectile_net_guid=a, zone_net_guid=self.projectiles[a]["zone_net_guid"] if a else None)

    def paths(self):
        """Measure every sample, keeping the stop frame outside the flight fit."""
        for group in (self.projectiles, self.zones):
            for a, record in group.items():
                for row in self.fields[a][MOTION]:
                    yield _measure(row, record)

    def shields(self, reactivations):
        for a, z in self.zones.items():
            if z["class_path"] != ZONES[MAGE]:
                continue
            p = self.projectiles.get(z["projectile_net_guid"])
            states = reactivations.get(p["owner_net_guid"], ()) if p else ()
            end = z["close_ms"]
            relevant = [s for s in states if s["character_net_guid"] == z["instigator_net_guid"]
                        and TIME(p) <= TIME(s) and (end is None or TIME(s) <= end)]
            shield = _one(self.fields[a][SHIELD])
            dismiss = _one(self.fields[a][DISMISS])
            yield dict(zone_net_guid=a, projectile_net_guid=z["projectile_net_guid"],
                       shield_row=_ordinal(shield), dismiss_row=_ordinal(dismiss),
                       close_minus_dismiss_ms=end-TIME(dismiss) if dismiss and end is not None else None,
                       reactivations=[_delay(s, z, shield) for s in relevant])


def _delay(state, zone, shield):
    base = max(TIME(state), TIME(zone))
    return dict(state_row=ORDER(state), before_open=TIME(state) < TIME(zone),
                shield_delay_ms=TIME(shield)-base if shield else None,
                shifted_delay_ms=TIME(shield)-max(TIME(state)+SHIFT, TIME(zone)) if shield else None)


def _measure(row, track):
    t, pos = TIME(row), xyz(row["value"]["location"])
    age, spawn = t - TIME(track), track["spawn"]
    record = dict(actor_net_guid=row["actor_net_guid"], motion_row_ordinal=ORDER(row), age_ms=age)
    if track["class_path"] in ZONES.values():
        drop = spawn[2] - pos[2]
        return dict(record, drop_cm=drop, model_error_cm=drop-descent(age),
                    constant_error_cm=drop-.25*max(age-250, 0), horizontal_cm=math.dist(spawn[:2], pos[:2]))
    speed = math.hypot(*xyz(row["value"]["linear_velocity"]))
    distance = math.dist(pos, spawn)
    before = t < track["stop_ms"] if track["stop_ms"] is not None else None
    fit = None
    if before:
        path, v = flight(track["class_path"], age)
        fit = dict(distance_error_cm=distance-path, speed_error_cm_s=speed-v,
                   slow_error_cm=distance-3.2*age, fast_error_cm=distance-6.4*age)
    return dict(record, speed_cm_s=speed, distance_cm=distance, before_stop=before, fit=fit)
