"""Movement controller declarations and per-sample control evidence.

The low-level wire names are historical. Reject an unsupported route before
interpreting it. Keep every sample and the raw words even for a local mismatch.
"""
from __future__ import annotations

from dataclasses import dataclass

import numpy as np
import pyarrow as pa

from inventory_slots import BUILDS, LEGACY
import movement_wire as wire
from wire_bits import WireError

PREFIX = "++Ares-Core+release-"
EARLY = {PREFIX + "11." + s for s in ("06", "07", "08", "09", "10")}
JANUS = LEGACY | {PREFIX + "12." + s for s in ("04", "05", "06")}
RPC = "ReplaysClientReceiveRemoteCharacterUpdatesSingleArrayNoAutonomous"
ARGS = "/Script/ShooterGame.ReplayPlayerController:" + RPC
SLOTS = {1: ("RemoteCharacterUpdates", 3517287995), 2: ("ShooterCharacterNetGuidValue", 1346155746),
         3: ("ComponentDataStream", 639077222)}
FAST = {0: ("bIsReplayFastForwardImportant", 3506147445)}

# The companion can be joined back by file order or explicit physical ordinal.
# Avoid duplicating the eight floating-point columns already in movement.parquet.
PLAIN = (*wire.INTS, *wire.BYTES, *wire.RAW[:2], *wire.WORDS, *wire.SOURCE[:3], "bunch_index", *wire.CONTEXT)
SCHEMA = pa.schema([
    ("movement_row_ordinal", pa.uint64()),
    *((k, pa.from_numpy_dtype(wire.ROW[k])) for k in PLAIN),
    ("optional_byte", pa.uint8()), ("object_net_guid", pa.uint32()),
    ("flag48", pa.bool_()), ("variant1_flag", pa.bool_()),
    ("character_open_ordinal", pa.uint64()), ("character_body", pa.bool_()),
    ("status", pa.string()), ("movement_mode", pa.uint8()), ("crouch_held", pa.bool_()),
    ("reduced_speed_flag", pa.bool_()), ("posture_fraction", pa.float32()),
    ("input_x", pa.float32()), ("input_y", pa.float32()), ("input_z", pa.float32()),
])


@dataclass(frozen=True)
class Route:
    owner: str
    handle: int

    @classmethod
    def read(cls, build, groups):
        if build not in BUILDS:
            raise WireError("unvalidated_build")
        base = "BaseJanusController" if build in JANUS else "BaseReplayController"
        path = f"/Game/Characters/_Core/{base}.{base}_C"
        handle = 2 if build in EARLY else 3
        matches = [(g, i, crc) for g, slots in groups.items() for i, (name, crc) in slots.items() if name == RPC]
        if (matches != [(path + "_ClassNetCache", handle, 1292596038)]
                or groups.get(ARGS) not in (SLOTS, FAST | SLOTS)):
            raise WireError("movement_declaration")
        return cls(path, handle)

    def check(self, rows, actors):
        """Require the controller to exist from first to completion packet."""
        valid, _, channel, owner, _ = _openings(rows, actors, "actor_net_guid", self.owner)
        if not np.all(valid & owner & (rows["channel_index"] == channel)
                      & (rows["flags"] & 8 == 0) & (rows["rpc_handle"] == self.handle)):
            raise WireError("movement_controller")


def body(path):
    """Match the character's primary class, excluding alternate forms and pawns."""
    if not path or not path.startswith("/Game/Characters/"):
        return False
    name = path.split("/")[3]
    return bool(name) and path == f"/Game/Characters/{name}/{name}_PC.{name}_PC_C"


def _openings(rows, actors, key, owner=None):
    # Size by unique actors in the batch, never by the largest wire GUID.
    ids, which = np.unique(rows[key], return_inverse=True)
    bounds = []
    for actor in ids.tolist():
        start = actors.opens.get(actor)
        end = actors.closes.get(actor)
        if (not start or not actor or actor & 1 or actor in actors.conflicts or not start["class_path"]
                or end and end["channel_index"] != start["channel_index"]):
            bounds.append((0, 0, 0, 0, -1, -1, 0, 0))
            continue
        path = start["class_path"]
        bounds.append((start["physical_row_ordinal"], start["channel_index"], start["packet_id"],
                       start["time_ms"], end["packet_id"] if end else 0xFFFFFFFF,
                       end["time_ms"] if end else 0xFFFFFFFF, path == owner, body(path)))
    ix, channel, p0, t0, p1, t1, same, primary = np.asarray(bounds, dtype=np.int64).reshape(-1, 8).T
    packets = rows["initial_packet_id"] if owner else rows["packet_id"]
    valid = ((packets >= p0[which]) & (rows["packet_id"] <= p1[which])
             & (rows["time_ms"] >= t0[which]) & (rows["time_ms"] <= t1[which]))
    return valid, ix[which], channel[which], same[which].astype(bool), primary[which].astype(bool)


def direction(rows):
    """Can the three rounding intervals contain a unit vector? Also admit neutral.

    Double the interval endpoints for integer arithmetic. A negative extreme
    word of 0 is outside the measured symmetric range. Use i64 for the sum.
    """
    components = [rows[name].astype(np.int64) - 32768 for name in wire.WORDS]
    x, y, z = (abs(v) for v in components)
    length = x*x + y*y + z*z
    low = 4 * (length - x - y - z) + (x != 0) + (y != 0) + (z != 0)
    high = 4 * (length + x + y + z) + 3
    radius = (2 * 32767) ** 2
    valid = (length == 0) | ((low <= radius) & (high >= radius)
                            & (x <= 32767) & (y <= 32767) & (z <= 32767))
    return valid, [v.astype(np.float32) / np.float32(32767) for v in components]


STATUSES = ("decoded", "movement_direction", "movement_header", "movement_actor")


def project(start, rows, route, actors, counts, errors):
    route.check(rows, actors)
    active, opening, _, _, primary = _openings(rows, actors, "character_net_guid")
    flags = rows["flags"]
    present = flags & 4 != 0
    variant = rows["move_type"] == 1
    controls, mode = rows["rotation_yaw_multiplier"], rows["unused_byte"]
    supported = (variant & (rows["movement_state"] == 0) & (controls & 0xED == 0)
                 & np.isin(mode, [0, 1, 3, 5]))
    unit, xyz = direction(rows)
    status = np.select([~active, ~supported, ~unit], [3, 2, 1], default=0).astype(np.uint8)
    invalid = status != 0
    no_body = invalid | ~primary

    def optional(values, missing):
        return pa.array(values, mask=missing)

    data = {
        "movement_row_ordinal": np.arange(start, start + len(rows), dtype=np.uint64),
        **{key: rows[key] for key in PLAIN},
        "optional_byte": optional(rows["optional_byte"], ~present),
        "object_net_guid": optional(rows["object_net_guid"], flags & 8 == 0),
        "flag48": flags & 1 != 0,
        "variant1_flag": optional(flags & 2 != 0, ~variant),
        "character_open_ordinal": optional(opening.astype(np.uint64), ~active),
        "character_body": optional(primary, ~active),
        "status": pa.array(STATUSES).take(pa.array(status)),
        "movement_mode": optional(mode, invalid),
        "crouch_held": optional(controls & 2 != 0, no_body),
        "reduced_speed_flag": optional(controls & 16 != 0, no_body),
        "posture_fraction": optional(rows["optional_byte"].astype(np.float32) / np.float32(255), no_body | ~present),
        **{name: optional(a, invalid) for name, a in zip(("input_x", "input_y", "input_z"), xyz, strict=True)},
    }
    counts["moves"] += len(rows)
    for name, mask in (
        ("rejected_moves", invalid), ("body_moves", active & primary),
        ("partial_moves", rows["initial_packet_id"] != rows["packet_id"]),
        ("optional_bytes", present), ("variant_flags", flags & 2 != 0),
        ("neutral_inputs", ~invalid & (xyz[0] == 0) & (xyz[1] == 0) & (xyz[2] == 0)),
        ("vertical_inputs", ~invalid & (xyz[2] != 0)),
    ):
        counts[name] += int(np.count_nonzero(mask))
    for i, n in enumerate(np.bincount(status)):
        if i and n:
            errors[STATUSES[i]] += int(n)
    return pa.record_batch([pa.array(data[f.name], type=f.type) for f in SCHEMA], schema=SCHEMA)
