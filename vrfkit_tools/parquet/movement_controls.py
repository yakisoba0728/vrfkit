"""Independent movement-mode and crouch observations and the supported eye height model."""
from __future__ import annotations

from bisect import bisect_left

from ..wire import WireError, check_typed_column, same_coordinates, valid_window
from .export_scan import RELEASE_PREFIX
from .inventory_slots import BUILDS, LEGACY
from .parameters import witness
from .respawns import typed
from .team_state import ORDER

MODE, HELD = "ReplicatedMovementMode", "bCrouchHeld"
CHECKSUM = {HELD: 1111509696, MODE: 2666583754}
BLEND = 0.275 * 128


def field(row, roster):
    name, build = row["field_name"], roster.build
    if name not in CHECKSUM or build not in BUILDS or name == HELD and build == RELEASE_PREFIX + "12.11":
        raise WireError("movement_write_scope")
    if name == MODE:
        slot, width, column = 27 if build in LEGACY else 30, 8, "value_i64"
    else:
        slot = 51 if build.startswith(RELEASE_PREFIX + "11.") else 53 if build in LEGACY else 58
        width, column = 1, "value_bool"
    group = row["group_path"]
    opened = roster.actors.on_channel(row)
    if not opened or row["actor_net_guid"] & 1 or row["object_net_guid"] is not None or opened["class_path"] != group:
        raise WireError("movement_write_actor")
    if (not same_coordinates(row, row) or row["handle"] != slot or row["compatible_checksum"] != CHECKSUM[name]
            or roster.declared.get(group, {}).get(slot) != (name, CHECKSUM[name])):
        raise WireError("movement_write_declaration")
    raw = row["raw_bits"]
    if not valid_window(raw, row["bit_count"], width) or raw[0] >= 1 << width:
        raise WireError("movement_write_width")
    if name == MODE and raw[0] not in (0, 1, 3, 5):
        raise WireError("movement_write_mode")
    check_typed_column(row, column, "movement_write_overlay", expected=raw[0])
    return bool(raw[0]) if name == HELD else raw[0]


def hold(i, row, roster):
    try:
        typed(row, "value_bool")
        value, status = field(row, roster), "decoded"
    except WireError as exc:
        value, status = None, str(exc)
    record = dict(witness(i, row, value), status=status)
    if value is None:
        record["raw_bits_hex"] = None
    return record


def height(rows, at):
    stop = bisect_left(rows, ORDER(at), key=ORDER)
    progress, last = 0., None
    for j in range(stop):
        last = rows[j]
        next_point = rows[j + 1] if j + 1 < stop else at
        elapsed = next_point["time_ms"] - last["time_ms"]
        if (last["status"] != "decoded" or ORDER(last) >= ORDER(next_point) or elapsed < 0
                or last["packet_id"] > next_point["packet_id"]):
            return None
        ticks = round(elapsed * 128 / 1000)
        progress = min(BLEND, max(0., progress + (ticks if last["value"] else -ticks)))
    return dict(height_cm=76 - 18 * progress / BLEND, hold_writes=stop, pose_ticks=progress,
                last_hold_ordinal=last and ORDER(last), last_held=last and last["value"])
