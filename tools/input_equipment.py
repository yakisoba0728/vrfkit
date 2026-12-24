"""Strict independent lookup over measured NewCurrentEquippable writes."""
from __future__ import annotations

from bisect import bisect_left

from inventory_slots import BUILDS, INVENTORY, SHIFTED, reference
from wire_bits import WireError

EQUIP = "NewCurrentEquippable"
CHECKSUM = 3387035138
COMPONENT = "InventoryComponent"

BUILD = "input_equipment_build"
DECLARATION = "input_equipment_declaration"
IDENTITY = "input_equipment_identity"
COLUMNS = "input_equipment_columns"
ORDER = "input_equipment_order"
ROW = "input_equipment_row"
ACTOR = "input_equipment_actor"
COMPONENT_ID = "input_equipment_component"
REFERENCE = "input_equipment_reference"
MONOTONIC = "input_equipment_monotonic"


class Equipment:
    """Validate every candidate write and retain per-actor physical order."""

    def __init__(self, build, declared, actors, registry, rows):
        if not isinstance(build, str) or build not in BUILDS:
            raise WireError(BUILD)
        handle = 22 if build in SHIFTED else 21
        try:
            declared_ok = declared.get(INVENTORY, {}).get(handle) == (EQUIP, CHECKSUM)
        except (AttributeError, TypeError):
            raise WireError(DECLARATION) from None
        if not declared_ok:
            raise WireError(DECLARATION)

        series = {}
        clears = total = 0
        previous = None
        last = {}
        for item in rows:
            try:
                ordinal, row = item
            except (TypeError, ValueError):
                raise WireError(ROW) from None
            if type(ordinal) is not int or ordinal < 0:
                raise WireError(ORDER)
            if previous is not None and ordinal <= previous:
                raise WireError(ORDER)
            previous = ordinal
            if not isinstance(row, dict):
                raise WireError(ROW)

            value = row.get("value_i64")
            if value is not None and type(value) is not int:
                raise WireError(COLUMNS)
            if any(row.get(col) is not None for col in ("value_f64", "value_bool", "value_str")):
                raise WireError(COLUMNS)

            group, name = row.get("group_path"), row.get("field_name")
            row_handle, checksum = row.get("handle"), row.get("compatible_checksum")
            if (type(group) is not str or type(name) is not str or type(row_handle) is not int
                    or type(checksum) is not int or group != INVENTORY or name != EQUIP
                    or row_handle != handle or checksum != CHECKSUM):
                raise WireError(IDENTITY)

            actor = row.get("actor_net_guid")
            if type(actor) is not int or actor <= 0 or actor & 1:
                raise WireError(ACTOR)
            time_ms, packet_id = row.get("time_ms"), row.get("packet_id")
            channel = row.get("channel_index")
            if (type(time_ms) is not int or type(packet_id) is not int
                    or type(channel) is not int or time_ms < 0 or packet_id < 0 or channel < 0):
                raise WireError(ROW)
            opened = actors.at(actor, row)
            if not opened or opened.get("channel_index") != channel:
                raise WireError(ACTOR)

            obj = row.get("object_net_guid")
            if type(obj) is not int or obj <= 0 or obj & 1:
                raise WireError(COMPONENT_ID)
            try:
                registration = registry.get(obj)
            except AttributeError:
                raise WireError(COMPONENT_ID) from None
            if registration != (COMPONENT, actor):
                raise WireError(COMPONENT_ID)

            raw, width = row.get("raw_bits"), row.get("bit_count")
            if type(raw) is not bytes or type(width) is not int or width <= 0:
                raise WireError(REFERENCE)
            try:
                item_guid = reference(raw, width, value)
            except (WireError, TypeError, ValueError):
                raise WireError(REFERENCE) from None
            if item_guid == 0:
                if width != 8:
                    raise WireError(REFERENCE)
            elif item_guid & 1 or width not in (16, 24):
                raise WireError(REFERENCE)

            prior = last.get(actor)
            if prior is not None and (time_ms < prior[0] or packet_id < prior[1]):
                raise WireError(MONOTONIC)
            last[actor] = (time_ms, packet_id)

            ordinals, writes = series.setdefault(actor, ([], []))
            ordinals.append(ordinal)
            writes.append({
                "physical_row_ordinal": ordinal,
                "time_ms": time_ms,
                "packet_id": packet_id,
                "actor_net_guid": actor,
                "object_net_guid": obj,
                "item_net_guid": item_guid,
                "raw_bits_hex": raw.hex(),
                "bit_count": width,
            })
            total += 1
            if item_guid == 0:
                clears += 1

        self.count = total
        self.clears = clears
        self._series = series

    def bracket(self, actor, ordinal):
        entry = self._series.get(actor)
        if not entry:
            return None, None
        ordinals, writes = entry
        i = bisect_left(ordinals, ordinal)
        before = writes[i - 1] if i else None
        if i < len(ordinals) and ordinals[i] == ordinal:
            i += 1
        after = writes[i] if i < len(ordinals) else None
        return before, after
