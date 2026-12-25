"""Counts-only comparison of connection events against roster and AFK evidence."""
from __future__ import annotations

import struct
from bisect import bisect_left, bisect_right

from extract_kill_ledger import validate_event_payload
from wire_bits import WireError

ROUND_GROUP = "roundStarted"
SWITCH_GROUP = "switchTeams"
ROUND_NAME = "EReplayEventGroup::RoundStart"
SWITCH_NAME = "EReplayEventGroup::SwitchTeams"
GROUPS = {
    ROUND_GROUP: (1, 2, ROUND_NAME),
    SWITCH_GROUP: (1, 3, SWITCH_NAME),
}
NAMES = {spec[2] for spec in GROUPS.values()}
TAGS = {spec[1] for spec in GROUPS.values()}

RECENT_MS = 30000
EARLIER_SHIFT_MS = 30000
ROUND_MS = 500
SWITCH_MS = 1000
SHIFTED_SWITCH_MS = 2000

KEYS = (
    "switched", "full", "full_after_switch", "full_after_shifted_switch",
    "clears", "clears_after_round", "owner_recent", "base_recent",
    "both_recent", "owner_earlier", "base_earlier", "owner_rotated",
    "base_rotated", "both_in_round",
)


def _int(value):
    return type(value) is int


def _players(players):
    if not isinstance(players, tuple):
        raise WireError("connection_players")
    seen = set()
    for guid in players:
        if not _int(guid) or guid <= 0 or guid & 1 or guid in seen:
            raise WireError("connection_players")
        seen.add(guid)
    return seen


def _pair(value, players, code):
    if not isinstance(value, tuple) or len(value) != 2:
        raise WireError(code)
    time_ms, guid = value
    if not _int(time_ms) or time_ms < 0:
        raise WireError(code)
    if not _int(guid) or guid <= 0 or guid & 1 or guid not in players:
        raise WireError(code)
    return time_ms, guid


def _clears(clears, players):
    if not isinstance(clears, list):
        raise WireError("connection_clears")
    return [_pair(item, players, "connection_clear") for item in clears]


def _flags(flags, players):
    if not isinstance(flags, dict) or set(flags) != {"owner", "base"}:
        raise WireError("connection_flags")
    out = {}
    for key in ("owner", "base"):
        items = flags[key]
        if not isinstance(items, list):
            raise WireError("connection_flags")
        out[key] = [_pair(item, players, "connection_flag") for item in items]
    return out


def _events(events):
    try:
        rows = list(events)
    except TypeError as exc:
        raise WireError("connection_events") from exc
    starts = []
    switches = []
    for row in rows:
        if not isinstance(row, dict):
            raise WireError("connection_event_row")
        group = row.get("group")
        name = row.get("payload_name")
        tag = row.get("payload_tag")
        group_known = isinstance(group, str) and group in GROUPS
        name_known = isinstance(name, str) and name in NAMES
        tag_known = _int(tag) and tag in TAGS
        if not (group_known or name_known or tag_known):
            continue
        if not group_known:
            raise WireError("connection_event_mismatch")
        words, expected_tag, expected_name = GROUPS[group]
        if not _int(row.get("payload_size")) or type(row.get("raw_payload")) is not bytes:
            raise WireError("connection_event_payload")
        try:
            issue = validate_event_payload(row, words, expected_tag, expected_name)
        except (AttributeError, KeyError, OverflowError, TypeError, ValueError, struct.error) as exc:
            raise WireError("connection_event_payload") from exc
        if issue is not None:
            if issue == "payload_time":
                raise WireError("connection_event_time")
            raise WireError("connection_event_payload")
        time_ms = row["time1"]
        if group == ROUND_GROUP:
            if row["word0"] != len(starts):
                raise WireError("connection_round_number")
            if starts and time_ms <= starts[-1]:
                raise WireError("connection_round_order")
            starts.append(time_ms)
        else:
            switches.append(time_ms)
    return starts, switches


def _window(by_player, guid, low, high):
    times = by_player.get(guid)
    if not times:
        return False
    pos = bisect_left(times, low)
    return pos < len(times) and times[pos] <= high


def _index(entries):
    out = {}
    for time_ms, guid in entries:
        out.setdefault(guid, []).append(time_ms)
    return out


def summarize(events, players, first_full_ms, clears, flags):
    """Compare the first full roster and explicit AFK writes to independent events."""
    player_set = _players(players)
    if first_full_ms is not None and (not _int(first_full_ms) or first_full_ms < 0):
        raise WireError("connection_full")
    parsed_clears = _clears(clears, player_set)
    parsed_flags = _flags(flags, player_set)
    starts, switches = _events(events)

    first_switch = min(switches) if switches else None
    owner = _index(parsed_flags["owner"])
    base = _index(parsed_flags["base"])
    if parsed_clears:
        for by_player in (owner, base):
            for times in by_player.values():
                times.sort()
    position = {guid: index for index, guid in enumerate(players)}
    rotated = len(players) >= 2

    counts = dict.fromkeys(KEYS, 0)
    counts["switched"] = int(first_switch is not None)
    counts["full"] = int(first_full_ms is not None)
    if first_switch is not None and first_full_ms is not None:
        counts["full_after_switch"] = int(
            0 <= first_full_ms - first_switch <= SWITCH_MS)
        counts["full_after_shifted_switch"] = int(
            0 <= first_full_ms - (first_switch + SHIFTED_SWITCH_MS) <= SWITCH_MS)
    counts["clears"] = len(parsed_clears)

    for time_ms, guid in parsed_clears:
        pos = bisect_right(starts, time_ms) - 1
        after_round = pos >= 0 and time_ms - starts[pos] <= ROUND_MS
        low, high = time_ms - RECENT_MS, time_ms
        owner_recent = _window(owner, guid, low, high)
        base_recent = _window(base, guid, low, high)
        both_recent = owner_recent and base_recent
        earlier_low = low - EARLIER_SHIFT_MS
        counts["clears_after_round"] += int(after_round)
        counts["owner_recent"] += int(owner_recent)
        counts["base_recent"] += int(base_recent)
        counts["both_recent"] += int(both_recent)
        counts["owner_earlier"] += int(_window(owner, guid, earlier_low, low))
        counts["base_earlier"] += int(_window(base, guid, earlier_low, low))
        counts["both_in_round"] += int(both_recent and after_round)
        if rotated:
            nxt = players[(position[guid] + 1) % len(players)]
            counts["owner_rotated"] += int(_window(owner, nxt, low, high))
            counts["base_rotated"] += int(_window(base, nxt, low, high))
    return counts
