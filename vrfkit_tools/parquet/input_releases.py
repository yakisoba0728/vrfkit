"""Recognize bounded release batches without collapsing individual button calls."""
from __future__ import annotations

import struct

from .export_scan import release_builds
from .inventory_slots import SHIFTED

CORE = {4, 5, 7, 8, 9, 10, 11, 12, 13}
EXTENDED = {6, 11, 12, 15}
NO_COMPACT = release_builds("12.10 13.00")
SAME = ("time_ms", "actor_net_guid", "object_net_guid", "channel_index", "group_path")


def _release(record):
    event = record["input"]
    if event is not None and event.get("pressed") is False:
        tag = event["tag"]
        if tag == 0:
            return tag, event["code"]
        if tag == 1 and event["item_index"] == 0:
            return tag, event["slot"]
        if tag == 3 or tag == 10 and event["code"] == 255:
            return tag, 0
    return None


def _adjacent(pending, code, record):
    prior, before = pending[-1]
    if code is None or (code <= prior and (prior, code) != ((1, 15), (1, 0))):
        return False
    if len(pending) > 1 and pending[-2][0] == (1, 15) and code[0] == 1:
        return False
    if code[0] == 3 and prior not in ((1, 15), (1, 0)):
        return False
    a, b = before["identity"], record["identity"]
    if (any(a[k] != b[k] for k in SAME) or a["packet_id"] + 1 != b["packet_id"]
            or before["player_id"] != record["player_id"]
            or before["data_parameter"]["physical_row_ordinal"] + 1 != record["player_parameter"]["physical_row_ordinal"]):
        return False
    if code[0] == 0:
        return struct.pack("<f", before["input"]["movement_time_seconds"]) == struct.pack("<f", record["input"]["movement_time_seconds"])
    return True


def _mark(pending, build, batch):
    buttons = {code for (tag, code), _ in pending if tag == 0}
    slots = [code for (tag, code), _ in pending if tag == 1]
    if not CORE <= buttons or not slots:
        return False
    shifted = build in SHIFTED
    if EXTENDED.issubset(slots):
        suffix = [15, 0] if shifted else [15]
        if pending[-1][0][0] != 10 or slots[-len(suffix):] != suffix:
            return False
        if shifted:
            pending[len(buttons) + len(slots) - 1][1]["trailing_slot_zero"] = True
    else:
        last = 14 if shifted else 13
        if (build in NO_COMPACT or slots[-1] != last or any(token[0] == 3 for token, _ in pending)
                or not set(slots) <= {0, 1, 2, 3, 4, 5, 7, 8, 9, 10, last}):
            return False
    for _, row in pending:
        row["release_batch_index"] = batch
    return True


def releases(records, build):
    pending, batch = [], 0
    for record in records:
        code = _release(record)
        if pending and not _adjacent(pending, code, record):
            batch += _mark(pending, build, batch)
            yield from (item for _, item in pending)
            pending.clear()
        if pending or code is not None and code[0] == 0 and code[1] <= 4:
            pending.append((code, record))
        else:
            yield record
    if pending:
        _mark(pending, build, batch)
        yield from (item for _, item in pending)
