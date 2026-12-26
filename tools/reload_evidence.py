"""Independent weapon state, owner, inventory and ammunition observations.

An explicit stop can follow the actual transfer of ammunition. Measure the
two resource counters and the weapon's next state independently of that RPC.
"""
from __future__ import annotations

from bisect import bisect_left
from collections import defaultdict
from operator import itemgetter

from continuous_values import scalar
from effect_links import actor_ref, witness
from inventory_slots import BUILDS, INVENTORY, SHIFTED, reference
from wire_bits import WireError, check_typed_column, require_u32_keys, same_coordinates

MACHINE = "/Script/ShooterGame.EquippableStateMachineComponent"
AMMO = "/Script/ShooterGame.AmmoComponent"
EQUIP = "NewCurrentEquippable"
CURRENT = "CurrentState"
AMOUNT = "AuthResourceAmount"
MAG, RES = "MagazineAmmo", "ReserveAmmo"
STATE_MACHINE = "EquippableStateMachine"
RELOADS = {"ReloadState", "ReloadStateEmpty"}
BEAM = ("/Game/Characters/Sprinter/S0/Ability_X/Gun_Sprinter_X_HeavyLightningGun_Production."
        "Gun_Sprinter_X_HeavyLightningGun_Production_C")
PROPERTIES = {CURRENT: (MACHINE, 2, 4056670932), AMOUNT: (AMMO, 2, 4065072363)}
ORDER = itemgetter("physical_row_ordinal")


def _prior(series, at, *, index=None):
    i = bisect_left(series, ORDER(at), key=ORDER) if index is None else index
    if not i:
        return None
    prev = series[i - 1]
    if prev["time_ms"] <= at["time_ms"] and prev["packet_id"] <= at["packet_id"] and prev["value"] is not None:
        return prev
    return None


def _index(write):
    return ORDER(write) if write else None


def _transfers(magazine, reserve, current, end):
    """List only conserved, opposite, same-packet deltas with both baselines."""
    changes = defaultdict(dict)
    writes = []
    for name, series in ((MAG, magazine), (RES, reserve)):
        for i, row in enumerate(series):
            if (ORDER(row) <= ORDER(current) or row["packet_id"] < current["packet_id"]
                    or not current["time_ms"] <= row["time_ms"] <= end):
                continue
            writes.append(ORDER(row))
            key = (row["time_ms"], row["packet_id"])
            group = changes[key]
            prev = series[i - 1] if i else None
            if (name in group or not prev or row["value"] is None or prev["value"] is None
                    or prev["object_net_guid"] != row["object_net_guid"]
                    or prev["time_ms"] > row["time_ms"] or prev["packet_id"] > row["packet_id"]):
                group[name] = None
            else:
                group[name] = (row["value"] - prev["value"], [ORDER(prev), ORDER(row)])
    pairs = []
    for (time, _), group in changes.items():
        mag, res = group.get(MAG), group.get(RES)
        if mag and res and mag[0] > 0 and mag[0] == -res[0]:
            pairs.append({"time_ms": time, "rounds": mag[0], "magazine_rows": mag[1], "reserve_rows": res[1]})
    return sorted(writes), pairs


class Equipment:
    def __init__(self, decoder):
        self.decoder = decoder
        self.items = {outer for path, outer in decoder.registry.values() if path == STATE_MACHINE and outer}
        self.owner, self.held, self.states, self.resources = (defaultdict(list) for _ in range(4))
        self.exact = defaultdict(list)
        self.firing = defaultdict(list)
        self.starts = []
        self.linked = defaultdict(list)

    def _value(self, row):
        actor, name, obj = row["actor_net_guid"], row["field_name"], row["object_net_guid"]
        opened = self.decoder.actors.at(actor, row)
        if (not opened or actor & 1 or not same_coordinates(row, row)
                or opened["channel_index"] != row["channel_index"] or self.decoder.build not in BUILDS):
            raise WireError("equipment_actor")
        check_typed_column(row, "value_i64", "equipment_projection")
        if name == "Owner":
            if opened["class_path"] != row["group_path"]:
                raise WireError("equipment_owner")
            return actor_ref(row, self.decoder.declared)
        label, outer = self.decoder.registry.get(obj, (None, None))
        if not obj or obj & 1 or outer != actor:
            raise WireError("equipment_component")
        if name == EQUIP:
            if label != "InventoryComponent":
                raise WireError("equipment_inventory")
            group, h, crc = INVENTORY, 22 if self.decoder.build in SHIFTED else 21, 3387035138
        else:
            group, h, crc = PROPERTIES[name]
        if ((row["group_path"], row["handle"], row["compatible_checksum"]) != (group, h, crc)
                or self.decoder.declared.get(group, {}).get(h) != (name, crc)):
            raise WireError("equipment_member")
        if name == AMOUNT:
            return scalar(row, "<i", "value_i64")
        value = reference(row["raw_bits"], row["bit_count"], row["value_i64"])
        if name == CURRENT and value:
            path, parent = self.decoder.registry.get(value, (None, None))
            if not path or parent != actor or value & 1:
                raise WireError("equipment_state")
        return value

    def observe(self, i, row):
        """Retain a rejected write in the timeline so a stale value cannot take its place."""
        actor, name, obj = row["actor_net_guid"], row["field_name"], row["object_net_guid"]
        label = self.decoder.registry.get(obj, (None,))[0]
        if name == EQUIP:
            series = self.held[actor]
        elif name == CURRENT and label == STATE_MACHINE:
            series = self.states[actor, obj]
        elif name == AMOUNT and label in (MAG, RES):
            series = self.resources[actor, label]
        elif name == "Owner" and actor in self.items:
            series = self.owner[actor]
        else:
            return None
        try:
            value, status = self._value(row), "decoded"
        except WireError as error:
            value, status = None, str(error)
        entry = {**witness(row, i, value), "status": status, "component_path": label}
        series.append(entry)
        if name == CURRENT and value:
            entry["state_path"] = self.decoder.registry[value][0]
            ref = (series, len(series) - 1)
            self.exact[actor, value, row["time_ms"]].append(ref)
            if entry["state_path"] in RELOADS:
                self.starts.append(ref)
            if entry["state_path"] == "FiringState":
                self.firing[actor, entry["time_ms"]].append(i)
        return entry

    def magazine(self, play):
        """Some commands refer to the gun actor directly, outside its state objects."""
        at = {**play, "physical_row_ordinal": play["first_row_ordinal"]}
        item, target = play["context_net_guid"], play["target_net_guid"]
        owner, held = _prior(self.owner.get(item, ()), at), _prior(self.held.get(target, ()), at)
        if (not owner or owner["value"] != target or not held or held["value"] != item
                or not self.decoder.actors.at(item, at)):
            return None
        series = self.resources[item, MAG]
        prior = _prior(series, at)
        later = [m for m in series if ORDER(m) > play["last_row_ordinal"] and m["time_ms"] == at["time_ms"]
                 and m["packet_id"] >= at["packet_id"]]
        after = later[0] if len(later) == 1 and later[0]["value"] is not None else None
        firing = self.firing[item, at["time_ms"]]
        return {"item_net_guid": item, "owner_row_ordinal": ORDER(owner), "equipment_row_ordinal": ORDER(held),
                "reported": play["ammo"], "firing_state_row_ordinal": firing[0] if len(firing) == 1 else None,
                "prior_row_ordinal": _index(prior), "prior_amount": prior["value"] if prior else None,
                "matches_reported": play["ammo"] == prior["value"] if prior else None,
                "same_tick_row_ordinal": _index(after), "same_tick_amount": after["value"] if after else None}

    def beam(self, events, counts):
        """Measure successive writes, including passive increases while the gun is stowed."""
        kills = defaultdict(list)
        for i, row in enumerate(events):
            if row["group"] == "characterDeath" and row["word0"] is not None and row["word1"] is not None:
                require_u32_keys(i, row, "events", "time1", "word0", "word1")
                if row["word0"] and row["word1"]:
                    kills[row["word0"]].append((i, row["time1"], row["word1"]))
        machines = defaultdict(list)
        for (item, _), seq in self.states.items():
            machines[item].append(seq)
        points = []
        for (item, label), series in self.resources.items():
            if label != MAG or self.decoder.actors.opens.get(item, {}).get("class_path") != BEAM:
                continue
            for i, entry in enumerate(series):
                if entry["value"] is None:
                    continue
                prior = series[i - 1] if i else None
                if prior and (prior["value"] is None or entry["object_net_guid"] != prior["object_net_guid"]
                              or entry["time_ms"] < prior["time_ms"] or entry["packet_id"] < prior["packet_id"]):
                    prior = None
                owner = _prior(self.owner[item], entry)
                actor = owner["value"] if owner else None
                held = _prior(self.held[actor], entry) if actor else None
                state = _prior(machines[item][0], entry) if len(machines[item]) == 1 else None
                tm = entry["time_ms"]
                change = entry["value"] - prior["value"] if prior else None
                nearby = [{"event_row_ordinal": j, "victim_net_guid": victim, "time_ms": t, "elapsed_ms": tm - t}
                          for j, t, victim in kills.get(actor, ()) if 0 <= tm - t <= 50]
                counts["beam_writes"] += 1
                if change is not None and change > 1:
                    counts["beam_increases_over_one"] += 1
                    counts["beam_increases_with_kill"] += bool(nearby)
                points.append({"time_ms": tm, "item_net_guid": item, "current_row_ordinal": ORDER(entry),
                               "prior_row_ordinal": _index(prior), "amount": entry["value"], "change": change,
                               "state_row_ordinal": _index(state), "state_path": state.get("state_path") if state else None,
                               "owner_net_guid": actor, "owner_row_ordinal": _index(owner),
                               "equipment_row_ordinal": _index(held), "equipped": held["value"] == item if held else None,
                               "kill_events": nearby})
        return sorted(points, key=itemgetter("current_row_ordinal"))

    def _state(self, seq, index):
        current = seq[index]
        item = current["actor_net_guid"]
        owner = _prior(self.owner[item], current)
        actor = owner["value"] if owner else None
        held = _prior(self.held[actor], current) if actor else None
        following = seq[index + 1] if index + 1 < len(seq) else None
        if following and (following["time_ms"] < current["time_ms"] or following["packet_id"] < current["packet_id"]
                          or following["status"] != "decoded"):
            following = None
        return {"actor_net_guid": actor, "item_net_guid": item, "owner_row_ordinal": _index(owner),
                "equipment_row_ordinal": _index(held), "held_item_net_guid": held["value"] if held else None,
                "current_row_ordinal": ORDER(current), "current_path": current["state_path"],
                "time_ms": current["time_ms"], "next_row_ordinal": _index(following),
                "next_path": following.get("state_path") if following else None,
                "next_time_ms": following["time_ms"] if following else None}

    def match(self, play, stops):
        items = self.exact.get((play["context_outer_net_guid"], play["context_net_guid"], play["time_ms"]))
        if not items or len(items) != 1:
            return None
        state = self._state(*items[0])
        if state["actor_net_guid"] != play["target_net_guid"] or state["item_net_guid"] != state["held_item_net_guid"]:
            return None
        if state["current_path"] in RELOADS:
            self.linked[state["current_row_ordinal"]].append((play, stops))
        return state

    def reloads(self, counts):
        for seq, index in self.starts:
            row = seq[index]
            state = self._state(seq, index)
            matches = self.linked[ORDER(row)]
            play, stops = matches[0] if len(matches) == 1 else (None, [])
            stop = stops[0] if len(stops) == 1 else None
            tick = state["next_time_ms"]
            if stop and tick is not None:
                basis = "state_and_stop" if tick == stop["time_ms"] else "different_ticks"
                if basis == "different_ticks":
                    tick = None
            elif tick is not None:
                basis = "state"
            elif stop:
                basis, tick = "stop", stop["time_ms"]
            else:
                basis = "open"
            item, actor = state["item_net_guid"], state["actor_net_guid"]
            transfers = amounts = changes = None
            if tick is not None:
                amounts, transfers = _transfers(self.resources[item, MAG], self.resources[item, RES], row, tick)
                if actor:
                    changes = [ORDER(e) for e in self.held[actor] if e["time_ms"] == tick
                               and e["value"] is not None and e["value"] != item]
            counts["reload_states"] += 1
            counts["reload_with_play"] += play is not None
            counts["reload_with_stop"] += stop is not None
            counts["reload_transfers"] += len(transfers or ())
            yield {**state, "play_row_ordinal": play["first_row_ordinal"] if play else None,
                   "play_count": len(matches), "stop_row_ordinals": [r["first_row_ordinal"] for r in stops],
                   "stop_effect_type": stop["stop_effect_type"] if stop else None,
                   "end_basis": basis, "through_time_ms": tick, "equipment_change_row_ordinals": changes,
                   "ammo_row_ordinals": amounts, "transfers": transfers}
