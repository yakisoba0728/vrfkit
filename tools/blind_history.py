"""Recover overlapping blind lifetimes from sparse slot deltas."""
from __future__ import annotations

import math

from blind_manager import KEYS
from combat_reports import COORDS
from wire_bits import WireError


def _key(row):
    return row["actor_net_guid"], row["object_net_guid"], row["channel_index"]


def _changed(first, now):
    return {k for k in KEYS if first[k] != now[k]}


def comparison(snapshot, entries):
    """Return a unique matching main observation. Never fill a missing causer."""
    matches = []
    for event in entries:
        time = snapshot["time_ms"]
        if (event["actor_net_guid"] != snapshot["actor_net_guid"]
                or event["object_net_guid"] != snapshot["object_net_guid"]
                or event["invalidated_at"] is not None or time < event["time_ms"]
                or (event["end"] is not None and time >= event["end"]["time_ms"])):
            continue
        clear = event.get("causer_clear")
        if clear and time >= clear["time_ms"] and snapshot["values"]["CausingActor"]:
            continue
        changed = _changed(event["values"], snapshot["values"])
        if not changed or (changed == {"CausingActor"} and snapshot["values"]["CausingActor"] == 0):
            matches.append({"entry_index": event["entry_index"], "causer_cleared": bool(changed)})
    return matches[0] if len(matches) == 1 else None


def _item(index, before, patch, ordinal):
    current = before[index] if index < len(before) else None
    values = current["values"].copy() if current else {}
    origins = current["origins"].copy() if current else {}
    for k, field in patch.items():
        values[k] = field["value"]
        origins[k] = ordinal
    if values.keys() != KEYS:
        raise WireError("blind_incomplete")
    return {"index": index, "values": values, "origins": origins}


def _handoff(before, size, patch, values, refresh):
    if size != 1 or len(before) != 1:
        return False
    old = before[0]["values"]
    if values["EffectID"] == old["EffectID"] or not values["CausingActor"]:
        return False
    elapsed = (values["StartNetMovementTime"] - old["StartNetMovementTime"]) * 128
    expiry = math.ceil(old["InitialDuration"] * 128)
    keys = {"BlindId", "EffectID", "StartNetMovementTime"}
    if refresh and patch.keys() == keys | {"InitialDuration"}:
        return elapsed > 0 and elapsed + 1 == expiry and values["InitialDuration"] > old["InitialDuration"]
    keys.add("CausingActor")
    return (patch.keys() in (keys, keys | {"BlindConfig", "InitialDuration"})
            and values["CausingActor"] != old["CausingActor"] and elapsed == expiry)


def _transition(before, delta, ordinal, refresh):
    """Apply sparse writes by position, then follow identities across positions."""
    live = {item["values"]["BlindId"]: item for item in before}
    current, ids, effects = [], set(), set()
    for j in range(delta["size"]):
        patch = delta["writes"].get(j, {})
        item = _item(j, before, patch, ordinal)
        values = item["values"]
        number, effect = values["BlindId"], values["EffectID"]
        if number in ids or effect in effects:
            raise WireError("blind_duplicate")
        ids.add(number)
        effects.add(effect)
        previous = live.pop(number, None)
        if previous:
            changed = _changed(previous["values"], values)
            # An expired source can become a literal null as a different
            # slot is overwritten. Retain the first and the current value.
            if changed and (changed != {"CausingActor"} or values["CausingActor"] != 0):
                raise WireError("blind_identity_changed")
            item.update(kind="retained" if previous["index"] == j else "moved",
                        entry_index=previous["entry_index"], previous_index=previous["index"])
        else:
            if patch.keys() != KEYS and not _handoff(before, delta["size"], patch, values, refresh):
                raise WireError("blind_partial_new")
            item.update(kind="first", previous_index=None)
        current.append(item)
    return current, [item["entry_index"] for item in live.values()]


class History:
    """One history per population. Invalid deltas break the affected chain."""

    def __init__(self, checkpoint_index=None):
        self.scope = checkpoint_index
        self.entries = []
        self.active = {}
        self.seen = set()

    def reject(self, i, row):
        _, before = self.active.pop(_key(row), (None, []))
        for item in before:
            self.entries[item["entry_index"]]["invalidated_at"] = i

    def apply(self, i, row, delta, *, _refresh=False):
        if row.get("checkpoint_index") != self.scope:
            raise WireError("blind_population")
        key = _key(row)
        last, before = self.active.get(key, (None, []))
        now = row["time_ms"], row["packet_id"], i
        try:
            if last and (last[0] > now[0] or last[1] > now[1] or last[2] >= i):
                raise WireError("blind_order")
            items, gone = _transition(before, delta, i, _refresh)
            if any(item["kind"] == "first" and (key, item["values"]["BlindId"]) in self.seen for item in items):
                raise WireError("blind_reappeared")
        except WireError:
            self.reject(i, row)
            raise

        for index in gone:
            self.entries[index]["end"] = {"parent_row_ordinal": i, "time_ms": now[0], "packet_id": now[1]}
        for item in items:
            if item["kind"] == "first":
                self.seen.add((key, item["values"]["BlindId"]))
                item["entry_index"] = len(self.entries)
                self.entries.append({**{k: row[k] for k in COORDS}, "checkpoint_index": self.scope,
                                     "entry_index": item["entry_index"], "values": item["values"].copy(),
                                     "inherited": {k: j for k, j in item["origins"].items() if j != i},
                                     "first_parent_ordinal": i, "first_index": item["index"],
                                     "moves": 0, "end": None, "invalidated_at": None, "causer_clear": None})
            record = self.entries[item["entry_index"]]
            if (record["values"]["CausingActor"] and not item["values"]["CausingActor"]
                    and record["causer_clear"] is None):
                record["causer_clear"] = {"time_ms": now[0], "packet_id": now[1], "parent_row_ordinal": i}
            record["moves"] += item["kind"] == "moved"
            record.update(last_parent_ordinal=i, last_index=item["index"])

        self.active[key] = now, items
        values = [item["values"] for item in items]
        longest = max((v["InitialDuration"] for v in values), default=0.)
        latest = max(values, key=lambda v: v["StartNetMovementTime"] + v["InitialDuration"], default=None)
        return {"items": items, "departures": gone, "max_initial": longest,
                "latest_expiry_initial": latest["InitialDuration"] if latest else 0.}
