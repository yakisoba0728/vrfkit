#!/usr/bin/env python3
"""Derive a spike (bomb) custody timeline from an export.

`BombEquippable_C.Owner` is re-replicated on every custody change, so a round
reads as a sequence of owner intervals (ground pickup, player, dropped
projectile, ...). This pairs consecutive `Owner` writes into intervals,
splitting proxy custody when its replicated Instigator changes or clears,
resolves each owner NetGUID to a class and joins players to their manifest
`subject`, from fields.parquet, actors.parquet and manifest.json alone. The
export must type `Owner`/`Instigator` (value_i64); older ones do not.

A player is every pawn a `SpawnedCharacter` value names (player_identity.py),
including one from before a reconnect; `carrier_identity_provenance` says which.

`Owner` is custody (in the backpack too); `AresInventory.NewCurrentEquippable`
sets `in_hand`. The pickup RPC `MulticastPlayBombPickedUpAudio` always agrees
with `Owner` and is not read.

An EquippableGroundPickup_C (on the floor) or EquippablePickupProjectile_C
(mid-air after a drop) owner means loose. Any other non-player owner, such as
Gekko's Wingman (Pawn_Aggrobot_SeekerNade_C, which really carries and plants
it), is asked for its own `Instigator`, with no allowlist, and reported as
`carrier_pawn_guid` with `via_proxy_class`; otherwise it stays `unknown`.
"""

from __future__ import annotations

import argparse
import bisect
import json
import sys
from collections import Counter, defaultdict
from contextlib import closing
from operator import itemgetter
from pathlib import Path
from typing import NamedTuple

import pyarrow as pa
import pyarrow.compute as pc
import pyarrow.parquet as pq

from atomic_io import (atomic_write_file, console, export_inputs, load_manifest, path_exists,
                       refuse_input_path, run_file_cli)
from player_identity import EARLIER_PROVENANCE, player_bodies
from wire_bits import column_values, iter_selected, text_mask

BOMB_CLASS = "BombEquippable.BombEquippable_C"

#: Holder kinds that mean somebody is actually carrying the spike.
HELD_KINDS = ("player", "proxy")
HOLDER_KINDS = ("player", "proxy", "loose", "unknown")

#: Owner classes that mean nobody carries it, matched on the leaf name.
LOOSE_CLASSES = ("EquippableGroundPickup_C", "EquippablePickupProjectile_C")

#: The only field rows `build()` reads: the proxy `Instigator` walk, the
#: `Owner` custody log and the AresInventory in-hand writes.
FIELD_NAMES = ("Instigator", "Owner", "CurrentEquippable", "NewCurrentEquippable")
FIELD_COLUMNS = ("time_ms", "packet_id", "actor_net_guid", "object_net_guid",
                 "group_path", "field_name", "value_i64")
#: `player_identity` needs its rows from the same projected field scan.
PLAYER_FIELD = "SpawnedCharacter"
SELECTED_FIELD_NAMES = (*FIELD_NAMES, PLAYER_FIELD)
ACTOR_COLUMNS = ("time_ms", "actor_net_guid", "event", "class_path")
EVENT_COLUMNS = ("group", "time1", "metadata")


def leaf(class_path: str | None) -> str:
    """Last path segment of a class path, or "" when the class is unknown."""
    return class_path.rsplit("/", 1)[-1] if class_path else ""


def classify_owner(owner: int, owner_class: str | None,
                   pawn_subject: dict, instigator: dict):
    """`(kind, carrier_pawn_guid, via_proxy_class)` for one `Owner` value, by
    the rules in the module docstring; anything else stays `unknown`."""
    if owner in pawn_subject:
        return "player", owner, ""
    name = leaf(owner_class)
    if any(k in name for k in LOOSE_CLASSES):
        return "loose", None, ""
    source = instigator.get(owner)
    if source in pawn_subject:
        return "proxy", source, name
    return "unknown", None, ""


def carrier_at(rows, t_ms: int):
    """Unambiguous carrier at an event time, from the whole ordered timeline.
    A None `to_ms` covers the rest of the replay."""
    # Events have no packet/row key comparable to Owner writes or actor closes.
    # Include both sides of a timestamp tie: distinct owners, non-carriers or
    # a terminal close are unresolved, not evidence for either event ordering.
    # Repeated same-owner writes preserve attribution, including zero durations.
    covering = [r for r in rows
                if r["from_ms"] <= t_ms and (r["to_ms"] is None or t_ms <= r["to_ms"])]
    if not covering or covering[-1]["to_ms"] == t_ms:
        return None
    if any(r["holder_kind"] not in HELD_KINDS for r in covering):
        return None
    if len({(r["bomb_net_guid"], r["owner_net_guid"], r["carrier_pawn_guid"])
            for r in covering}) != 1:
        return None
    return covering[-1]


def unresolved(rows, events) -> list[str]:
    """What this extraction failed to resolve, one line each; any line makes
    the exit nonzero: no custody at all, or a plant without a proven carrier."""
    problems = []
    if not rows:
        problems.append(
            "no custody intervals at all: no BombEquippable_C.Owner writes "
            "were found, so an empty table was written")
    for group, t1 in zip(events.get("group", []), events.get("time1", [])):
        if group == "spikePlanted" and carrier_at(rows, t1) is None:
            problems.append(
                f"plant at t={t1} has NO UNAMBIGUOUS CARRIER: custody is absent, "
                f"non-carried, or tied with an unordered transition/close")
    return problems


def _read_actors(path: Path):
    """Projected actors columns; `packet_id` is optional in older exports."""
    with pq.ParquetFile(path, pre_buffer=False) as source:
        columns = list(ACTOR_COLUMNS)
        if "packet_id" in source.schema_arrow.names:
            columns.append("packet_id")
        table = source.read(columns=columns, use_threads=False)
    actors = {name: column_values(table[name]) for name in columns}
    if "packet_id" not in actors:
        actors["packet_id"] = [None] * len(table)
    return actors


def _read_events(path: Path):
    with pq.ParquetFile(path, pre_buffer=False) as source:
        columns = [*EVENT_COLUMNS, "word0"]
        table = source.read(columns=columns, use_threads=False)
    events = {c: column_values(table[c]) for c in table.column_names}
    if "word0" not in events and "metadata" not in events:
        raise ValueError("events require word0 or legacy metadata")
    for group, tick in zip(events["group"], events["time1"]):
        if group in ("roundStarted", "spikePlanted") and type(tick) is not int:
            raise ValueError(f"missing or invalid {group} time")
    return events


def load(out_dir: Path):
    for name in ("fields.parquet", "actors.parquet", "manifest.json"):
        if not path_exists(out_dir / name):
            raise SystemExit(f"no {name} in {out_dir} -- run `vrfkit export` first")

    # Batches are filtered in order, which keeps physical order within a
    # timestamp/packet tie. Probe on the one dictionary column and stream so
    # the selected rows are never all held as Python objects.
    wanted = pa.array(SELECTED_FIELD_NAMES)
    fields = iter_selected(
        out_dir / "fields.parquet", list(FIELD_COLUMNS),
        lambda batch: text_mask(batch, "field_name",
                                pc.is_in, wanted),
        probe_columns=["field_name"], as_tuple=True, require_columns=True)

    a = _read_actors(out_dir / "actors.parquet")
    manifest = load_manifest(out_dir)

    events = {}
    ev_path = out_dir / "events.parquet"
    if path_exists(ev_path):
        events = _read_events(ev_path)
    return fields, a, manifest, events


def _custody_changes(log, histories, close, classes, players):
    """Merge proxy updates into the owning bomb's timeline, without looking ahead."""
    log.sort(key=itemgetter(0))
    for n, (position, owner) in enumerate(log):
        if close is not None and position[:2] > close:
            raise ValueError(f"bomb Owner at {position[:2]} follows actor close at {close}")
        end = log[n + 1][0] if n + 1 < len(log) else None
        cls = classes.get(owner)
        kind, carrier, proxy = classify_owner(owner, cls, players, {})
        history = histories.get(owner)
        if kind != "unknown" or not history:
            yield position[0], owner, kind, carrier, proxy
            continue
        index = bisect.bisect_right(history, position, key=itemgetter(0))
        source = history[index - 1][1] if index else None
        current = classify_owner(owner, cls, players, {owner: source})
        yield position[0], owner, *current
        for i in range(index, len(history)):
            when, source = history[i]
            if (end is not None and when >= end) or (close is not None and when[:2] > close):
                break
            updated = classify_owner(owner, cls, players, {owner: source})
            if updated != current:
                yield when[0], owner, *updated
                current = updated


def _round_starts(events: dict) -> tuple[list, int]:
    """([(time, round number or None)] in time order, how many numbers were unusable)."""
    # Older exports lack word0. A present but unusable word must not turn
    # free-form metadata into a round number or carry the prior round forward.
    round_starts: list[tuple[int, int | None]] = []
    malformed = 0
    numbers = events["word0"] if "word0" in events else events.get("metadata", [])
    for grp, t1, number in zip(events.get("group", []), events.get("time1", []), numbers):
        if grp == "roundStarted":
            if "word0" not in events:
                try:
                    number = int(number)
                except (TypeError, ValueError, OverflowError):
                    number = None
            if type(number) is not int or not 0 <= number < 2**31:
                malformed += 1
                number = None
            round_starts.append((t1, number))
    round_starts.sort(key=lambda r: r[0])
    return round_starts, malformed


class _Custody(NamedTuple):
    owner_log: dict  # bomb -> every Owner write on its channel
    histories: dict  # actor -> its actor-level Instigator changes, clears included
    in_hand: dict  # (pawn, bomb) -> AresInventory write times
    spawned_rows: list
    error: str | None  # the first unusable custody row
    rows_seen: int


def _read_custody(fields, bombs: set) -> _Custody:
    owner_log = defaultdict(list)
    histories = defaultdict(list)
    in_hand: dict[tuple[int, int], list[int]] = {}
    spawned_rows = []
    error = None
    rows_seen = 0
    with closing(fields):
        for ordinal, row in fields:
            t, packet, actor, obj, grp, name, value = row
            rows_seen = ordinal + 1
            if name == PLAYER_FIELD:
                spawned_rows.append(dict(zip(FIELD_COLUMNS, row, strict=True)))
            elif error is not None:
                continue
            elif name == "Instigator":
                if obj is None:
                    if value is None:
                        error = f"Instigator row at {t} ms has no typed value; re-export"
                    else:
                        histories[actor].append(((t, packet, ordinal), value))
            elif not isinstance(grp, str):
                error = f"{name} at row {ordinal} has no group_path"
            elif name == "Owner":
                if obj is None and BOMB_CLASS in grp:
                    if value is None:
                        error = f"BombEquippable_C.Owner row at {t} ms has no typed value; re-export"
                    else:
                        owner_log[actor].append(((t, packet, ordinal), value))
            elif grp.endswith("AresInventory") and value in bombs:
                in_hand.setdefault((actor, value), []).append(t)
    return _Custody(owner_log, histories, in_hand, spawned_rows, error, rows_seen)


def _bomb_closes(actors: dict, bombs: set, proxies: set, histories: dict, rows_seen: int) -> dict:
    """{bomb: its first close (time, packet)}; also bounds each proxy's history
    by its actor's lifetime."""
    bomb_close = {}
    for t, packet, g, ev in zip(actors["time_ms"], actors["packet_id"],
                                actors["actor_net_guid"], actors["event"]):
        if packet is None:
            packet = 0 if ev == "open" else 0xFFFFFFFF
        if ev == "close" and g in bombs:
            bomb_close.setdefault(g, (t, packet))
        if g in proxies and ev in ("open", "close"):
            # Actor events have no shared row ordinal with fields. Bound a
            # lifetime by the start of its open packet and end of its close packet.
            position = -1 if ev == "open" else rows_seen
            histories[g].append(((t, packet, position), None))
    for owner in proxies:
        histories[owner].sort(key=itemgetter(0))
    return bomb_close


def _bomb_intervals(bomb: int, changes: list, close: tuple | None, classes: dict, bodies,
                    in_hand: dict) -> list:
    """One bomb's custody changes as intervals, the last ending at its close."""
    rows = []
    for n, (t, owner, kind, carrier, proxy) in enumerate(changes):
        end = changes[n + 1][0] if n + 1 < len(changes) else (close[0] if close else None)
        held = in_hand.get((owner, bomb), [])
        rows.append({
            "bomb_net_guid": bomb,
            "from_ms": t,
            "to_ms": end,
            "duration_ms": (end - t) if end is not None else None,
            "owner_net_guid": owner,
            # None, never "": "" would group as a real category.
            "owner_class": leaf(classes.get(owner)) or None,
            "holder_kind": kind,
            "carrier_pawn_guid": carrier,
            "carrier_subject": bodies.subjects.get(carrier) or None,
            # The manifest's (last) SpawnedCharacter or an earlier one.
            "carrier_identity_provenance": bodies.provenance.get(carrier),
            "via_proxy_class": proxy or None,
            "in_hand": any(t <= h and (end is None or h <= end) for h in held),
        })
    return rows


def build(out_dir: Path):
    fields, a, manifest, events = load(out_dir)

    # Dynamic actors (the spike, pawns) appear only in actors.parquet. A flat
    # map: a GUID recycled for another class would need time scoping.
    guid_class: dict[int, str] = {}
    for g, cp in zip(a["actor_net_guid"], a["class_path"]):
        if cp:
            guid_class.setdefault(g, cp)
    bombs = {g for g, cp in guid_class.items() if BOMB_CLASS in cp}
    round_starts, malformed_round_meta = _round_starts(events)
    round_ts = [t for t, _ in round_starts]
    custody = _read_custody(fields, bombs)

    # A SpawnedCharacter error still wins over a custody-row error.
    bodies = player_bodies(manifest, custody.spawned_rows)
    if custody.error is not None:
        raise ValueError(custody.error)
    proxies = {owner for log in custody.owner_log.values() for _, owner in log
               if owner in custody.histories and owner not in bodies.subjects}
    bomb_close = _bomb_closes(a, bombs, proxies, custody.histories, custody.rows_seen)

    rows: list[dict] = []
    for bomb, log in sorted(custody.owner_log.items()):
        close = bomb_close.get(bomb)
        changes = list(_custody_changes(log, custody.histories, close, guid_class, bodies.subjects))
        rows.extend(_bomb_intervals(bomb, changes, close, guid_class, bodies, custody.in_hand))
    for row in rows:
        index = bisect.bisect_right(round_ts, row["from_ms"]) - 1
        row["round_number"] = round_starts[index][1] if index >= 0 else None

    rows.sort(key=lambda r: (r["from_ms"], r["bomb_net_guid"]))
    return rows, events, malformed_round_meta, bodies.counts


SCHEMA = pa.schema([
    pa.field("round_number", pa.int32()),
    pa.field("bomb_net_guid", pa.int64()),
    pa.field("from_ms", pa.int64()),
    pa.field("to_ms", pa.int64()),
    pa.field("duration_ms", pa.int64()),
    pa.field("owner_net_guid", pa.int64()),
    pa.field("owner_class", pa.string()),
    pa.field("holder_kind", pa.string()),
    pa.field("carrier_pawn_guid", pa.int64()),
    pa.field("carrier_subject", pa.string()),
    pa.field("carrier_identity_provenance", pa.string()),
    pa.field("via_proxy_class", pa.string()),
    pa.field("in_hand", pa.bool_()),
])


def _print_report(rows: list, events: dict, malformed_round_meta: int, identity: dict) -> None:
    by_kind = Counter(r["holder_kind"] for r in rows)
    for k in sorted(HOLDER_KINDS):
        print(f"  {k:8s} {by_kind.get(k, 0)}")
    print(f"  malformed roundStarted metadata: {malformed_round_meta} "
          f"(round_number is null for the interval(s) it touches)")
    earlier = sum(r["carrier_identity_provenance"] == EARLIER_PROVENANCE for r in rows)
    print(f"  carried by an earlier SpawnedCharacter pawn: {earlier} interval(s); "
          f"player identity: {json.dumps(identity, sort_keys=True)}")

    held = [r for r in rows if r["holder_kind"] in HELD_KINDS]
    print(f"  rounds {len({r['round_number'] for r in rows if r['round_number'] is not None})}, "
          f"with a carrier {len({r['round_number'] for r in held if r['round_number'] is not None})}, "
          f"bombs {len({r['bomb_net_guid'] for r in rows})}")

    # The carrier at plant time is the join's answer: `spikePlanted` names no planter.
    for grp, t1 in zip(events.get("group", []), events.get("time1", [])):
        if grp != "spikePlanted":
            continue
        who = carrier_at(rows, t1)
        tag = "NO UNAMBIGUOUS CARRIER" if who is None else (
            f"{(who['carrier_subject'] or '?')[:8]} pawn={who['carrier_pawn_guid']}"
            + (f" via {who['via_proxy_class']}" if who["via_proxy_class"] else ""))
        round_disp = who["round_number"] if who and who["round_number"] is not None else "?"
        console(f"  plant t={t1:>8}  round {round_disp}  {tag}")


def _print_timeline(held: list) -> None:
    print()
    for r in held:
        console("  r%-3s %8d-%-8s %-6s %-8s pawn=%-5s %s%s" % (
            r["round_number"], r["from_ms"], r["to_ms"], r["holder_kind"],
            (r["carrier_subject"] or "?")[:8], r["carrier_pawn_guid"],
            "in-hand " if r["in_hand"] else "",
            "" if r["duration_ms"] is None
            else f"({r['duration_ms'] / 1000:.1f}s)"))


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--export", type=Path, required=True,
                    help="directory written by `vrfkit export`")
    ap.add_argument("--out", type=Path, required=True,
                    help="output spike_carrier.parquet path")
    ap.add_argument("--print", dest="show", action="store_true",
                    help="also print the timeline, carried intervals only")
    args = ap.parse_args()

    try:
        refuse_input_path(args.out, [*export_inputs(args.export), Path(__file__)])
        rows, events, malformed_round_meta, identity = build(args.export)
    except (OSError, ValueError, KeyError) as exc:
        console(f"FAILED: {exc}", file=sys.stderr)
        return 1

    cols = {name: [r[name] for r in rows] for name in SCHEMA.names}
    table = pa.Table.from_pydict(cols, schema=SCHEMA)
    atomic_write_file(args.out, lambda out: pq.write_table(table, out, compression="zstd"))

    console(f"wrote {args.out} ({len(rows)} custody intervals)")
    _print_report(rows, events, malformed_round_meta, identity)
    if args.show:
        _print_timeline([r for r in rows if r["holder_kind"] in HELD_KINDS])

    problems = unresolved(rows, events)
    if problems:
        print(f"\nFAILED: {len(problems)} thing(s) this export could not "
              f"resolve", file=sys.stderr)
        for line in problems:
            console(f"    {line}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(run_file_cli(main))
