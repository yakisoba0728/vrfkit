"""Join Breach percentages, equipment and fissure calls without inferring casts."""
from __future__ import annotations

from bisect import bisect_left
from collections import defaultdict
import struct

import charge_fields as fields
from continuous_effects import PLAY
from effect_links import witness
from reload_evidence import ORDER, _prior
from wire_bits import WireError

EQUIPPED = "FXC_Breach_E_Equipped_C"
TAG = "FXC.Percentage"


def _one(writes):
    return writes[0] if len(writes) == 1 and writes[0]["status"] == "decoded" else None


def _value(row):
    return row["value"] if row else None


def _index(row):
    return ORDER(row) if row else None


def _agrees(double, *floats):
    if double is None or None in floats:
        return None
    try:
        expected = struct.pack("<f", double)
    except OverflowError:
        return False
    return all(struct.pack("<f", f) == expected for f in floats)


class Charges:
    def __init__(self, decoder, gear):
        self.decoder, self.gear = decoder, gear
        self.tick, self.by_actor = defaultdict(list), defaultdict(list)
        self.calls = []
        self.updates = defaultdict(list)
        self.samples = defaultdict(list)

    def observe(self, i, row):
        try:
            value, status = self.decoder.decode(row), "decoded"
        except WireError as exc:
            value, status = None, str(exc)
        write = {**witness(row, i, value), "status": status}
        actor, key = row["actor_net_guid"], row["field_name"]
        if row["group_path"] in (fields.ZONE, fields.CACHE):
            self.by_actor[actor, key].append(write)
            if key in (fields.ARG, fields.SIZE) and status == "decoded":
                self.calls.append(write)
        else:
            if row["group_path"] == fields.STATS:
                key = fields.SLOT if row["handle"] == 4 else fields.POINT
            self.tick[actor, row["time_ms"], key].append(write)
        return write

    def update(self, link, event):
        play = link["anchor"]
        if (link["basis"] != "same_manager" or play["function"] != PLAY or play["container_path"] != EQUIPPED
                or play["target_class"] != fields.CHARACTER or play["context_net_guid"] not in self.decoder.items
                or TAG not in event["floats"]):
            return
        obs = link["observation"]
        item = (play, obs, event["floats"][TAG])
        self.updates[play["effect_id"]].append(item)
        self.samples[play["target_net_guid"], obs["time_ms"]].append(item)

    @staticmethod
    def _state(seq, at):
        if seq is None:
            return None, None
        idx = bisect_left(seq, ORDER(at), key=ORDER)
        prev = _prior(seq, at, index=idx)
        after = seq[idx] if idx < len(seq) else None
        return (ORDER(prev) if prev and prev.get("state_path") == "StateComponent_Charge" else None,
                ORDER(after) if after and after.get("state_path") == "UnequipDelayState"
                and after["time_ms"] == at["time_ms"] and after["packet_id"] >= at["packet_id"] else None)

    def _statistics(self, who, time):
        slot = _one([s for s in self.tick.get((who, time, fields.SLOT), ()) if s["value"] == 5])
        if not slot:
            return None, None
        name = slot["field_name"].removesuffix(fields.SLOT) + fields.POINT
        point = _one([s for s in self.tick.get((who, time, fields.POINT), ()) if s["field_name"] == name
                      and s["object_net_guid"] == slot["object_net_guid"] and s["packet_id"] == slot["packet_id"]
                      and ORDER(s) > ORDER(slot)])
        return slot, point

    def _link(self, call, machines):
        actor, time = call["actor_net_guid"], call["time_ms"]
        opening = self.decoder.actors.at(actor, call)
        owner = _one(self.by_actor[actor, "Owner"])
        source = _one(self.by_actor[actor, "Instigator"])
        if (not opening or not owner or not source or not ORDER(owner) < ORDER(source) < ORDER(call)
                or any(r["time_ms"] != time or r["packet_id"] + 1 != call["packet_id"]
                       for r in (opening, owner, source))):
            return None
        who, item = source["value"], owner["value"]
        candidates = self.samples.get((who, time), ())
        if not candidates or len({play["effect_id"] for play, _, _ in candidates}) != 1:
            return None
        play, sample, val = candidates[-1]
        if (sample["last_row_ordinal"] >= ORDER(call) or sample["packet_id"] > call["packet_id"]
                or play["context_net_guid"] != item or not self.decoder.actors.at(item, call)
                or not self.decoder.actors.at(who, call)):
            return None

        held = _prior(self.gear.held.get(who, ()), call)
        before, after = self._state(machines.get(item), call)
        slot, point = self._statistics(who, time)
        position = _one(self.by_actor[actor, fields.LOCATION])
        if position and (position["time_ms"] != time or position["packet_id"] != owner["packet_id"]
                         or not ORDER(source) < ORDER(position) < ORDER(call)):
            position = None

        def get(key, target=item):
            return _one(self.tick.get((target, time, key), ()))

        amount, active, start = get("AuthResourceAmount"), get("CooldownActive"), get("StartTimeStamp")
        state_time, character_time = get("AuthStartWorldTime"), get(fields.TIME, who)
        return {
            "character_net_guid": who, "item_net_guid": item, "owner_row_ordinal": ORDER(owner),
            "instigator_row_ordinal": ORDER(source), "equipped_row_ordinal": _index(held) if _value(held) == item else None,
            "charge_row_ordinal": before, "unequip_row_ordinal": after, "effect_id": play["effect_id"],
            "play_row_ordinal": play["first_row_ordinal"], "update_row_ordinal": sample["first_row_ordinal"],
            "update_percent": val, "percentage_agrees": _agrees(call["value"], val),
            "position_row_ordinal": _index(position), "slot_row_ordinal": _index(slot),
            "cast_location_row_ordinal": _index(point),
            "location_agrees": point["value"] == position["value"] if position and point else None,
            "charge_remaining": _value(amount), "charge_amount_row_ordinal": _index(amount),
            "cooldown_active": _value(active), "cooldown_row_ordinal": _index(active),
            "cooldown_start": _value(start), "cooldown_start_row_ordinal": _index(start),
            "state_clock_row_ordinal": _index(state_time), "character_clock_row_ordinal": _index(character_time),
            "world_time_agrees": _agrees(_value(start), _value(state_time), _value(character_time)),
        }

    def releases(self):
        if not self.calls:
            return
        # Multiple state machines on one item are ambiguous. Rebuild on each
        # pass so a subsequent observation can still disqualify a machine.
        machines = {}
        for (item, _), seq in self.gear.states.items():
            machines[item] = None if item in machines else seq
        for call in self.calls:
            actor = call["actor_net_guid"]
            end = _one(self.by_actor[actor, fields.DETONATE])
            if end and (ORDER(end) <= ORDER(call) or end["time_ms"] < call["time_ms"]
                        or end["packet_id"] < call["packet_id"]):
                end = None
            yield {"source_row_ordinal": ORDER(call), "time_ms": call["time_ms"], "actor_net_guid": actor,
                   "charge_percent": call["value"], "detonate_row_ordinal": _index(end),
                   "detonate_delay_ms": end["time_ms"] - call["time_ms"] if end else None,
                   "evidence": self._link(call, machines)}

    def series(self, releases=None):
        """Group the supplied release stream by effect without retaining its evidence."""
        calls = defaultdict(list)
        for r in self.releases() if releases is None else releases:
            if r["evidence"]:
                calls[r["evidence"]["effect_id"]].append(r["source_row_ordinal"])
        for key, samples in self.updates.items():
            play, first, low = samples[0]
            _, last, high = samples[-1]
            yield {"effect_id": key, "play_row_ordinal": play["first_row_ordinal"],
                   "character_net_guid": play["target_net_guid"], "item_net_guid": play["context_net_guid"],
                   "first_percentage": low, "last_percentage": high,
                   "first_time_ms": first["time_ms"], "last_time_ms": last["time_ms"],
                   "update_rows": [s["first_row_ordinal"] for _, s, _ in samples], "release_rows": calls[key]}
