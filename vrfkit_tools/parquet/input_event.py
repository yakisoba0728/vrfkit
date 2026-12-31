"""Bounded input variants with build-specific slot and item encodings."""
from __future__ import annotations

import math
import struct

from ..wire import WireError, valid_window
from .export_scan import SAMPLED_12_10_TO_13_00, release_builds

BUILDS = release_builds("12.08 12.09 12.10 12.11 13.00 13.01 13.02 13.04 13.05 13.06 13.08 13.09 13.10 13.11 china-13.11")
EARLY = release_builds("12.08 12.09 13.01 13.02 13.04 13.05 13.06")
LATE = release_builds("13.10 13.11")
HINTS = {0: "primary", 1: "secondary", 2: "reload", 6: "drop", 14: "crouch"}


def _slot(code, build):
    if code < 16:
        return code, 0
    if build in EARLY:
        index, slot = divmod(code, 128)
        if slot == 12 and index in (1, 2) or slot == 13 and index in (1, 2, 3):
            return slot, index
    elif build in LATE:
        index, slot = divmod(code, 256)
        if slot in (13, 14) and index in (1, 2) or (slot, index) == (14, 3) and build.endswith("-13.11"):
            return slot, index
    raise WireError("slot_range")


def _item(payload, groups):
    parts = [(payload >> (8 * index)) & 255 for index in range(groups)]
    if any(bool(v & 1) != (i + 1 < groups) for i, v in enumerate(parts)):
        raise WireError("reference_continuation")
    number = sum((part >> 1) << (7 * i) for i, part in enumerate(parts))
    if number & 1 or (number != 0 if groups == 1 else parts[-1] == 0):
        raise WireError("reference_range")
    return number


def decode(raw: bytes, width: int, build: str) -> dict:
    if build not in BUILDS:
        raise WireError("unvalidated_build")
    if not valid_window(raw, width) or not 3 <= len(raw) <= 8 or width % 8:
        raise WireError("input_width")
    n = raw[0] >> 1
    if raw[0] & 1 or n < 4 or (n + 7) // 8 != len(raw) - 2:
        raise WireError("input_length")
    # Each variant fits in at most six little-endian bytes. Check the entire
    # declared window before unpacking its fixed-width fields.
    payload = int.from_bytes(raw[1:-1], "little")
    tag = payload & 15
    if payload >> n:
        raise WireError("input_padding")
    if raw[-1] and (tag, raw[-1]) != (4, 1):
        raise WireError("input_trailer")
    event = dict(tag=tag, bit_length=n)
    if (tag, n) == (0, 41):
        pressed, code = bool(payload & 16), (payload >> 5) & 15
        seconds, = struct.unpack("<f", (payload >> 9).to_bytes(4, "little"))
        if code == 15:
            raise WireError("button_code")
        if not math.isfinite(seconds) or seconds < 0 and seconds != -1:
            raise WireError("movement_time")
        return dict(event, kind="timed_button", pressed=pressed, code=code,
                    button_hint=HINTS.get(code), movement_time_seconds=seconds)
    if (tag, n) == (1, 15):
        pressed = bool(payload & 16)
        slot, index = _slot(payload >> 5, build)
        return dict(event, kind="slot_button", pressed=pressed, slot=slot, item_index=index)
    if (tag, n) == (3, 6):
        flag = payload >> 4
        if flag in (0, 1):
            return dict(event, kind="jump", pressed=bool(flag))
    if tag in (4, 8) and (n in (20, 28) or tag == 4 and n == 12):
        if tag == 8 and build in SAMPLED_12_10_TO_13_00:
            raise WireError("unvalidated_variant")
        value = _item(payload >> 4, (n - 4) // 8)
        if tag == 4:
            return dict(event, kind="equip", item_net_guid=value, trailer=bool(raw[-1]))
        return dict(event, kind="relinquish", item_net_guid=value)
    if (tag, n) == (10, 13):
        value = payload >> 4
        if value in (1, 254, 255, 257, 510):
            return dict(event, kind="interaction", code=value & 255, pressed=bool(value >> 8))
    raise WireError("unsupported_variant")
