"""Cross-check firing plays against independent inventory, ammo and input histories."""
from __future__ import annotations

from bisect import bisect_left, bisect_right
from collections import defaultdict
from operator import itemgetter

from ..wire import WireError, check_typed_column, same_coordinates
from .inventory_slots import BUILDS, INVENTORY, SHIFTED, actor_ref, row_reference
from .parameters import scalar, witness

MACHINE = "/Script/ShooterGame.EquippableStateMachineComponent"
AMMO = "/Script/ShooterGame.AmmoComponent"
EQUIP, STATE, AMOUNT = "NewCurrentEquippable", "CurrentState", "AuthResourceAmount"
PROPERTIES = {STATE: (MACHINE, 2, 4056670932), AMOUNT: (AMMO, 2, 4065072363)}
MAGAZINE, RESERVE = "MagazineAmmo", "ReserveAmmo"
MACHINE_LABEL = "EquippableStateMachine"
ORDER = itemgetter("physical_row_ordinal")


def _prior(series, shot):
    end = bisect_left(series, shot["first_row_ordinal"], key=ORDER)
    if end:
        row = series[end - 1]
        if row["value"] is not None and row["time_ms"] <= shot["time_ms"] and row["packet_id"] <= shot["packet_id"]:
            return row
    return None


def _magazine(series, shot):
    previous = _prior(series, shot)
    i = bisect_right(series, shot["last_row_ordinal"], key=ORDER)
    next_writes = []
    while i < len(series) and series[i]["time_ms"] == shot["time_ms"]:
        if series[i]["packet_id"] >= shot["packet_id"]:
            next_writes.append(series[i])
        i += 1
    amount = next_writes[0]["value"] if len(next_writes) == 1 else None
    reported = shot["firing"]["ammo_remaining"]
    delta = None
    if previous and amount is not None and previous["object_net_guid"] == next_writes[0]["object_net_guid"]:
        delta = previous["value"] - amount
    return dict(previous_row_ordinal=ORDER(previous) if previous else None, previous=previous and previous["value"],
                following_row_ordinals=list(map(ORDER, next_writes)), following=amount, decrease=delta,
                reported_agrees=amount == reported if amount is not None and reported is not None else None,
                omitted_then_zero=reported is None and amount == 0)


def _reference(series, shot, expected):
    entry = _prior(series, shot)
    if entry:
        return dict(value=entry["value"], row_ordinal=ORDER(entry), agrees=entry["value"] == expected)
    return None


class Equipment:
    def __init__(self, roster):
        self.roster = roster
        self.items = {obj for name, obj in roster.registry.values() if name == MACHINE_LABEL and obj}
        self.owners, self.held, self.resources, self.exact = (defaultdict(list) for _ in range(4))

    def _read(self, row):
        roster = self.roster
        name, actor, obj = row["field_name"], row["actor_net_guid"], row["object_net_guid"]
        live = roster.actors.on_channel(row)
        if not live or actor & 1 or not same_coordinates(row, row) or roster.build not in BUILDS:
            raise WireError("equipment_actor")
        check_typed_column(row, "value_i64", "equipment_projection")
        if name == "Owner":
            if live["class_path"] != row["group_path"]:
                raise WireError("equipment_owner")
            return actor_ref(row, roster.declared)
        label, outer = roster.registry.get(obj, (None, None))
        if not obj or obj & 1 or outer != actor:
            raise WireError("equipment_component")
        if name == EQUIP:
            if label != "InventoryComponent":
                raise WireError("equipment_inventory")
            spec = INVENTORY, 22 if roster.build in SHIFTED else 21, 3387035138
        else:
            spec = PROPERTIES[name]
        group, handle, checksum = spec
        if (spec != (row["group_path"], row["handle"], row["compatible_checksum"])
                or roster.declared.get(group, {}).get(handle) != (name, checksum)):
            raise WireError("equipment_member")
        if name == AMOUNT:
            return scalar(row, "i")
        value = row_reference(row)
        if value and name == STATE:
            path, owner = roster.registry.get(value, (None, None))
            if not path or owner != actor or value % 2:
                raise WireError("equipment_state")
        return value

    def observe(self, ordinal, row):
        name, actor, obj = row["field_name"], row["actor_net_guid"], row["object_net_guid"]
        label = self.roster.registry.get(obj, (None,))[0]
        if not (name == EQUIP or name == STATE and label == MACHINE_LABEL
                or name == AMOUNT and label in (MAGAZINE, RESERVE) or name == "Owner" and actor in self.items):
            return None
        try:
            value, status = self._read(row), "decoded"
        except WireError as exc:
            value, status = None, str(exc)
        record = witness(ordinal, row, value)
        record["status"], record["component_path"] = status, label
        if name == EQUIP:
            self.held[actor].append(record)
        elif name == "Owner":
            self.owners[actor].append(record)
        elif name == AMOUNT:
            self.resources[actor, label].append(record)
        elif value:
            record["state_path"] = self.roster.registry[value][0]
            self.exact[actor, value, row["time_ms"]].append(ordinal)
        return record

    def at(self, shot):
        firing = shot["firing"]
        pawn, item = firing["character_net_guid"], firing["weapon_net_guid"]
        body = self.roster.body(pawn, shot, shot["first_row_ordinal"])
        same = body["player_state_net_guid"] == firing["player_state_net_guid"] if body else None
        return dict(body=body, body_agrees=same, owner=_reference(self.owners[item], shot, pawn),
                    held=_reference(self.held[pawn], shot, item),
                    state_row_ordinals=self.exact[item, firing["state_net_guid"], shot["time_ms"]],
                    magazine=_magazine(self.resources[item, MAGAZINE], shot))


class Bursts:
    def __init__(self):
        self.latest = {}

    def observe(self, shot):
        data = shot["firing"]
        key = data["character_net_guid"], data["weapon_net_guid"], data["player_state_net_guid"]
        previous = self.latest.get(key)
        self.latest[key] = shot
        same = gap = agrees = None
        if previous:
            prior = previous["firing"]
            gap = shot["time_ms"] - previous["time_ms"]
            same = data["state_net_guid"] == prior["state_net_guid"]
            if data["burst_shot_number"] is not None:
                agrees = (same and gap >= 0 and shot["packet_id"] >= previous["packet_id"]
                          and shot["first_row_ordinal"] > previous["last_row_ordinal"]
                          and data["burst_shot_number"] == 1 + (prior["burst_shot_number"] or 0))
        return dict(previous_shot_row_ordinal=previous and previous["first_row_ordinal"],
                    same_state=same, gap_ms=gap, number_agrees=agrees)


def _body(record, roster, index):
    association, row = record["association"], record["identity"]
    if association["status"] != "mapped" or row["object_net_guid"] is not None:
        return None
    state = association["state_net_guid"]
    body = roster.body(association["character_net_guid"], row, index)
    if (body and body["player_state_net_guid"] == state and body["spawned_row_ordinal"] == association["spawn_row_ordinal"]
            and roster.player_id(state, row, index) == record["player_id"]):
        return body
    return None


def _identity(row, body, side):
    return (row["actor_net_guid"], row["channel_index"], body["player_state_net_guid"],
            body["character_net_guid"], body["spawned_row_ordinal"], side)


def _detail(press, shot, sample):
    if press is None:
        return None
    stamp = press["movement_time_seconds"]
    delta = stamp * 128 - sample["timestamp"] if sample and stamp >= 0 else None
    return dict(press, age_ms=shot["time_ms"] - press["time_ms"],
                before_play=press["row_ordinal"] < shot["first_row_ordinal"], input_minus_previous_ticks=delta)


class Buttons:
    def __init__(self):
        self.edged, self.ticks, self.barriers = defaultdict(list), defaultdict(list), []

    def observe(self, record, roster):
        ordinal = (record["data_parameter"] or record["player_parameter"])["physical_row_ordinal"]
        if record["status"] != "decoded":
            self.barriers.append(ordinal)
            return record
        action = record["input"]
        if action["tag"] != 0 or action["code"] not in (0, 1):
            return None
        body = _body(record, roster, ordinal)
        if body:
            row = record["identity"]
            key = _identity(row, body, action["code"])
            data = dict(row_ordinal=ordinal, pressed=action["pressed"], time_ms=row["time_ms"], packet_id=row["packet_id"],
                        movement_time_seconds=action["movement_time_seconds"], release_batch_index=record.get("release_batch_index"))
            self.edged[key].append(data)
            self.ticks[key, row["time_ms"]].append(data)
        return dict(record, body=body)

    def at(self, shot, sample, body):
        if not body or any(body[k] != shot["firing"][k] for k in ("character_net_guid", "player_state_net_guid")):
            return None
        result = {}
        ordinal, time = shot["first_row_ordinal"], shot["time_ms"]
        for side, label in enumerate(("primary", "secondary")):
            key = _identity(shot, body, side)
            series = self.edged.get(key, ())
            stop = bisect_left(series, ordinal, key=itemgetter("row_ordinal"))
            prior = series[stop - 1] if stop else None
            if prior and (prior["time_ms"] > time or prior["packet_id"] > shot["packet_id"]
                          or bisect_left(self.barriers, ordinal) != bisect_left(self.barriers, prior["row_ordinal"])):
                prior = None
            later = self.ticks.get((key, time + 2000), ())
            result[label] = dict(previous=_detail(prior, shot, sample),
                                 same_tick=[_detail(item, shot, sample) for item in self.ticks.get((key, time), ())],
                                 plus_2s_press_row_ordinals=[item["row_ordinal"] for item in later if item["pressed"]])
        return result
