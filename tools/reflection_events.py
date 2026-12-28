"""Measured Event and Checkpoint headers without event IDs or bookmark text.

event_chunk takes the complete chunk body, after the 8-byte chunk header.
event_payload takes the corresponding exported Event columns. Those columns
cannot establish that the original chunk had no outer trailer. Pass that
count independently to event_observation when it is available.
"""
from __future__ import annotations

import math
import re
import struct
from typing import NamedTuple

from export_scan import RELEASE_PREFIX, SAMPLED_29, is_u32
from extract_kill_ledger import EVENT_LAYOUTS, validate_event_payload
from wire_bits import ExactBits, WireError

_BOOKMARK = b"EReplayEventGroup::Bookmark\0"
_LIMIT = 1024 * 1024


class EventKind(NamedTuple):
    group: str
    words: tuple[int, ...]

    def round_index(self):
        return self.words[0] if self.group in ("roundStarted", "switchTeams") else None

    def death(self):
        """Instigator (None for a null reference) and victim pawn references."""
        return (self.words[0] or None, self.words[1]) if self.group == "characterDeath" else None

    def ultimate(self):
        return self.words[0] if self.group == "characterUltimateUsed" else None


class EventObservation(NamedTuple):
    time_ms: int
    seconds: float
    kind: EventKind


class CheckpointPosition(NamedTuple):
    checkpoint_index: int
    replay_data_count: int
    time_ms: int
    archive_size: int

    def matches_order(self, checkpoint_index, replay_data_count):
        return (is_u32(checkpoint_index) and is_u32(replay_data_count)
                and (self.checkpoint_index, self.replay_data_count) == (checkpoint_index, replay_data_count))


def measured_event_group(build, group):
    if build not in SAMPLED_29 or not isinstance(group, str):
        return False
    version = build.removeprefix(RELEASE_PREFIX)
    if group == "bookmark":
        return version == "13.11"
    if group == "roundStarted":
        return True
    if version in ("12.10", "12.11", "13.00"):
        return False
    if group == "spikeExploded":
        return version not in ("13.08", "13.09")
    if group == "spikeDefused":
        return version != "13.09"
    return group in EVENT_LAYOUTS


def _header(raw):
    if not isinstance(raw, bytes) or len(raw) >= 2**31:
        raise WireError("chunk_window")
    bits = ExactBits(raw, len(raw) * 8)
    try:
        ident, group, meta = (bits.fstring(max_bytes=_LIMIT) for _ in range(3))
    except UnicodeError as exc:
        raise WireError("chunk_string") from exc
    time, second, size = bits.read(32), bits.read(32), bits.i32()
    if size < 0 or size * 8 != bits.remaining():
        raise WireError("chunk_size")
    if time != second:
        raise WireError("chunk_time")
    return ident, group, meta, time, size, bits


def checkpoint_position(raw, build):
    """Validate the header numbers and archive length without copying or inflating it."""
    if build not in SAMPLED_29:
        raise WireError("checkpoint_scope")
    ident, group, metadata, time, size, _ = _header(raw)
    if (group != "checkpoint" or size < 4 or not re.fullmatch(r"checkpoint(?:0|[1-9][0-9]{0,9})", ident)
            or not re.fullmatch(r"[1-9][0-9]{0,9}", metadata)):
        raise WireError("checkpoint_header")
    index, count = int(ident[10:]), int(metadata)
    if not is_u32(count) or count != index + 1:
        raise WireError("checkpoint_count")
    return CheckpointPosition(index, count, time, size)


def _bookmark(raw):
    if (len(raw) != 81 or raw[:8] != struct.pack("<Ii", 12, 37)
            or re.fullmatch(rb"[0-9A-Fa-f]{8}(?:-[0-9A-Fa-f]{4}){3}-[0-9A-Fa-f]{12}\0", raw[8:45]) is None
            or raw[45:-4] != struct.pack("<i", len(_BOOKMARK)) + _BOOKMARK):
        raise WireError("bookmark_layout")


def _observe(build, group, meta, time, raw):
    if not measured_event_group(build, group):
        raise WireError("event_scope")
    if group == "bookmark":
        _bookmark(raw)
        words = ()
    else:
        count, tag, name = EVENT_LAYOUTS[group]
        text = name.encode("ascii") + b"\0"
        if (len(raw) != 12 + 4 * count + len(text) or raw[:4] != struct.pack("<I", tag)
                or raw[4 + 4 * count:-4] != struct.pack("<i", len(text)) + text):
            raise WireError("event_layout")
        words = struct.unpack_from(f"<{count}I", raw, 4)
    seconds, = struct.unpack_from("<f", raw, len(raw) - 4)
    if not math.isfinite(seconds) or abs(seconds * 1000 - time) > 1.001:
        raise WireError("event_seconds")
    kind = EventKind(group, words)
    index = kind.round_index()
    if meta != ("" if index is None else str(index)):
        raise WireError("event_metadata")
    if group in ("characterDeath", "characterUltimateUsed"):
        if words[-1] == 0 or any(w & 1 for w in words):
            raise WireError("event_reference")
    return EventObservation(time, seconds, kind)


def event_chunk(raw, build):
    """Read a complete, correctly bounded chunk body and discard any private fields."""
    _, group, meta, time, size, bits = _header(raw)
    if size > 81:
        raise WireError("event_size")
    return _observe(build, group, meta, time, bits.take_bytes(size * 8))


def event_payload(row, build):
    """Check raw bytes against the Event table's payload columns and header values."""
    raw, size = row["raw_payload"], row["payload_size"]
    time, second, group = row["time1"], row["time2"], row["group"]
    if (not isinstance(raw, bytes) or type(size) is not int or len(raw) != size
            or not is_u32(time) or not is_u32(second) or time != second):
        raise WireError("event_header")
    observed = _observe(build, group, row["metadata"], time, raw)
    if group == "bookmark":
        if any(row[k] is not None for k in ("word0", "word1", "payload_tag", "payload_name", "payload_seconds")):
            raise WireError("bookmark_projection")
    elif reason := validate_event_payload(row, *EVENT_LAYOUTS[group]):
        raise WireError(reason)
    return observed


def event_observation(row, build, *, trailing_bytes):
    """Validate an Event row with its original per-chunk trailer count."""
    if type(trailing_bytes) is not int or trailing_bytes:
        raise WireError("event_trailer")
    return event_payload(row, build)


class EventTimeline:
    """Pass complete chunks in file order. Refusals leave the previous state intact."""

    def __init__(self, build):
        if build not in SAMPLED_29:
            raise WireError("event_scope")
        self.build = build
        self._last = None
        self.rounds_started = 0

    def observe(self, raw):
        return self._advance(event_chunk(raw, self.build))

    def observe_row(self, row, *, trailing_bytes):
        return self._advance(event_observation(row, self.build, trailing_bytes=trailing_bytes))

    def _advance(self, item):
        if self._last is not None and item.time_ms < self._last:
            raise WireError("event_time_order")
        kind = item.kind
        if kind.group == "roundStarted":
            if kind.round_index() != self.rounds_started or self.rounds_started == 2**32 - 1:
                raise WireError("round_order")
            self.rounds_started += 1
        elif kind.group == "switchTeams" and kind.round_index() != self.rounds_started - 1:
            raise WireError("switch_order")
        self._last = item.time_ms
        return item
