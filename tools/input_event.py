"""Exact InputEventData reader for the six observed variants.

This is the parameter body, including its leading bit length. A tag selects
one grammar. The fifth bit can belong to a packed reference or a code.
See docs/INPUT_EVENTS.md for the measured scope and interpretation limits.
"""
from __future__ import annotations

import math
import struct

from wire_bits import WireError

BUILDS = frozenset(f"++Ares-Core+release-{s}" for s in (
    "12.08", "12.09", "12.10", "12.11", "13.00", "13.01", "13.02", "13.04",
    "13.05", "13.06", "13.08", "13.09", "13.10", "13.11", "china-13.11"))
NO_RELINQUISH = frozenset(f"++Ares-Core+release-{s}" for s in ("12.10", "12.11", "13.00"))
EARLY_SELECTION = frozenset(f"++Ares-Core+release-{s}" for s in (
    "12.08", "12.09", "13.01", "13.02", "13.04", "13.05", "13.06"))
LATE_SELECTION = frozenset(f"++Ares-Core+release-{s}" for s in ("13.10", "13.11"))

# These are input associations. A press is never evidence of a completed
# action. In particular primary can be an ability, melee or gun input.
BUTTON_HINTS = {0: "primary", 1: "secondary", 2: "reload", 6: "drop", 14: "crouch"}


def _item(value, groups):
    guid = 0
    for index in range(groups):
        if (value & 1) != (index + 1 < groups):
            raise WireError("reference_continuation")
        guid |= ((value >> 1) & 127) << (index * 7)
        value >>= 8
    if guid & 1 or (groups == 1 and guid) or (groups > 1 and guid < 1 << (7 * (groups - 1))):
        raise WireError("reference_range")
    return guid


def _selection(word, build):
    # Adjacent non-null equips identify the selected MultiContents element.
    # The same ten bits can mean slot 13 item 2 or slot 13 item 1.
    if word <= 15:
        return word, 0
    if build in EARLY_SELECTION:
        index, slot = divmod(word, 128)
        if (slot == 12 and index in (1, 2)) or (slot == 13 and 1 <= index <= 3):
            return slot, index
    elif build in LATE_SELECTION:
        index, slot = divmod(word, 256)
        if slot in (13, 14) and index in (1, 2):
            return slot, index
    raise WireError("slot_range")


def decode(raw: bytes, bit_count: int, build: str) -> dict:
    """Decode one entire window, or raise WireError without a partial event."""
    if build not in BUILDS:
        raise WireError("unvalidated_build")
    if (not isinstance(raw, bytes) or type(bit_count) is not int or not 3 <= len(raw) <= 8
            or bit_count != len(raw) * 8):
        raise WireError("input_width")
    n = raw[0] >> 1
    if raw[0] & 1 or (n + 7) // 8 + 2 != len(raw) or n < 4:
        raise WireError("input_length")
    data = int.from_bytes(raw[1:-1], "little")
    tag, payload = data & 15, data >> 4
    if data >> n:
        raise WireError("input_padding")
    if raw[-1] and (tag != 4 or raw[-1] != 1):
        raise WireError("input_trailer")
    if tag == 0 and n == 41:
        code = (payload >> 1) & 15
        seconds, = struct.unpack("<f", (payload >> 5).to_bytes(4, "little"))
        if code == 15:
            raise WireError("button_code")
        if not math.isfinite(seconds) or (seconds < 0 and seconds != -1):
            raise WireError("movement_time")
        return {"tag": tag, "bit_length": n, "kind": "timed_button", "pressed": bool(payload & 1),
                "code": code, "button_hint": BUTTON_HINTS.get(code), "movement_time_seconds": seconds}
    if tag == 1 and n == 15:
        slot, item_index = _selection(payload >> 1, build)
        return {"tag": tag, "bit_length": n, "kind": "slot_button", "pressed": bool(payload & 1),
                "slot": slot, "item_index": item_index}
    if tag == 3 and n == 6 and payload in (0, 1):
        return {"tag": tag, "bit_length": n, "kind": "jump", "pressed": bool(payload)}
    if tag in (4, 8) and (n in (20, 28) or (tag == 4 and n == 12)):
        if tag == 8 and build in NO_RELINQUISH:
            raise WireError("unvalidated_variant")
        event = {"tag": tag, "bit_length": n, "kind": "equip" if tag == 4 else "relinquish",
                 "item_net_guid": _item(payload, (n - 4) // 8)}
        if tag == 4:
            event["trailer"] = bool(raw[-1])
        return event
    if tag == 10 and n == 13 and payload in (1, 254, 255, 257, 510):
        return {"tag": tag, "bit_length": n, "kind": "interaction",
                "code": payload & 255, "pressed": bool(payload >> 8)}
    raise WireError("unsupported_variant")
