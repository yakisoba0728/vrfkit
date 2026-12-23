"""Compare damage invocations to both players' replicated combat reports.

Match by tick and direction. Within that key keep a second comparison by
damage type and region. Several pellet hits can feed a single update. No
comparison selects a single hit or filters candidates by amount.
"""
from __future__ import annotations

from collections import defaultdict
import math
import struct


def _amount(data, batch, field):
    # Replay each addition to the prior f32. The exact difference of two
    # f32 counters need not equal the sum of the increments in f64.
    if not batch or len(data) != 1 or data[0]["basis"] not in ("first", "prior"):
        return None
    value = data[0]["previous_damage"] if data[0]["basis"] == "prior" else 0.
    try:
        for call in batch:
            value, = struct.unpack("<f", struct.pack("<f", value + call["parameters"][field]))
    except OverflowError:
        return False
    return math.isfinite(value) and data[0]["damage"] == value


def _sum(data, key):
    if not data or any(x[key] is None for x in data):
        return None
    return sum(x[key] for x in data)


def _compare(series, later, batch, death, wall):
    data = [item for _, item in series]
    hits, damage = _sum(data, "hit_change"), _sum(data, "damage_change")
    killed = any(q["kill_change"] for q in data) if data else None
    checked = None
    if (batch and len(data) == 1 and data[0].get("wall_after") is not None
            and (data[0]["wall_before"] is not None or data[0]["basis"] == "first")):
        checked = data[0]["wall_after"] == (bool(data[0]["wall_before"]) or wall)
    return {"report_row_ordinals": [i for i, _ in series], "plus_2s_report_row_ordinals": [i for i, _ in later],
            "hit_change": hits, "damage_change": damage, "kill_change": killed,
            "hit_count_agrees": hits == len(batch) if hits is not None and batch else None,
            "dealt_agrees": _amount(data, batch, "DamageDealt"), "taken_agrees": _amount(data, batch, "DamageTaken"),
            "kill_agrees": killed == death if data and batch else None, "wall_agrees": checked}


def _active(change):
    return change and (change["hit_change"] or change["damage_change"] or change["kill_change"])


class Reports:
    def __init__(self):
        self.buckets = {}
        self.support = defaultdict(list)

    def _add(self, key, side, ordinal, item):
        if _active(item):
            self.buckets.setdefault(key, {"dealt": [], "received": []})[side].append((ordinal, item))

    def add(self, record):
        source = record["reporter"]
        if not source:
            return
        time, ordinal = record["time_ms"], record["parent_row_ordinal"]
        owner = source["player_state_net_guid"]
        for view in record["views"]:
            for entity in view["interactions"]:
                if not entity["participant"]:
                    continue
                peer = entity["participant"]["player_state_net_guid"]
                assist = entity["assist"]
                if assist and assist["type"] and assist["killer_player_state_net_guid"] and assist["adjacent_writes"]:
                    key = time, owner, peer, assist["killer_player_state_net_guid"]
                    self.support[key].append({"parent_row_ordinal": ordinal, **assist})
                for side, left, right in (("dealt", owner, peer), ("received", peer, owner)):
                    base = time, left, right
                    self._add(base, side, ordinal, entity[side])
                    for item in entity["regions"]:
                        if (item["side"] == side and item["damage_type_net_guid"] is not None
                                and item["region"] is not None):
                            key = *base, item["damage_type_net_guid"], item["region"]
                            self._add(key, side, ordinal, item)

    def assists(self, time, owner, victim, credit):
        return self.support.get((time, owner, victim, credit), [])

    def groups(self, damage):
        batches = defaultdict(list)
        for hit in damage:
            params, victim = hit["parameters"], hit["victim"]
            if not params["DamagerPlayerState"] or not victim:
                continue
            base = hit["time_ms"], params["DamagerPlayerState"], victim["player_state_net_guid"]
            batches[base].append(hit)
            batches[*base, params["DamageType"], params["RegionalDamage"]].append(hit)
        # Also emit report increments that have no eligible damage invocation.
        for key in sorted(self.buckets.keys() | batches.keys()):
            batch = batches.get(key, [])
            death = any(r["parameters"]["bDamageKilledTarget"] for r in batch)
            wall = any(r["parameters"].get("bIsWallPenetration") for r in batch)
            earlier = self.buckets.get(key, {})
            later = self.buckets.get((key[0] + 2000, *key[1:]), {})
            sides = {side: _compare(earlier.get(side, ()), later.get(side, ()), batch, death, wall)
                     for side in ("dealt", "received")}
            a, b = sides.values()
            mirrored = None
            if all(x["damage_change"] is not None and x["hit_change"] is not None for x in (a, b)):
                mirrored = all(a[k] == b[k] for k in ("hit_change", "damage_change", "kill_change"))
            yield {"time_ms": key[0], "source_player_state_net_guid": key[1], "target_player_state_net_guid": key[2],
                   "damage_type_net_guid": key[3] if len(key) == 5 else None,
                   "region": key[4] if len(key) == 5 else None,
                   "damage_row_ordinals": [r["first_row_ordinal"] for r in batch],
                   "damage_dealt": sum(r["parameters"]["DamageDealt"] for r in batch) if batch else None,
                   "damage_taken": sum(r["parameters"]["DamageTaken"] for r in batch) if batch else None,
                   "killed": death if batch else None, "any_wall_penetration": wall if batch else None,
                   "mirrored": mirrored, **sides}
