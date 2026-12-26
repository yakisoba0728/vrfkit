"""Decode EffectManagerComponent.ServerActiveEffects in one export scope.

The stream contains a separate replicated array for an actor's initial state.
A later checkpoint is an independent observation. A missing member in a
checkpoint item must stay absent even when a main play names the same ID.
"""
from __future__ import annotations

import continuous_effects as effects
import continuous_values as payload
from inventory_slots import BUILDS, reference
from wire_bits import (InputError, WireError, check_typed_column, field_scope, parse_array,
                       same_array_source, same_coordinates, valid_window)

ROOT = "ServerActiveEffects"
PARENT = (ROOT, 3301618856)
IDS = (("EffectID", 1129645208), ("SourceID", 1889256837))
SLOTS = {
    5: ("bLocalEffect", 188844999), 6: ("bTransient", 1050480628), 7: ("EffectType", 3979845188),
    8: ("WaitOnReplicationActor", 379828422), 9: ("FloatValues", 3597032544),
    13: ("VectorValues", 3133045507), 17: ("ObjectValues", 865691585),
    29: ("249", 4117640325), 30: ("Translation", 2319708401), 31: ("Scale3D", 1718874636),
    32: ("Socket", 1606293411), 33: ("StartTimeStamp", 3801979459), 34: ("AllianceFilter", 4140995033),
}
INNER = {9: (("58", 68903861), ("Float", 400309560)), 13: (("58", 3075005098), ("59", 1853709313)),
         17: (("58", 2655104283), ("100", 2185215010))}
CORE = {"EffectID", "EffectType", "StartTimeStamp"}
FULL = CORE | {"SourceID", "bLocalEffect", "bTransient", "WaitOnReplicationActor", "249", "Translation",
               "Scale3D", "Socket", "AllianceFilter"}
SPARSE_FIRST = CORE | {"SourceID", "FloatValues", "ObjectValues", "AllianceFilter"}
PROJECTIONS = {**effects.PROJECTIONS, "Socket": "value_str", "StartTimeStamp": "value_f64", "EffectType": "value_i64"}


def manager(row, registry, actors, label="EffectManager"):
    actor, obj = row["actor_net_guid"], row["object_net_guid"]
    opened = actors.at(actor, row)
    if (not opened or opened["channel_index"] != row["channel_index"] or not obj or obj == actor
            or obj % 2 != actor % 2 or registry.get(obj) != (label, actor)):
        raise WireError("effect_state_manager")
    return {"manager_net_guid": obj, "target_net_guid": actor,
            "target_class": opened["class_path"], "target_open_ordinal": opened["physical_row_ordinal"]}


def tagged(tags, row, kind, head, *, checkpoint=False, update=False):
    """Read each observed pair, rejecting unknown and duplicate tag names."""
    result = {}
    for tag, value in payload.pairs(kind, row["raw_bits"], row["bit_count"], row["value_str"],
                                    head=head, limit=8, allow_empty=checkpoint):
        name, crc = tags.get(tag, ("", None))
        extra = (update and ((kind == "FloatValues" and name in ("Gameplay.HasBomb", "Gameplay.NonVerbalComm"))
                             or (kind == "VectorValues" and name == "248")))
        ammo = kind == "FloatValues" and name == "FiringState.AmmoRemaining"
        if crc != 0 or name in result or not (extra or ammo or name == "FXC" or name.startswith("FXC.")):
            raise WireError("effect_state_tag")
        result[name] = value
    return result


class Decoder:
    def __init__(self, build, declared, registry, actors, *, checkpoint_index=None, declared_slots=None):
        self.build, self.registry, self.actors = build, registry, actors
        self.scope, self.size = checkpoint_index, declared_slots
        self.members = declared.get(effects.BASE, {})
        self.tags = declared.get(effects.TAGS, {})
        ids = reversed(IDS) if build in effects.SOURCE_FIRST else IDS
        self.slots = SLOTS | dict(enumerate(ids, 3))

    def _members(self, rows, parent):
        try:
            n, count, leaves = parse_array(parent["raw_bits"], parent["bit_count"], self.slots, canonical=True)
        except InputError as error:
            raise WireError("effect_state_array") from error
        if n != count or (not n and self.scope is None) or len(leaves) != len(rows) - 1:
            raise WireError("effect_state_size")
        first = rows[0][0]
        if rows[-1][0] != first + len(leaves):
            raise WireError("effect_state_ordinal")
        result = [{} for _ in range(n)]
        prev, last = -1, -1
        for k, ((index, h, w, raw), (i, row)) in enumerate(zip(leaves, rows[:-1], strict=True)):
            if index != prev + 1 and (index != prev or h <= last):
                raise WireError("effect_state_order")
            prev, last = index, h
            entry = self.slots[h]
            # Two 13.05 checkpoints declare VectorValues but neither of its
            # children. The parent contains only the zero length and terminator.
            children = INNER.get(h, ())
            if (self.scope is not None and h == 13 and w == 16 and raw == b"\0\0"
                    and 14 not in self.members and 15 not in self.members):
                children = ()
            if (self.members.get(h) != entry or
                    any(self.members.get(h + j) != sig for j, sig in enumerate(children, 1))):
                raise WireError("effect_state_declaration")
            name = entry[0]
            if (i != first + k or not same_array_source(row, parent)
                    or row["handle"] != h or row["field_name"] != f"{ROOT}[{index}].{name}"
                    or row["compatible_checksum"] is not None or not valid_window(row["raw_bits"], row["bit_count"], w)
                    or row["raw_bits"] != raw):
                raise WireError("effect_state_child")
            check_typed_column(row, PROJECTIONS[name], "effect_state_projection")
            result[index][name] = row
        return result

    def _decode_item(self, index, members):
        checkpoint = self.scope is not None
        needed = CORE if checkpoint and index else FULL
        # Eleven 13.04 checkpoints omit the first item's flags and transform.
        # The tagged arrays are both present, including explicit empty arrays.
        sparse = (checkpoint and index == 0 and self.build == effects.PREFIX + "13.04"
                  and members.keys() == SPARSE_FIRST)
        if not sparse and not needed <= members.keys():
            raise WireError("effect_state_missing")
        number = payload.scalar(members["EffectID"], "<q", "value_i64")
        sec = payload.scalar(members["StartTimeStamp"], "<f", "value_f64")
        if number <= 0 or sec <= 0:
            raise WireError("effect_state_id_or_time")
        source = None
        if row := members.get("SourceID"):
            # Checkpoint-only effects also use the zero FName index on newer builds.
            indexed = self.build in effects.INDEXED_SOURCE or (checkpoint and number == 1)
            source = payload.source(row, indexed)
        wait = None
        if row := members.get("WaitOnReplicationActor"):
            wait = reference(row["raw_bits"], row["bit_count"], row["value_i64"])
        local = bool(payload.small(members["bLocalEffect"], 1, "value_bool")) if "bLocalEffect" in members else None
        transient = bool(payload.small(members["bTransient"], 1, "value_bool")) if "bTransient" in members else None
        alliance = payload.small(members["AllianceFilter"], 3, "value_i64") if "AllianceFilter" in members else None
        if transient or wait or alliance not in (None, 0, 3):
            raise WireError("effect_state_flags")

        def values(h):
            name = SLOTS[h][0]
            if name in members:
                return tagged(self.tags, members[name], name, h + 1, checkpoint=checkpoint)
            return None

        return {"index": index, **effects.container(self.registry, members["EffectType"]),
                "effect_id": number, "source_id": source, "local": local, "transient": transient,
                "wait_on_actor_net_guid": wait, "start_time_stamp": sec, "alliance_filter": alliance,
                "socket": payload.name(members["Socket"]) if "Socket" in members else None,
                "transform": {k: payload.transform(members[k]) for k in ("249", "Translation", "Scale3D") if k in members},
                "floats": values(9), "vectors": values(13), "objects": values(17)}

    def decode(self, rows):
        if not rows or self.build not in BUILDS:
            raise WireError("effect_state_build_or_rows")
        last, parent = rows[-1]
        if parent["object_net_guid"] and parent["object_net_guid"] == parent["actor_net_guid"]:
            raise WireError("effect_state_manager")
        if (not field_scope(parent, self.scope) or not same_coordinates(parent, parent)
                or (self.scope is not None and self.size != 37)
                or parent["group_path"] != effects.BASE or parent["handle"] != 2 or self.members.get(2) != PARENT
                or (parent["field_name"], parent["compatible_checksum"]) != PARENT):
            raise WireError("effect_state_parent")
        check_typed_column(parent, None, "effect_state_projection")
        origin = manager(parent, self.registry, self.actors)
        items = []
        start = rows[0][0]
        for index, values in enumerate(self._members(rows, parent)):
            item = self._decode_item(index, values)
            items.append({**item, "first_row_ordinal": start, "last_row_ordinal": start + len(values) - 1})
            start += len(values)
        return {**origin, "parent_row_ordinal": last, "items": items}
