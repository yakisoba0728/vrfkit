#!/usr/bin/env python3
"""Derive the original input_events.json framing report from an export.

For input variants, timestamps, item references and state associations see
extract_input_actions.py. This tool keeps the version-one bit slices, names
and counters for reproducibility. In particular its fifth-bit "flag" is a
packed-reference continuation bit on tags 4 and 8, and part of an interaction
code on tag 10.

Each invocation has two parameters, `PlayerID` (a 32-bit integer) and
`InputEventData` (a bit window). They are paired by invocation (the rows of
one actor, object, channel, packet, time, group and function handle must be
adjacent). A parameter that repeats opens a new invocation.
`PlayerID` is a small player index (256..265 on the three
ten-player exports measured, 256 on the one-player 12.10 export), not a
net GUID, so it is reported as the integer on the wire and never joined to a
player: on a 13.01 export 5 of its 10 values coincide with manifest actor GUIDs
by chance.

The window framing holds on every measured row (71,628 of 71,628 on one 13.11
export, 0 mismatches; 13.01, 12.10 and china-13.11 the same): a one-byte
`IntPacked` length `n`, then exactly `ceil((n + 8) / 8) * 8` bits, the first four
of which are a subtype tag and the fifth a flag; every bit after that is
`payload`, kept as the integer it spells (LSB first). A window that breaks this
is counted by reason and kept with null framing, never decoded on a guess.

For tag 0 the old 36-bit `sequence` slice combines a four-bit button code
and an f32 movement clock. Its historical step, jump, repeat and decrease
tallies describe that concatenation. See docs/INPUT_EVENTS.md.

By default the document holds distributions and per-player counts only.
`--include-events` adds every event (a 13.11 export has 71,628).
"""

from __future__ import annotations

import argparse
import functools
import sys
from collections import Counter, defaultdict
from contextlib import closing
from pathlib import Path

import pyarrow.compute as pc

from atomic_io import count_lines, load_manifest, run_json_cli
from domain_report import closed_counts
from input_event import BUILDS as ACTION_BUILDS
from wire_bits import OTHER_TYPED, Bits, WireError, iter_selected, require_selected_keys, text_mask, valid_window

SCHEMA_VERSION = 1
RPC = "ClientReplayReceiveInputEventProcessingCapture"
PLAYER_ID, EVENT_DATA = f"{RPC}.PlayerID", f"{RPC}.InputEventData"
#: The legacy tag-0 slice combines the code and movement clock.
SEQUENCE_TAG, SEQUENCE_BITS, SEQUENCE_WIDTH = 0, 41, 36
TAG_BITS, FLAG_BITS = 4, 1
#: Distinct payload values kept per subtype before new ones are only counted.
PAYLOAD_CAP = 65536
TOP_PAYLOADS = 5
_COLUMNS = ["time_ms", "packet_id", "channel_index", "actor_net_guid", "object_net_guid",
            "group_path", "handle", "field_name", "bit_count", "raw_bits", "value_i64"]
COUNT_KEYS = (
    "input event rows", "input event calls", "input event calls sharing a packet",
    "input event unrecognised members", "input events without a PlayerID",
    "PlayerID rows without an input event", "PlayerID rows read from raw bits",
    "PlayerID rows without a usable value",
    "input events whose framing did not decode", "framing: window too short for the length prefix",
    "framing: length prefix is not one byte", "framing: bit length below the tag and flag bits",
    "framing: remaining bits differ from ceil((n + 8) / 8) * 8",
    "tag 0 events with a bit length other than 41",
    "tag 0 payloads with bits above the 36-bit sequence",
    "sequence repeats", "sequence steps of one", "sequence jumps up", "sequence decreases",
    "payloads past the distinct cap", "rows out of packet order",
)


def decode_window(raw, bit_count):
    """(n, tag, flag, payload_bits, payload) of one InputEventData window, or the
    reason it does not frame: the lengths are checked before any field is read."""
    if not valid_window(raw, bit_count) or bit_count < 8:
        return "framing: window too short for the length prefix"
    first = raw[0]
    if first & 1:
        # The common one-byte prefix needs no reader. Let the shared decoder
        # distinguish truncated continuations from other unsupported lengths.
        try:
            Bits(raw, bit_count).packed()
        except WireError as error:
            if str(error) == Bits.TRUNCATED:
                return "framing: window too short for the length prefix"
        return "framing: length prefix is not one byte"
    n = first >> 1
    if n < TAG_BITS + FLAG_BITS:
        return "framing: bit length below the tag and flag bits"
    remaining = bit_count - 8
    if remaining != ((n + 15) // 8) * 8:
        return "framing: remaining bits differ from ceil((n + 8) / 8) * 8"
    # A one-byte length bounds this byte-aligned body to 17 bytes.
    # Read it once, including every padding bit counted in the payload.
    body = int.from_bytes(raw, "little") >> 8
    tag = body & ((1 << TAG_BITS) - 1)
    flag = (body >> TAG_BITS) & ((1 << FLAG_BITS) - 1)
    shift = TAG_BITS + FLAG_BITS
    return n, tag, flag, remaining - shift, body >> shift


def _player_id(typed, width, raw, counts, other_typed):
    if not other_typed and type(width) is int and width == 32:
        if raw is None and type(typed) is int and -(2**31) <= typed < 2**31:
            return typed
        if isinstance(raw, bytes) and len(raw) == 4:
            value = int.from_bytes(raw, "little", signed=True)
            if typed is None:
                counts["PlayerID rows read from raw bits"] += 1
                return value
            if type(typed) is int and typed == value:
                return value
    counts["PlayerID rows without a usable value"] += 1
    return None


def _mask(batch):
    return text_mask(batch, "field_name", pc.starts_with, RPC)


def _input_rows(path, build):
    # Older builds usually have no capture RPC. Check the field names before
    # loading the payloads, but always process a match on an unfamiliar build.
    if isinstance(build, str) and build not in ACTION_BUILDS:
        with closing(iter_selected(path, ["field_name"], _mask, text_columns=("field_name",))) as probe:
            if next(probe, None) is None:
                return

    def checked(batch):
        selected = _mask(batch)
        require_selected_keys(batch, selected, _COLUMNS[:4], ("object_net_guid", "handle"))
        return selected

    yield from iter_selected(path, _COLUMNS, checked, batch_size=16384, as_tuple=True,
                             presence=OTHER_TYPED, text_columns=("field_name", "group_path"),
                             fill_missing=("group_path", "handle"))


def build(export: Path, include_events: bool = False, *, array=list) -> dict:
    counts = dict.fromkeys(COUNT_KEYS, 0)
    replay_build = load_manifest(export).get("replay_build")

    subtypes = defaultdict(lambda: {"events": 0, "players": set(), "payloads": Counter(),
                                    "min": None, "max": None})
    players = defaultdict(lambda: {"events": 0, "tags": Counter(), "flags": Counter(),
                                   "bit_lengths": Counter(), "first_time_ms": None,
                                   "last_time_ms": None, "unframed": 0,
                                   "sequence": {"events": 0, "first": None, "last": None, "min": None,
                                                "max": None, "repeats": 0, "steps_of_one": 0,
                                                "jumps_up": 0, "decreases": 0}})
    events = array() if include_events else None
    current = pid = data = None
    has_pid = False
    last_packet = last_member = -1

    def finish():
        if current is None:
            return
        counts["input event calls"] += 1
        if data is None:
            counts["PlayerID rows without an input event"] += 1
            return
        if not has_pid:
            counts["input events without a PlayerID"] += 1
        _event(current, data, pid, counts, subtypes, players, events)

    for ordinal, row in _input_rows(export / "fields.parquet", replay_build):
        time_ms, packet, channel, actor, obj, group, handle, name, width, raw, typed, other_typed = row
        if packet < last_packet:
            counts["rows out of packet order"] += 1
        else:
            last_packet = packet
        counts["input event rows"] += 1
        player = name == PLAYER_ID
        if not player and name != EVENT_DATA:
            counts["input event unrecognised members"] += 1
            continue
        # A repeated parameter starts another call at the same coordinates.
        # An unreadable PlayerID still occupies its slot.
        key = time_ms, packet, channel, actor, obj, group, handle
        same = current == key and ordinal == last_member + 1
        last_member = ordinal
        if not same or (has_pid if player else data is not None):
            if same:
                counts["input event calls sharing a packet"] += 1
            finish()
            current = key
            has_pid = False
            pid = data = None
        if player:
            pid = _player_id(typed, width, raw, counts, other_typed)
            has_pid = True
        else:
            if typed is not None or other_typed:
                raise WireError("unexpected typed value on InputEventData")
            data = (raw, width)
    finish()

    document = {"schema_version": SCHEMA_VERSION, "build": replay_build, "include_events": include_events,
                "players": _players(players), "subtypes": _subtypes(subtypes),
                "summary": _summary(subtypes, players),
                "counts": closed_counts(counts, COUNT_KEYS)}
    if include_events:
        document["events"] = events
    return document


_SEQUENCE_COUNT_KEYS = {
    "repeats": "sequence repeats",
    "steps_of_one": "sequence steps of one",
    "jumps_up": "sequence jumps up",
    "decreases": "sequence decreases",
}


def _event(call, data, pid, counts, subtypes, players, events):
    time_ms, packet, channel = call[:3]
    framed = decode_window(*data)
    entry = players[pid]
    entry["events"] += 1
    if entry["first_time_ms"] is None:
        entry["first_time_ms"] = time_ms
    entry["last_time_ms"] = time_ms
    sequence = error = None
    if isinstance(framed, str):
        counts["input events whose framing did not decode"] += 1
        counts[framed] = counts.get(framed, 0) + 1
        entry["unframed"] += 1
        error = framed
        n = tag = flag = width = payload = None
    else:
        n, tag, flag, width, payload = framed
        entry["tags"][tag] += 1
        entry["flags"][flag] += 1
        entry["bit_lengths"][n] += 1
        stats = subtypes[n, tag, flag]
        stats["events"] += 1
        stats["players"].add(pid)
        stats["min"] = payload if stats["min"] is None else min(stats["min"], payload)
        stats["max"] = payload if stats["max"] is None else max(stats["max"], payload)
        if tag == SEQUENCE_TAG:
            if n != SEQUENCE_BITS:
                counts["tag 0 events with a bit length other than 41"] += 1
            else:
                value = payload & ((1 << SEQUENCE_WIDTH) - 1)
                counts["tag 0 payloads with bits above the 36-bit sequence"] += payload >> SEQUENCE_WIDTH != 0
                sequence = value
                _sequence(entry["sequence"], value, counts)
        else:
            payloads = stats["payloads"]
            if len(payloads) < PAYLOAD_CAP or payload in payloads:
                payloads[payload] += 1
            else:
                counts["payloads past the distinct cap"] += 1
    if events is not None:
        events.append({"time_ms": time_ms, "packet_id": packet,
                       "channel_index": channel, "player_id": pid,
                       "bit_length": n, "tag": tag, "flag": flag, "payload_bits": width,
                       "payload": payload, "sequence": sequence, "framing_error": error})


def _sequence(stats, value, counts):
    previous = stats["last"]
    stats["events"] += 1
    if previous is not None:
        key = ("repeats" if value == previous else "steps_of_one" if value == previous + 1
               else "jumps_up" if value > previous else "decreases")
        stats[key] += 1
        counts[_SEQUENCE_COUNT_KEYS[key]] += 1
    stats["first"] = value if stats["first"] is None else stats["first"]
    stats["last"] = value
    stats["min"] = value if stats["min"] is None else min(stats["min"], value)
    stats["max"] = value if stats["max"] is None else max(stats["max"], value)


def _tally(counter) -> dict:
    return {str(k): n for k, n in sorted(counter.items())}


def _players(players) -> list:
    return [{"player_id": pid, "events": e["events"], "first_time_ms": e["first_time_ms"],
             "last_time_ms": e["last_time_ms"], "unframed_events": e["unframed"],
             "tags": _tally(e["tags"]), "flags": _tally(e["flags"]),
             "bit_lengths": _tally(e["bit_lengths"]), "sequence": e["sequence"]}
            for pid, e in sorted(players.items(), key=lambda kv: (kv[0] is None, kv[0] or 0))]


def _subtypes(subtypes) -> list:
    rows = []
    for (n, tag, flag), s in sorted(subtypes.items()):
        top = sorted(s["payloads"].items(), key=lambda kv: (-kv[1], kv[0]))[:TOP_PAYLOADS]
        rows.append({"bit_length": n, "tag": tag, "flag": flag, "events": s["events"],
                     "players": len(s["players"]), "payload_min": s["min"], "payload_max": s["max"],
                     "distinct_payloads": None if tag == SEQUENCE_TAG else len(s["payloads"]),
                     "top_payloads": [[v, c] for v, c in top]})
    return rows


def _summary(subtypes, players) -> dict:
    tags, flags, lengths, pairs = Counter(), Counter(), Counter(), Counter()
    for (n, tag, flag), s in subtypes.items():
        tags[tag] += s["events"]
        flags[flag] += s["events"]
        lengths[n] += s["events"]
        pairs[f"tag {tag} flag {flag}"] += s["events"]
    return {"events": sum(e["events"] for e in players.values()),
            "players": len(players), "tag_distribution": _tally(tags),
            "flag_distribution": _tally(flags), "bit_length_distribution": _tally(lengths),
            "tag_flag_distribution": dict(sorted(pairs.items()))}


def summarize(document: dict, out: Path):
    s = document["summary"]
    yield f"{s['events']} input event(s) from {s['players']} PlayerID value(s)"
    yield from count_lines(document["counts"])
    yield f"  tags: {s['tag_distribution']}"
    yield f"  flags: {s['flag_distribution']}"
    yield f"  bit lengths: {s['bit_length_distribution']}"
    yield f"  tag/flag: {s['tag_flag_distribution']}"
    sequence = [p["sequence"] for p in document["players"]]
    yield ("  tag 0 sequence per player: "
           f"{sum(q['events'] for q in sequence)} event(s), "
           f"{sum(q['steps_of_one'] for q in sequence)} step(s) of one, "
           f"{sum(q['repeats'] for q in sequence)} repeat(s), "
           f"{sum(q['jumps_up'] for q in sequence)} jump(s) up, "
           f"{sum(q['decreases'] for q in sequence)} decrease(s)")
    yield f"wrote {out}"


def main(argv=None) -> int:
    extra = argparse.ArgumentParser(add_help=False)
    extra.add_argument("--include-events", action="store_true")
    options, rest = extra.parse_known_args(sys.argv[1:] if argv is None else argv)
    return run_json_cli(__doc__, functools.partial(build, include_events=options.include_events),
                        summarize, rest, sources=[Path(__file__)], spool_arrays=options.include_events)


if __name__ == "__main__":
    raise SystemExit(main())
