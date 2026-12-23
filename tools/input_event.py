"""Exact InputEventData reader for the six observed variants.

This is the parameter body, including its leading bit length. A tag selects
one grammar. The fifth bit can belong to a packed reference or a code.
See docs/INPUT_EVENTS.md for the measured scope and interpretation limits.
"""
from __future__ import annotations

import math
import struct

from wire_bits import WireError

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


def decode(raw: bytes, bit_count: int) -> dict:
    """Decode one entire window, or raise WireError without a partial event."""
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
    event = {"tag": tag, "bit_length": n}
    if tag == 0 and n == 41:
        code = (payload >> 1) & 15
        seconds, = struct.unpack("<f", (payload >> 5).to_bytes(4, "little"))
        if code == 15:
            raise WireError("button_code")
        if not math.isfinite(seconds) or (seconds < 0 and seconds != -1):
            raise WireError("movement_time")
        event.update(kind="timed_button", pressed=bool(payload & 1), code=code,
                     button_hint=BUTTON_HINTS.get(code), movement_time_seconds=seconds)
    elif tag == 1 and n == 15:
        slot, item_index = (payload >> 1) & 127, payload >> 8
        if slot > 15 or item_index > 4 or (item_index and slot not in (12, 13, 14)):
            raise WireError("slot_range")
        event.update(kind="slot_button", pressed=bool(payload & 1), slot=slot, item_index=item_index)
    elif tag == 3 and n == 6 and payload in (0, 1):
        event.update(kind="jump", pressed=bool(payload))
    elif tag in (4, 8) and (n in (20, 28) or (tag == 4 and n == 12)):
        event.update(kind="equip" if tag == 4 else "relinquish",
                     item_net_guid=_item(payload, (n - 4) // 8))
        if tag == 4:
            event["trailer"] = bool(raw[-1])
    elif tag == 10 and n == 13 and payload in (1, 254, 255, 257, 510):
        event.update(kind="interaction", code=payload & 255, pressed=bool(payload >> 8))
    else:
        raise WireError("unsupported_variant")
    return event
