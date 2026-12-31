"""Small independent encoders and real, explicitly typed Parquet exports."""
from __future__ import annotations

import json
import struct
from pathlib import Path

import pyarrow as pa
import pyarrow.parquet as pq

BUILD = "++Ares-Core+release-13.11"
CLOCK = "time_ms packet_id channel_index actor_net_guid"
AXES = "spawn_x spawn_y spawn_z spawn_pitch spawn_yaw spawn_roll spawn_vx spawn_vy spawn_vz"
SCHEMAS = {
    "actors": f"{CLOCK} event:s class_path:s archetype_path:s " + " ".join(f"{k}:f" for k in AXES.split()),
    "fields": f"{CLOCK} object_net_guid group_path:s handle field_name:s compatible_checksum bit_count "
              "raw_bits:b value_i64:i value_f64:d value_bool:t value_str:s",
    "events": "id:s group:s metadata:s time1 time2 payload_size:n raw_payload:b word0 word1 "
              "payload_tag payload_name:s payload_seconds:f",
    "movement": "time_ms packet_id character_net_guid pos_x:f pos_y:f pos_z:f yaw:f pitch:f "
                "vel_x:f vel_y:f vel_z:f timestamp movement_state:u move_type:u",
    "net_guids": "net_guid path:s outer_net_guid",
    "export_groups": "ordinal path_name_index group_path:s declared_slots",
    "export_fields": "group_ordinal path_name_index slot handle compatible_checksum rendered_name:s "
                     "exported_flag:u fname_kind:u fname_base:s fname_index fname_number:n",
}


def schema(name: str) -> pa.Schema:
    types = {"s": pa.string(), "n": pa.int32(), "u": pa.uint8(), "i": pa.int64(),
             "b": pa.binary(), "f": pa.float32(), "d": pa.float64(), "t": pa.bool_(), "": pa.uint32()}
    layout = SCHEMAS[name.removeprefix("checkpoint_")]
    if name.startswith("checkpoint_"):
        layout = "checkpoint_index checkpoint_id:s " + layout
    fields = [token.partition(":") for token in layout.split()]
    return pa.schema([(key, types[kind]) for key, _, kind in fields])


def write(root: Path, name: str, rows, *, chunk: int = 1024) -> None:
    table = pa.Table.from_pylist(list(rows), schema=schema(name))
    pq.write_table(table, root / (name + ".parquet"), row_group_size=chunk)


def export(root: Path, *, checkpoints: bool = True, manifest=None, **tables) -> Path:
    root.mkdir(exist_ok=True, parents=True)
    data = {"replay_build": BUILD, "players": [], "net_field_export_groups": [], **(manifest or {})}
    (root / "manifest.json").write_bytes(json.dumps(data, allow_nan=False).encode())
    names = ["actors", "fields", "events", "movement", "net_guids"]
    if checkpoints:
        names.extend("checkpoint_" + name for name in SCHEMAS if name not in {"events", "movement"})
    for name in names:
        write(root, name, tables.pop(name, ()))
    if tables:
        raise ValueError("unknown fixture tables")
    return root


def actor(guid: int, path: str, time: int = 1, event="open", **options) -> dict:
    return {"time_ms": time, "packet_id": time, "actor_net_guid": guid, "channel_index": guid // 2,
            "class_path": path, "event": event, **options}


def field(name: str, time: int = 2, actor: int = 2, value=None, *, bits=None,
          group: str = "/Test", handle: int = 0, checksum: int | None = None, **options) -> dict:
    raw, width = bits if bits is not None else (None, 0)
    column = {bool: "value_bool", int: "value_i64", str: "value_str", float: "value_f64"}
    attrs = {} if value is None else {column[type(value)]: value}
    return {"group_path": group, "field_name": name, "actor_net_guid": actor, "channel_index": actor // 2,
            "handle": handle, "time_ms": time, "packet_id": time, "compatible_checksum": checksum,
            "bit_count": width, "raw_bits": raw, **attrs, **options}


def event(group: str, time: int, number=None, **options) -> dict:
    return {"group": group, "time1": time, "time2": time, "word0": number, "id": "",
            "metadata": "", "raw_payload": b"", "payload_size": 0, **options}


class Window:
    """Accumulate a little-endian integer independently of the production cursor."""

    def __init__(self):
        self.value = self.length = 0

    def put(self, value, width):
        self.value |= (value & ((1 << width) - 1)) << self.length
        self.length += width
        return self

    def raw(self, data, width=None):
        return self.put(int.from_bytes(data, "little"), len(data) * 8 if width is None else width)

    def packed(self, *numbers):
        for number in numbers:
            if not 0 <= number < 2**32:
                raise ValueError("packed test integer")
            for shift in range(0, max(1, number.bit_length()), 7):
                self.put((number >> shift << 1) | (number >> (shift + 7) != 0), 8)
        return self

    def done(self):
        return self.value.to_bytes((self.length + 7) // 8, "little"), self.length


def ref(value):
    return Window().packed(value).done()


def packed(layout, *values):
    raw = struct.pack("<" + layout, *values)
    return raw, len(raw) * 8


def delta(*elements):
    window = Window().packed(max((index + 1 for index, _ in elements), default=0))
    for index, leaves in elements:
        window.packed(index + 1)
        for handle, (raw, size) in leaves:
            window.packed(handle + 1, size).raw(raw, size)
        window.packed(0)
    return window.packed(0).done()
