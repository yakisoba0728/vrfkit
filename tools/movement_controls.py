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


def _bounds(actors, actor, owner):
    start = actors.opens.get(actor)
    end = actors.closes.get(actor)
    if (not start or not actor or actor & 1 or actor in actors.conflicts or not start["class_path"]
            or end and end["channel_index"] != actors.last_channel(actor)):
        return (0, 0, 0, 0, -1, -1, 0, 0)
    path = start["class_path"]
    return (start["physical_row_ordinal"], start["channel_index"], start["packet_id"],
            start["time_ms"], end["packet_id"] if end else 0xFFFFFFFF,
            end["time_ms"] if end else 0xFFFFFFFF, path == owner, body(path))


def _woken_channels(rows, actors, key, channel):
    """The channel column, with a woken actor's rows moved to the channel in force at each row."""
    values = np.asarray(rows[key])
    for actor in np.unique(values).tolist():
        if not actors.woken(actor):
            continue
        for i in np.flatnonzero(values == actor).tolist():
            packet, time = int(rows["packet_id"][i]), int(rows["time_ms"][i])
            found = actors.at(actor, {"packet_id": packet, "time_ms": time})
            # A fragmented RPC must have started on the same channel as it
            # finished. The character sample itself is scoped to completion.
            if found and key == "actor_net_guid" and rows["initial_packet_id"][i] != packet:
                start = actors.at(actor, {"packet_id": int(rows["initial_packet_id"][i]), "time_ms": time})
                if not start or start["channel_index"] != found["channel_index"]:
                    found = None
            channel[i] = found["channel_index"] if found else -1
    return channel


def _openings(rows, actors, key, owner=None):
    """(valid, open ordinal, channel, is owner class, is body) per row."""
    # Size by unique actors in the batch, never by the largest wire GUID.
    values = np.asarray(rows[key])
    packets = rows["initial_packet_id"] if owner else rows["packet_id"]
    if len(values) and values[0] == values[-1] and np.all(values == values[0]):
        ix, channel, p0, t0, p1, t1, same, primary = _bounds(actors, int(values[0]), owner)
        valid = ((packets >= np.int64(p0)) & (rows["packet_id"] <= np.int64(p1))
                 & (rows["time_ms"] >= np.int64(t0)) & (rows["time_ms"] <= np.int64(t1)))
        n = len(values)
        channels = np.full(n, channel, dtype=np.int64)
        if actors.wakes:
            _woken_channels(rows, actors, key, channels)
        flags = np.full(n, same, dtype=bool), np.full(n, primary, dtype=bool)
        return (valid, np.full(n, ix, dtype=np.int64), channels, *flags)
    ids, which = np.unique(values, return_inverse=True)
    bounds = [_bounds(actors, actor, owner) for actor in ids.tolist()]
    ix, channel, p0, t0, p1, t1, same, primary = (
        np.asarray(bounds, dtype=np.int64).reshape(-1, 8).T)
    same, primary = same.astype(bool), primary.astype(bool)
    valid = ((packets >= p0[which]) & (rows["packet_id"] <= p1[which])
             & (rows["time_ms"] >= t0[which]) & (rows["time_ms"] <= t1[which]))
    channels = channel[which]
    if actors.wakes:
        _woken_channels(rows, actors, key, channels)
    return valid, ix[which], channels, same[which], primary[which]


def direction(rows):
    """Can the three rounding intervals contain a unit vector? Also admit neutral.

    Double the interval endpoints for integer arithmetic. A negative extreme
    word of 0 is outside the measured symmetric range. Keep centered words in
    i32 and square into i64 for the sum.
    """
    components = [rows[name].astype(np.int32) for name in wire.WORDS]
    for component in components:
        component -= 32768
    ax, ay, az = map(np.abs, components)
    length = np.square(ax, dtype=np.int64)
    length += np.square(ay, dtype=np.int64)
    length += np.square(az, dtype=np.int64)
    total = ax + ay + az
    low = 4 * (length - total) + (ax != 0) + (ay != 0) + (az != 0)
    high = 4 * (length + total) + 3
    radius = np.int64((2 * 32767) ** 2)
    valid = (low <= radius) & (high >= radius) & (ax <= 32767) & (ay <= 32767) & (az <= 32767)
    valid |= length == 0
    return valid, [v.astype(np.float32) / np.float32(32767) for v in components]


STATUSES = ("decoded", "movement_direction", "movement_header", "movement_actor")
_STATUS_NAMES = pa.array(STATUSES)
SUPPORTED_MODES = np.zeros(256, dtype=bool)
SUPPORTED_MODES[[0, 1, 3, 5]] = True


def project(start, rows, route, actors, counts, errors):
    # Deinterleave the wire records once. Reuse these contiguous columns
    # for validation, the control projections and the final Arrow arrays.
    plain = {key: np.ascontiguousarray(rows[key]) for key in PLAIN}
    flags = np.ascontiguousarray(rows["flags"])
    route.check({**plain, "flags": flags}, actors)
    active, opening, _, _, primary = _openings(plain, actors, "character_net_guid")
    present = flags & 4 != 0
    variant = plain["move_type"] == 1
    variant_flag = flags & 2 != 0
    controls, mode = plain["rotation_yaw_multiplier"], plain["unused_byte"]
    supported = variant & (plain["movement_state"] == 0)
    supported &= controls & 0xED == 0
    supported &= SUPPORTED_MODES[mode]
    unit, xyz = direction(plain)
    status = np.select([~active, ~supported, ~unit], [3, 2, 1], default=0).astype(np.uint8)
    invalid = status != 0
    no_body = invalid | ~primary

    def optional(values, missing):
        return pa.array(values, mask=missing)

    optional_byte = np.ascontiguousarray(rows["optional_byte"])
    object_net_guid = np.ascontiguousarray(rows["object_net_guid"])
    data = {
        "movement_row_ordinal": np.arange(start, start + len(rows), dtype=np.uint64),
        **plain,
        "optional_byte": optional(optional_byte, ~present),
        "object_net_guid": optional(object_net_guid, flags & 8 == 0),
        "flag48": flags & 1 != 0,
        "variant1_flag": optional(variant_flag, ~variant),
        "character_open_ordinal": optional(opening.view(np.uint64), ~active),
        "character_body": optional(primary, ~active),
        "status": _STATUS_NAMES.take(pa.array(status)),
        "movement_mode": optional(mode, invalid),
        "crouch_held": optional(controls & 2 != 0, no_body),
        "reduced_speed_flag": optional(controls & 16 != 0, no_body),
        "posture_fraction": optional(optional_byte.astype(np.float32) / np.float32(255), no_body | ~present),
        **{name: optional(a, invalid) for name, a in zip(("input_x", "input_y", "input_z"), xyz, strict=True)},
    }
    by_status = np.bincount(status, minlength=len(STATUSES))
    counts["moves"] += len(rows)
    counts["rejected_moves"] += len(rows) - int(by_status[0])
    for name, mask in (
        ("body_moves", active & primary),
        ("partial_moves", plain["initial_packet_id"] != plain["packet_id"]),
        ("optional_bytes", present), ("variant_flags", variant_flag),
        ("neutral_inputs", ~invalid & (xyz[0] == 0) & (xyz[1] == 0) & (xyz[2] == 0)),
        ("vertical_inputs", ~invalid & (xyz[2] != 0)),
    ):
        counts[name] += int(np.count_nonzero(mask))
    for i, n in enumerate(by_status):
        if i and n:
            errors[STATUSES[i]] += int(n)
    return pa.record_batch([pa.array(data[f.name], type=f.type) for f in SCHEMA], schema=SCHEMA)
