#!/usr/bin/env python3
"""Derive input_events.json from an export: what the replay controller's
`ClientReplayReceiveInputEventProcessingCapture` RPC carries, measured and not
interpreted.

Each invocation has two parameters, `PlayerID` (a 32-bit integer) and
`InputEventData` (an opaque window). They are paired by invocation (the rows of
one actor, object, channel, packet and time; a parameter that repeats opens a
new invocation).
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

Only one subtype has a known shape. Tag 0 always has `n == 41`, so its payload
starts with a 36-bit field, reported as `sequence`; the bits above it are zero
on every measured row, and a row where they are not is counted. The field is not
a strict counter: between consecutive tag 0 events of one PlayerID it steps by
one in 13,176 of 26,122 cases on a 13.11 export, and otherwise repeats (39),
jumps up (12,634) or falls (263). Those four tallies are in `counts` and per
player, so a consumer can see what the field does without trusting a name. For
every other tag nothing but the numbers is reported: the tag, the flag, the bit
length and the payload values. No tag is named after a key or an action,
because nothing on the wire says which it is.

By default the document holds distributions and per-player counts only.
`--include-events` adds every event (a 13.11 export has 71,628).
"""

from __future__ import annotations

import argparse
import functools
import json
import sys
from collections import Counter, defaultdict
from pathlib import Path

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import run_json_cli
from wire_bits import Bits, InputError, WireError, iter_selected, string_flags

SCHEMA_VERSION = 1
RPC = "ClientReplayReceiveInputEventProcessingCapture"
PLAYER_ID, EVENT_DATA = f"{RPC}.PlayerID", f"{RPC}.InputEventData"
#: The subtype whose payload holds a counter, and the bit length it always has.
SEQUENCE_TAG, SEQUENCE_BITS, SEQUENCE_WIDTH = 0, 41, 36
TAG_BITS, FLAG_BITS = 4, 1
#: Distinct payload values kept per subtype before new ones are only counted.
PAYLOAD_CAP = 65536
TOP_PAYLOADS = 5
_COLUMNS = ["time_ms", "packet_id", "channel_index", "actor_net_guid", "object_net_guid",
            "field_name", "bit_count", "raw_bits", "value_i64"]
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
    try:
        bits = Bits(raw, bit_count)
    except WireError:
        return "framing: window too short for the length prefix"
    try:
        n = bits.packed()
    except WireError as error:
        if str(error) in (Bits.PACKED_OVERFLOW, Bits.PACKED_UNTERMINATED):
            return "framing: length prefix is not one byte"
        return "framing: window too short for the length prefix"
    if bits.pos != 8:
        return "framing: length prefix is not one byte"
    if n < TAG_BITS + FLAG_BITS:
        return "framing: bit length below the tag and flag bits"
    remaining = bits.remaining()
    if remaining != -(-(n + 8) // 8) * 8:
        return "framing: remaining bits differ from ceil((n + 8) / 8) * 8"
    tag, flag = bits.read(TAG_BITS), bits.read(FLAG_BITS)
    width = bits.remaining()
    return n, tag, flag, width, bits.take_int(width)


def _player_id(row, counts):
    if row["value_i64"] is not None:
        return row["value_i64"]
    if row["bit_count"] == 32 and row["raw_bits"] is not None:
        try:
            value = Bits(row["raw_bits"], 32).i32()
        except InputError:
            counts["PlayerID rows without a usable value"] += 1
            return None
        counts["PlayerID rows read from raw bits"] += 1
        return value
    counts["PlayerID rows without a usable value"] += 1
    return None


def _mask(batch):
    return string_flags(
        batch.column("field_name"),
        lambda name: name is not None and name.startswith(RPC))


def build(export: Path, include_events: bool = False) -> dict:
    counts = Counter(dict.fromkeys(COUNT_KEYS, 0))
    manifest = json.loads((export / "manifest.json").read_text(encoding="utf-8"))

    subtypes = {}                      # (n, tag, flag) -> stats
    players = defaultdict(lambda: {"events": 0, "tags": Counter(), "flags": Counter(),
                                   "bit_lengths": Counter(), "first_time_ms": None,
                                   "last_time_ms": None, "unframed": 0,
                                   "sequence": {"events": 0, "first": None, "last": None, "min": None,
                                                "max": None, "repeats": 0, "steps_of_one": 0,
                                                "jumps_up": 0, "decreases": 0}})
    events = []
    open_call, last_packet = None, -1

    def finish(call):
        if call is None:
            return
        counts["input event calls"] += 1
        data, pid = call["data"], call["player_id"]
        if data is None:
            counts["PlayerID rows without an input event"] += 1
            return
        if not call["has_player_id"]:
            counts["input events without a PlayerID"] += 1
        _event(call, data, pid, counts, subtypes, players, events if include_events else None)

    for _, row in iter_selected(export / "fields.parquet", _COLUMNS, _mask):
        packet, name = row["packet_id"], row["field_name"]
        if packet < last_packet:
            counts["rows out of packet order"] += 1
        last_packet = max(last_packet, packet)
        counts["input event rows"] += 1
        if name not in (PLAYER_ID, EVENT_DATA):
            counts["input event unrecognised members"] += 1
            continue
        key = (row["actor_net_guid"], row["object_net_guid"], row["channel_index"], packet,
               row["time_ms"])
        slot = "player_id" if name == PLAYER_ID else "data"
        taken = open_call is not None and open_call["key"] == key and (
            open_call["has_player_id"] if slot == "player_id" else open_call["data"] is not None)
        if open_call is None or open_call["key"] != key or taken:
            if taken:
                counts["input event calls sharing a packet"] += 1
            finish(open_call)
            open_call = {"key": key, "time_ms": row["time_ms"], "packet_id": packet,
                         "channel_index": row["channel_index"],
                         "player_id": None, "has_player_id": False, "data": None}
        if slot == "player_id":
            open_call["player_id"], open_call["has_player_id"] = _player_id(row, counts), True
        else:
            open_call["data"] = (row["raw_bits"], row["bit_count"])
    finish(open_call)

    stray = sorted(set(counts) - set(COUNT_KEYS))
    if stray:  # a counter the summary would never print
        raise ValueError(f"counters missing from COUNT_KEYS: {stray}")
    document = {"schema_version": SCHEMA_VERSION, "build": manifest.get("replay_build"), "include_events": include_events,
                "players": _players(players), "subtypes": _subtypes(subtypes),
                "summary": _summary(subtypes, players),
                "counts": {key: counts[key] for key in COUNT_KEYS}}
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
    framed = decode_window(*data)
    entry = players[pid]
    entry["events"] += 1
    entry["first_time_ms"] = call["time_ms"] if entry["first_time_ms"] is None else entry["first_time_ms"]
    entry["last_time_ms"] = call["time_ms"]
    event = None
    if events is not None:
        event = {"time_ms": call["time_ms"], "packet_id": call["packet_id"],
                 "channel_index": call["channel_index"], "player_id": pid,
                 "bit_length": None, "tag": None, "flag": None, "payload_bits": None, "payload": None,
                 "sequence": None, "framing_error": None}
    if isinstance(framed, str):
        counts["input events whose framing did not decode"] += 1
        counts[framed] += 1
        entry["unframed"] += 1
        if event is not None:
            event["framing_error"] = framed
    else:
        n, tag, flag, width, payload = framed
        if event is not None:
            event.update(bit_length=n, tag=tag, flag=flag, payload_bits=width, payload=payload)
        entry["tags"][tag] += 1
        entry["flags"][flag] += 1
        entry["bit_lengths"][n] += 1
        stats = subtypes.setdefault((n, tag, flag), {"events": 0, "players": set(), "payloads": Counter(),
                                                     "min": None, "max": None})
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
                if event is not None:
                    event["sequence"] = value
                _sequence(entry["sequence"], value, counts)
        else:
            payloads = stats["payloads"]
            if len(payloads) < PAYLOAD_CAP or payload in payloads:
                payloads[payload] += 1
            else:
                counts["payloads past the distinct cap"] += 1
    if event is not None:
        events.append(event)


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
    for key, value in document["counts"].items():
        yield f"  {key}: {value}"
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
                        summarize, rest, sources=[Path(__file__)])


if __name__ == "__main__":
    raise SystemExit(main())
