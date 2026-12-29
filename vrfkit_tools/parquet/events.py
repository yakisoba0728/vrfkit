"""Validate event headers, words, archive strings and clocks as a single witness."""
from __future__ import annotations

import math
import struct
from bisect import bisect_left

from ..wire import InputError, WireError, is_u32, same_number

TIME_TOLERANCE_MS = 1.001
EVENT_LAYOUTS = {
    "roundStarted": (1, 2, "EReplayEventGroup::RoundStart"),
    "switchTeams": (1, 3, "EReplayEventGroup::SwitchTeams"),
    "spikePlanted": (0, 4, "EReplayEventGroup::SpikePlanted"),
    "spikeDefused": (0, 5, "EReplayEventGroup::SpikeDefused"),
    "spikeExploded": (0, 6, "EReplayEventGroup::SpikeExploded"),
    "characterDeath": (2, 8, "EReplayEventGroup::CharacterDeath"),
    "characterUltimateUsed": (1, 11, "EReplayEventGroup::CharacterUltimateUsed"),
}
EVENT_FIELDS = ("group", "time1", "word0", "word1", "payload_name", "payload_tag", "payload_seconds",
                "raw_payload", "payload_size")


def event_candidate(row, *groups):
    if row.get("group") in groups:
        return row["group"]
    for group in groups:
        if row.get("payload_name") == EVENT_LAYOUTS[group][2]:
            return group
    for group in groups:
        if type(row.get("payload_tag")) is int and row["payload_tag"] == EVENT_LAYOUTS[group][1]:
            return group
    return None


def event_issue(row, group, mismatch="payload_group"):
    if row.get("group") != group:
        return mismatch
    n, tag, label = EVENT_LAYOUTS[group]
    offset = 4 * (2 + n)
    raw = row.get("raw_payload")
    if raw is not None and not isinstance(raw, (bytes, bytearray)):
        raise InputError("expected a binary event payload")
    if (raw is None or type(row.get("payload_size")) is not int or row["payload_size"] != len(raw)
            or len(raw) < offset + 4):
        return "payload_size"
    if not is_u32(row.get("payload_tag")) or row["payload_tag"] != tag or int.from_bytes(raw[:4], "little") != tag:
        return "payload_tag"
    for index in (0, 1):
        projected = row.get("word" + str(index))
        if index < n:
            if not is_u32(projected) or projected != struct.unpack_from("<I", raw, 4 * (index + 1))[0]:
                return "payload_words"
        elif projected is not None:
            return "payload_words"
    length, = struct.unpack_from("<i", raw, offset - 4)
    unit = 1 if length > 0 else 2
    width = unit * abs(length)
    if not 0 < width <= 65536 or len(raw) != offset + width + 4:
        return "payload_string_length"
    word = raw[offset:-4]
    if not word.endswith(bytes(unit)):
        return "payload_string_terminator"
    try:
        token = word[:-unit].decode("utf-8" if unit == 1 else "utf-16-le")
    except UnicodeDecodeError:
        return "payload_string_encoding"
    if row.get("payload_name") != token or token != label:
        return "payload_name"
    seconds, = struct.unpack_from("<f", raw, len(raw) - 4)
    if row.get("payload_seconds") is None or not math.isfinite(seconds):
        return "payload_seconds"
    if type(row["payload_seconds"]) is not float or not same_number(row["payload_seconds"], seconds):
        return "payload_seconds_column"
    time = row.get("time1")
    end = row.get("time2", time)
    if not is_u32(time) or not is_u32(end) or time != end or abs(time - 1000 * seconds) > TIME_TOLERANCE_MS:
        return "payload_time"
    return None


def event_rows(source):
    return [r for _, r in source.events(columns=(*EVENT_FIELDS, "time2"), required=EVENT_FIELDS)]


def round_starts(events):
    timeline = []
    for ordinal, row in enumerate(events):
        group = event_candidate(row, "roundStarted")
        if group:
            if (event_issue(row, group) or row["word0"] != len(timeline)
                    or timeline and timeline[-1]["time_ms"] >= row["time1"]):
                raise WireError("ability_round")
            timeline.append(dict(round=row["word0"], time_ms=row["time1"], event_row_ordinal=ordinal))
    return timeline


def round_at(starts, time_ms):
    pos = bisect_left(starts, time_ms, key=lambda row: row["time_ms"])
    if pos == 0 or (pos < len(starts) and starts[pos]["time_ms"] == time_ms):
        return None
    return starts[pos - 1]
