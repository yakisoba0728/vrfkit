"""Main-stream field evidence for the gameplay effect joins."""
from __future__ import annotations

import pyarrow as pa
import pyarrow.compute as pc

# Retain this import for callers using effect_links.write_line.
from atomic_io import write_line as write_line
from export_scan import is_u32
from inventory_slots import reference
from wire_bits import (FIELD_IDENTITY, InputError, WireError, has_other_typed, pack_u32_keys,
                       raw_hex, same_coordinates, text_mask, uint32_column)

REFERENCES = {"Owner": (11, 1022089157), "Instigator": (13, 220456479)}


def witness_mask(queries, column, labels):
    """Select matching actor and tick pairs without overlap or a signed cast."""
    keys = set()
    for actor, tick in queries:
        if not is_u32(actor) or not is_u32(tick):
            raise InputError("invalid actor or time in witness query")
        keys.add((actor << 32) | tick)
    wanted = pa.array(sorted(keys), pa.uint64())
    names = pa.array(sorted(labels))

    def mask(batch):
        packed = pack_u32_keys(*(uint32_column(batch[name], name, "fields")
                                 for name in ("actor_net_guid", "time_ms")))
        return pc.and_(pc.is_in(packed, wanted), text_mask(batch, column, pc.is_in, names))

    return mask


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
    if (row["object_net_guid"] is not None or not same_coordinates(row, row) or has_other_typed(row)
            or row["handle"] != h or row["compatible_checksum"] != checksum
            or declared.get(row["group_path"], {}).get(h) != (name, checksum)):
        raise WireError("actor_reference_identity")
    return reference(row["raw_bits"], row["bit_count"], row["value_i64"])


def witness(row, ordinal, value):
    """Self-contained main-stream write. Preserve a literal null reference (0)."""
    record = {"physical_row_ordinal": ordinal,
              **{k: row[k] for k in FIELD_IDENTITY}}
    if _private(row):
        return dict(record, value=None, raw_bits_hex=None, redacted=True)
    return dict(record, value=value, raw_bits_hex=raw_hex(row["raw_bits"]))
