"""Main-stream field evidence for the gameplay effect joins."""
from __future__ import annotations

import json

from inventory_slots import reference
from wire_bits import WireError

REFERENCES = {"Owner": (11, 1022089157), "Instigator": (13, 220456479)}


def actor_ref(row, declared):
    name = row["field_name"]
    h, checksum = REFERENCES[name]
    if (row["object_net_guid"] is not None or row["handle"] != h
            or row["compatible_checksum"] != checksum
            or declared.get(row["group_path"], {}).get(h) != (name, checksum)):
        raise WireError("actor_reference_identity")
    return reference(row["raw_bits"], row["bit_count"], row["value_i64"])


def witness(row, ordinal, value):
    """Self-contained main-stream write. Preserve a literal null reference (0)."""
    return {"physical_row_ordinal": ordinal, "value": value,
            "raw_bits_hex": row["raw_bits"].hex() if row["raw_bits"] is not None else None,
            **{k: row[k] for k in ("time_ms", "packet_id", "channel_index", "actor_net_guid",
                                  "object_net_guid", "group_path", "field_name", "handle",
                                  "compatible_checksum", "bit_count")}}


def write_line(output, value):
    output.write(json.dumps(value, separators=(",", ":"), allow_nan=False) + "\n")
