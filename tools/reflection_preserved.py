"""Direct ActiveGameplayEffects reader for retained transport windows.

Use reflection_instances.preserved_window or InstanceReader.preserved_packet
to include the other retained families. No additive child rows are needed.
"""
from __future__ import annotations

from typing import NamedTuple

from export_scan import is_u32
from extract_gameplay_effects import ACCEPTED, BARE, SYSTEM, TAIL, TRAP, TRAP_CLASS, UNRESOLVED
from gameplay_effects import ACTIVE, CNC, CNC_SLOTS, COMPONENT, MEMBERS, Schema, decode
from reflection_schema import declares, group_fields, owned
from reflection_values import window
from wire_bits import VALUE_COLUMNS, WireError

_ROUTES = {
    (BARE, UNRESOLVED): ("cnc_h1", BARE),
    (COMPONENT, TAIL): ("rep_layout_tail", SYSTEM),
    (TRAP, UNRESOLVED): ("trap_cnc", TRAP),
    (TRAP, TAIL): ("trap_tail", TRAP),
}


class GameplayEffects(NamedTuple):
    source: str
    delta: dict


def _trap(row, opened):
    return (opened is not None and opened["event"] == "open"
            and opened["class_path"] == TRAP_CLASS
            and all(is_u32(a[k]) for a in (row, opened)
                    for k in ("packet_id", "actor_net_guid", "channel_index"))
            and opened["actor_net_guid"] == row["actor_net_guid"]
            and opened["channel_index"] == row["channel_index"]
            and opened["packet_id"] <= row["packet_id"])


def _schema(declarations):
    # A serialized handle requires an actual live bound, even in main.
    fields = group_fields(declarations, COMPONENT, 63, True)
    cnc = group_fields(declarations, CNC, CNC_SLOTS, True)
    if fields is None or cnc is None or not declares(cnc, 1, *ACTIVE):
        raise WireError("effect_declarations")
    # Python's numeric equality would also admit floating checksums.
    exact = {h: pair for h, pair in MEMBERS.items() if declares(fields, h, *pair)}
    return Schema(exact, ACTIVE, CNC_SLOTS)


def gameplay_effects(row, build, declarations, registry, opened, *, saved):
    """One original wrapped delta. An unrelated source returns None."""
    selected = _ROUTES.get((row["group_path"], row["field_name"]))
    if selected is None:
        return None
    source, component = selected
    stream = "checkpoint_fields" if saved else "fields"
    if type(saved) is not bool or build not in ACCEPTED.get((stream, source), ()):
        raise WireError("effect_scope")
    actor, obj = row["actor_net_guid"], row["object_net_guid"]
    handle = 0 if row["field_name"] == TAIL else 2**32 - 1
    if (not owned(row, True) or (actor ^ obj) & 1 or not is_u32(row["handle"])
            or row["handle"] != handle or row["compatible_checksum"] is not None
            or any(row[k] is not None for k in VALUE_COLUMNS)
            or component == TRAP and not _trap(row, opened)):
        raise WireError("effect_source")
    name, outer = registry.get(obj, (None, None))
    if name != component or not is_u32(outer) or outer != actor:
        raise WireError("effect_component")
    window(row["raw_bits"], row["bit_count"])
    delta = decode(row["raw_bits"], row["bit_count"], _schema(declarations), wrapped=True)
    for item in delta["changed_items"]:
        if (item["definition_net_guid"] not in registry
                or any(a["owner_net_guid"] not in registry for a in item["modified_attributes"])):
            raise WireError("effect_reference")
    return GameplayEffects(source, delta)
