"""Compare damage invocations to both players' replicated combat reports.

Match by tick and direction. Within that key keep a second comparison by
damage type and region. Several pellet hits can feed a single update. No
comparison selects a single hit or filters candidates by amount.
"""
from __future__ import annotations

from collections import Counter, defaultdict
import math
import struct

#: Counter bases whose increment cannot be trusted: a sum holding one is unknown.
UNRELIABLE = ("decreased", "unknown")
COUNTS = ("unidentified_reporters", "unidentified_participants",
          "unknown_counter_bases", "decreased_counter_bases")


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
    if not data or any(x[key] is None or x["basis"] in UNRELIABLE for x in data):
        return None
    return sum(x[key] for x in data)


def _compare(series, later, batch, death, wall):
    data = [item for _, item in series]
    hits, damage = _sum(data, "hit_change"), _sum(data, "damage_change")
    unreliable = {basis + "_row_ordinals": [i for i, change in series if change["basis"] == basis]
                  for basis in UNRELIABLE}
    killed = any(q["kill_change"] for q in data) if data and not any(unreliable.values()) else None
    checked = None
    if (batch and wall is not None and len(data) == 1 and data[0]["basis"] not in UNRELIABLE
            and data[0].get("wall_after") is not None
            and (data[0]["wall_before"] is not None or data[0]["basis"] == "first")):
        checked = data[0]["wall_after"] == (bool(data[0]["wall_before"]) or wall)
    return {"report_row_ordinals": [i for i, _ in series], "plus_2s_report_row_ordinals": [i for i, _ in later],
            "hit_change": hits, "damage_change": damage, "kill_change": killed,
            "hit_count_agrees": hits == len(batch) if hits is not None and batch else None,
            "dealt_agrees": _amount(data, batch, "DamageDealt"), "taken_agrees": _amount(data, batch, "DamageTaken"),
            "kill_agrees": killed == death if killed is not None and batch else None,
            "wall_agrees": checked, **unreliable}


def _active(change):
    return change and (change["basis"] in UNRELIABLE or change["hit_change"] or change["damage_change"]
                       or change["kill_change"])


class SelfBooked:
    """Count pairs of comparison rows that may describe one hit twice.

    The damage call names another dealer while both reports book the hit to
    the victim (falls, Eradication). The call then makes a row without reports
    and the reports make a row with source equal to target.
    """
    def __init__(self):
        self.calls, self.reports = Counter(), Counter()

    def add(self, row):
        sides = row["dealt"], row["received"]
        source, target = row["source_player_state_net_guid"], row["target_player_state_net_guid"]
        key = row["time_ms"], target, row["damage_type_net_guid"], row["region"]
        calls = len(row["damage_row_ordinals"])
        if calls and source != target and not any(side["report_row_ordinals"] for side in sides):
            self.calls[*key, calls, row["damage_dealt"], row["damage_taken"]] += 1
        elif not calls and source == target and sides[0]["hit_change"] == sides[1]["hit_change"]:
            self.reports[*key, sides[0]["hit_change"], sides[0]["damage_change"], sides[1]["damage_change"]] += 1

    def pairs(self):
        """Rows paired one to one: same time, victim, type, region, hit count and both amounts."""
        return sum((self.calls & self.reports).values())


class Reports:
    def __init__(self):
        self.buckets = {}
        self.counts = Counter(dict.fromkeys(COUNTS, 0))
        self.support = defaultdict(list)

    def _add(self, key, side, ordinal, item):
        if _active(item):
            self.buckets.setdefault(key, {"dealt": [], "received": []})[side].append((ordinal, item))

    def add(self, record):
        source = record["reporter"]
        if not source:
            self.counts["unidentified_reporters"] += 1
        time, ordinal = record["time_ms"], record["parent_row_ordinal"]
        owner = source["player_state_net_guid"] if source else None
        for view in record["views"]:
            for entity in view["interactions"]:
                for item in (entity["dealt"], entity["received"], *entity["regions"]):
                    if item and item["basis"] in UNRELIABLE:
                        self.counts[item["basis"] + "_counter_bases"] += 1
                if not entity["participant"]:
                    self.counts["unidentified_participants"] += 1
                if not owner or not entity["participant"]:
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
            # Base damage does not declare the wall parameter. A confirmed
            # penetration still proves the aggregate even in a mixed batch.
            walls = [r["parameters"].get("bIsWallPenetration") for r in batch]
            wall = True if any(walls) else None if None in walls else False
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
