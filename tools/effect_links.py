"""Main-stream field evidence for the gameplay effect joins."""
from __future__ import annotations

# Retain this import for callers using effect_links.write_line.
from atomic_io import write_line as write_line
from inventory_slots import reference
from wire_bits import InputError, WireError, raw_hex

REFERENCES = {"Owner": (11, 1022089157), "Instigator": (13, 220456479)}


def _private(row):
    # A damaged name can route account bytes to an unrelated reader's
    # rejection log. Check the original slot as well as the name. Cast
    # locations and slot numbers are separate, public scalar writes.
    group = row["group_path"]
    handle = row["handle"]
    name = row["field_name"] or ""
    if name in ("UniqueId", "Subject", "AbilityCastsThisRound", "Rounds"):
        return True
    if group is None:
        return False
    if not isinstance(group, str):
        raise InputError("invalid witness group path")
    return (group.endswith("PlayerState_C") and handle in (20, 23)
            or group.endswith(".Comp_AbilityStatisticsReplicator_C") and handle in (2, 3)
            or group.endswith(".Bomb_CombatReportComponent_C") and handle in (2, 4, 10, 11))


def actor_ref(row, declared):
    name = row["field_name"]
    h, checksum = REFERENCES[name]
    if (row["object_net_guid"] is not None or type(row["handle"]) is not int or row["handle"] != h
            or type(row["compatible_checksum"]) is not int or row.get("other_typed")
            or row["compatible_checksum"] != checksum
            or declared.get(row["group_path"], {}).get(h) != (name, checksum)):
        raise WireError("actor_reference_identity")
    return reference(row["raw_bits"], row["bit_count"], row["value_i64"])


def witness(row, ordinal, value):
    """Self-contained main-stream write. Preserve a literal null reference (0)."""
    record = {"physical_row_ordinal": ordinal,
              **{k: row[k] for k in ("time_ms", "packet_id", "channel_index", "actor_net_guid",
                                    "object_net_guid", "group_path", "field_name", "handle",
                                    "compatible_checksum", "bit_count")}}
    if _private(row):
        return dict(record, value=None, raw_bits_hex=None, redacted=True)
    return dict(record, value=value, raw_bits_hex=raw_hex(row["raw_bits"]))
