"""Hand-encoded movement reader records, independent of the reader dtype."""
from __future__ import annotations

import io
import struct

import pyarrow as pa
import pyarrow.parquet as pq

BUILD = "++Ares-Core+release-13.05"
HEADER = b"VRFMOV02" + struct.pack("<H", len(BUILD)) + BUILD.encode()
MOVE = (80, 10, 200, 40, 1., -2., 3., 45., 90., 1., -0., 0., 0, 1)
WIRE = (18, 1, 7, 13, 32_769, 65_535, 32_768)
SOURCE = (9, 22, 34, 0, (1 << 49) + 9, 3, 49, 1, 0, 1, 7, 0, 2)
NAMES = ("time_ms packet_id character_net_guid timestamp pos_x pos_y pos_z yaw pitch "
         "vel_x vel_y vel_z movement_state move_type").split()
TYPES = [pa.uint32()] * 4 + [pa.float32()] * 8 + [pa.uint8()] * 2
COUNTS = {"movement_rpc_errors": 0, "movement_component_streams": 2,
          "movement_component_complete": 2, "movement_component_errors": 0, "movement_component_empty": 0,
          "movement_component_envelopes": 2, "movement_component_payload_bytes": 77,
          "movement_component_unused_bits": 9, "movement_component_input_headers": 2,
          "movement_component_discrepancy_headers": 1,
          "movement_skipped_properties": 0, "movement_skipped_property_bits": 0,
          "movement_fast_forward_flags": 3}


def manifest(n=1):
    return {"replay_build": BUILD, "quality": {"movement_rows": n, "content_blocks_lost": 0, "sink": dict(COUNTS)}}


def row(move=MOVE, wire=WIRE, source=SOURCE):
    return struct.pack("<4I8f6B3H4IQ8I", *move, *wire, *source)


def footer(n=1):
    return b"VRFEND02" + struct.pack("<15Q", n, 0, *COUNTS.values())


def table(root, moves=(MOVE,), *, swap=None, group_size=None):
    values = {name: pa.array([m[i] for m in moves], type=kind)
              for i, (name, kind) in enumerate(zip(NAMES, TYPES, strict=True))}
    values.update(swap or {})
    pq.write_table(pa.table(values), root / "movement.parquet", row_group_size=group_size)


class Reader:
    def __init__(self, data=None, status=0):
        self.stdout = io.BytesIO(HEADER + row() + footer() if data is None else data)
        self.status = status
        self.terminated = False

    def __enter__(self):
        return self

    def __exit__(self, *args):
        self.stdout.close()

    def wait(self):
        return self.status

    def terminate(self):
        self.terminated = True
