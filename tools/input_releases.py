"""Recognize contiguous release batches without replacing individual calls."""
from __future__ import annotations

import struct

from inventory_slots import SHIFTED

# These timed buttons never have a press in the measured captures. The
# surrounding timed releases and the slots with presses can be sparse.
CORE = frozenset((4, 5, 7, 8, 9, 10, 11, 12, 13))
EXTENDED = frozenset((6, 11, 12, 15))
NO_COMPACT = {"++Ares-Core+release-12.10", "++Ares-Core+release-13.00"}
KEYS = ("time_ms", "actor_net_guid", "object_net_guid", "channel_index", "group_path")


def _symbol(record):
    event = record["input"]
    if not event or event.get("pressed") is not False:
        return None
    tag = event["tag"]
    if tag == 0:
        return tag, event["code"]
    if tag == 1 and not event["item_index"]:
        return tag, event["slot"]
    if tag == 3 or (tag == 10 and event["code"] == 255):
        return tag, 0
    return None


def _follows(pending, symbol, record):
    if symbol is None:
        return False
    previous, before = pending[-1]
    # Later builds can send one additional slot zero after slot 15.
    if symbol <= previous and (previous, symbol) != ((1, 15), (1, 0)):
        return False
    if len(pending) > 1 and pending[-2][0] == (1, 15) and symbol[0] == 1:
        return False
    if symbol[0] == 3 and previous not in ((1, 15), (1, 0)):
        return False
    a, b = before["identity"], record["identity"]
    if (a["time_ms"] is None or a["packet_id"] is None or a["actor_net_guid"] is None
            or a["channel_index"] is None
            or a["packet_id"] + 1 != b["packet_id"] or before["player_id"] != record["player_id"]
            or before["data_parameter"]["physical_row_ordinal"] + 1
            != record["player_parameter"]["physical_row_ordinal"]):
        return False
    for key in KEYS:
        if a[key] != b[key]:
            return False
    if symbol[0] == 0:
        return (struct.pack("<f", before["input"]["movement_time_seconds"])
                == struct.pack("<f", record["input"]["movement_time_seconds"]))
    return True


def _summary(pending, build, index, start):
    # A batch needs every core button and at least one slot.
    if len(pending) <= len(CORE):
        return None
    first, last = pending[0][1], pending[-1][1]
    timed = [code for (tag, code), _ in pending if tag == 0]
    slots = [slot for (tag, slot), _ in pending if tag == 1]
    if not CORE.issubset(timed) or not slots:
        return None
    shifted = build in SHIFTED
    interaction = pending[-1][0][0] == 10
    jump = any(tag == 3 for (tag, _), _ in pending)
    extended = EXTENDED.issubset(slots)
    if extended:
        suffix = [15, 0] if shifted else [15]
        if not interaction or slots[-len(suffix):] != suffix:
            return None
    else:
        last_slot = 14 if shifted else 13
        if (build in NO_COMPACT or jump or slots[-1] != last_slot
                or not set(slots).issubset({0, 1, 2, 3, 4, 5, 7, 8, 9, 10, last_slot})):
            return None
    for _, record in pending:
        record["release_batch_index"] = index
    if extended and shifted:
        pending[len(timed) + len(slots) - 1][1]["trailing_slot_zero"] = True
    return {
        "release_batch_index": index, "family": "extended" if extended else "compact",
        "first_action_index": start, "action_count": len(pending), "player_id": first["player_id"],
        "identity": first["identity"], "last_packet_id": last["identity"]["packet_id"],
        "first_player_row_ordinal": first["player_parameter"]["physical_row_ordinal"],
        "last_data_row_ordinal": last["data_parameter"]["physical_row_ordinal"],
        "movement_time_seconds": first["input"]["movement_time_seconds"],
        "timed_codes": timed, "slots": slots, "trailing_slot_zero": bool(extended and shifted),
        "jump_release": jump, "interaction_release": interaction,
    }


def annotate(records, build):
    """(optional batch starting here, original record) in input order.

    Buffer at most 15 increasing buttons, 16 increasing slots, a second
    slot zero, jump and interaction. No guessing through an unrelated row.
    """
    pending = []
    index = position = 0

    def flush():
        nonlocal index
        summary = _summary(pending, build, index, position - len(pending))
        if summary is not None:
            index += 1
        for i, (_, entry) in enumerate(pending):
            yield summary if i == 0 else None, entry
        pending.clear()

    for record in records:
        symbol = _symbol(record)
        if pending and not _follows(pending, symbol, record):
            yield from flush()
        if pending or (symbol is not None and symbol[0] == 0 and symbol[1] <= 4):
            pending.append((symbol, record))
        else:
            yield None, record
        position += 1
    if pending:
        yield from flush()
