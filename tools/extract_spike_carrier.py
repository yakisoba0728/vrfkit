#!/usr/bin/env python3
"""Reconstruct spike custody from typed Owner and Instigator updates.

Only the measured Wingman class can transfer credit via Instigator.
Require exact pickup paths for loose items. The default view accepts legacy
candidate intervals. --strict also verifies live channels, declarations,
inventory registry entries and complete references on a single bomb lifetime.

Ownership includes backpack custody. Require a matching inventory selection
during custody or one still active from earlier in the opening frame for
in_hand. Pickup audio alone supplies no custody evidence.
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
import pyarrow.parquet as pq

from atomic_io import (atomic_write_file, console, export_inputs, load_manifest, path_exists,
                       refuse_input_path, run_file_cli)
from domain_lifetimes import actor_boundaries, lifetime_index
from effect_custody import BOMB
from effect_links import actor_ref
from export_scan import is_u32, ordered_round_starts
from inventory_slots import BUILDS, INLINE, INVENTORY, LEGACY, row_reference
from movement_evidence import Actors
from player_identity import EARLIER_PROVENANCE, actor_references, player_bodies
from replication_schema import main_declarations
from spike_calls import BOT
from wire_bits import (InputError, column_values, event_table, load_net_guids, optional_scalar, owner_reference,
                       remember_component, require_field_keys, same_coordinates)

#: Holder kinds that mean somebody is actually carrying the spike.
HELD_KINDS = ("player", "proxy")
HOLDER_KINDS = ("player", "proxy", "loose", "unknown")

LOOSE_CLASSES = ("/Game/Weapons/WeaponPickups/EquippableGroundPickup.EquippableGroundPickup_C",
                 "/Game/Weapons/WeaponPickups/EquippablePickupProjectile.EquippablePickupProjectile_C")


def leaf(class_path: str | None) -> str:
    """Last path segment of a class path, or "" when the class is unknown."""
    return class_path.rsplit("/", 1)[-1] if class_path else ""


def classify_owner(owner: int, owner_class: str | None,
                   pawn_subject: dict, instigator: dict):
    """`(kind, carrier_pawn_guid, via_proxy_class)` for one `Owner` value, by
    the rules in the module docstring; anything else stays `unknown`."""
    if owner in pawn_subject:
        return "player", owner, ""
    if owner_class in LOOSE_CLASSES:
        return "loose", None, ""
    source = instigator.get(owner)
    if owner_class == BOT and source in pawn_subject:
        return "proxy", source, leaf(BOT)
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


def _read_events(path: Path):
    table = event_table(path, optional=("metadata", "word0"))
    events = {c: column_values(table[c]) for c in table.column_names}
    if "word0" not in events and "metadata" not in events:
        raise ValueError("events require word0 or legacy metadata")
    for group, tick in zip(events["group"], events["time1"]):
        if group in ("roundStarted", "spikePlanted") and not is_u32(tick):
            raise ValueError(f"missing or invalid {group} time")
    return events


def load(out_dir: Path, *, strict=False):
    for name in ("fields.parquet", "actors.parquet", "manifest.json"):
        if not path_exists(out_dir / name):
            raise ValueError(f"no {name} in {out_dir} -- run `vrfkit export` first")

    fields = actor_references(out_dir, "CurrentEquippable", "NewCurrentEquippable", full=strict)
    actors = actor_boundaries(out_dir / "actors.parquet")
    manifest = load_manifest(out_dir)

    events = {}
    ev_path = out_dir / "events.parquet"
    if path_exists(ev_path):
        events = _read_events(ev_path)
    return fields, actors, manifest, events


def _custody_changes(log, histories, close, actors, players, evidence=None):
    """Merge proxy changes into the bomb lifetime in field order."""
    def classify(position, owner, source):
        events = actors.get(owner, ())
        index = lifetime_index(events, position)
        name = None
        if index:
            _, event, name = events[index - 1]
            if event == "close":
                source = None
                name = events[index - 2][2] if index > 1 and events[index - 2][1] == "open" else None
        elif events:
            # Owner can precede the pickup's open by a packet in this frame.
            # The class can name that loose object. No future write names a player.
            first, event, path = events[0]
            if (event == "open" and first[0] == position[0] and (len(events) == 1 or events[1][0][0] > first[0])
                    and path in LOOSE_CLASSES):
                name = path
        result = classify_owner(owner, name, players, {owner: source})
        if evidence and (owner in evidence.actors.conflicts or result[1] and not evidence.body(result[1], position)):
            result = "unknown", None, ""
        return (*result, leaf(name) or None)

    log.sort(key=itemgetter(0))
    for n, (position, owner) in enumerate(log):
        end = log[n + 1][0] if n + 1 < len(log) else close
        history = histories.get(owner, ())
        index = bisect.bisect_right(history, position, key=itemgetter(0))
        current = classify(position, owner, history[index - 1][1] if index else None)
        yield position, owner, *current
        if current[0] in ("player", "loose"):
            continue
        for i in range(index, len(history)):
            when, source = history[i]
            if end is not None and when >= end:
                break
            updated = classify(when, owner, source)
            if updated != current:
                yield when, owner, *updated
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
            if "word0" not in events and isinstance(number, str):
                if (number.isascii() and number.isdecimal() and len(number) <= 10
                        and number == str(int(number))):
                    number = int(number)
            if type(number) is not int or not 0 <= number < 2**31:
                malformed += 1
                number = None
            round_starts.append((t1, number))
    return ordered_round_starts(round_starts), malformed


class _Custody(NamedTuple):
    owner_log: dict  # bomb -> every Owner write on its channel
    histories: dict  # actor -> its actor-level Instigator changes, clears included
    inventory: dict  # pawn -> [(position, current equippable)]
    spawned_rows: list
    error: str | None  # the first unusable custody row


class _Evidence:
    def __init__(self, export, manifest):
        build = manifest.get("replay_build")
        if build not in BUILDS:
            raise InputError("unmeasured spike inventory layout")
        shift = 0 if build in LEGACY else 1 if build in INLINE else 2
        self.slots = {"CurrentEquippable": (28 + shift, 1729235497),
                      "NewCurrentEquippable": (21 + int(shift == 2), 3387035138)}
        self.actors = Actors.read(export)
        self.registry = load_net_guids(export, "path", "outer_net_guid")
        self.declared = main_declarations(manifest, paths=(BOMB, BOT, INVENTORY))

    def body(self, pawn, position):
        opened = self.actors.at(pawn, {"time_ms": position[0], "packet_id": position[1]})
        return opened and opened["class_path"].endswith("_PC_C")

    def actor_group(self, actor, path):
        return self.actors.opens.get(actor, {}).get("class_path") == path

    def check(self, row):
        actor, obj, name = row["actor_net_guid"], row["object_net_guid"], row["field_name"]
        opened = self.actors.on_channel(row)
        if not opened or not same_coordinates(row, row) or row["value_i64"] is None:
            raise InputError("unscoped spike custody write")
        if name in ("Owner", "Instigator"):
            if opened["class_path"] != row["group_path"]:
                raise InputError("incorrect spike custody actor")
            actor_ref(row, self.declared)
            return
        handle, checksum = self.slots[name]
        if (row["group_path"] != INVENTORY or not obj or obj & 1 or obj in self.actors.opens
                or self.registry.get(obj) != ("InventoryComponent", actor)
                or (row["handle"], row["compatible_checksum"]) != (handle, checksum)
                or self.declared.get(INVENTORY, {}).get(handle) != (name, checksum)):
            raise InputError("incorrect spike inventory member or component")
        row_reference(row)


def _read_custody(fields, evidence=None) -> _Custody:
    owner_log, histories, inventory = defaultdict(list), defaultdict(list), defaultdict(list)
    spawned_rows, components, error = [], {}, None
    with closing(fields):
        for ordinal, row in fields:
            actor, obj = row["actor_net_guid"], row["object_net_guid"]
            grp, name, value = row["group_path"], row["field_name"], row["value_i64"]
            if name == "SpawnedCharacter":
                spawned_rows.append(row)
                continue
            if error is not None:
                continue
            try:
                require_field_keys(ordinal, row)
                position = row["time_ms"], row["packet_id"], ordinal
                if not isinstance(grp, str):
                    raise InputError(f"{name} at row {ordinal} has no group_path")
                if name == "Owner":
                    if grp != BOMB:
                        if evidence and obj is None and evidence.actor_group(actor, BOMB):
                            raise InputError("incorrect spike Owner group")
                        continue
                    if obj is not None and not evidence:
                        continue
                    owner_reference(row)
                elif name == "Instigator":
                    if obj is not None and (not evidence or grp != BOT):
                        continue
                    optional_scalar(row, "ref")
                    if grp != BOT:
                        if evidence and evidence.actor_group(actor, BOT):
                            raise InputError("incorrect spike Instigator group")
                        continue
                elif grp.rsplit(".", 1)[-1] == "AresInventory":
                    optional_scalar(row, "ref")
                else:
                    continue
                if evidence:
                    evidence.check(row)
                if name in ("Owner", "Instigator"):
                    if value is None:
                        raise InputError(f"{name} row at {position[0]} ms has no typed value; re-export")
                    target = owner_log if name == "Owner" else histories
                    target[actor].append((position, value))
                else:
                    remember_component(components, row)
                    inventory[actor].append((position, value))
            except InputError as exc:
                # Finish collecting SpawnedCharacter. The identity reader diagnoses it first.
                error = str(exc)
    for writes in inventory.values():
        writes.sort(key=itemgetter(0))
    return _Custody(owner_log, histories, inventory, spawned_rows, error)


def _bomb_lifetimes(log, events):
    """Group owner writes by open. A close leaves a real gap until the next open."""
    lifetimes = defaultdict(list)
    for position, owner in log:
        index = lifetime_index(events, position)
        if index and events[index - 1][1] == "close":
            raise ValueError(f"bomb Owner at {position[:2]} follows actor close at {events[index - 1][0][:2]}")
        if index and events[index - 1][2] not in (None, "", BOMB):
            raise ValueError("bomb Owner on an actor of a different class")
        lifetimes[index].append((position, owner))
    for index, entries in lifetimes.items():
        if index < len(events) and events[index][1] != "close":
            raise ValueError("bomb Owner without a unique actor lifetime")
        yield entries, events[index][0] if index < len(events) else None


def _in_hand(writes, bomb, position, until):
    """A write within custody or an uncleared equip in its opening frame."""
    index = bisect.bisect_left(writes, position, key=itemgetter(0))
    if index and writes[index - 1][0][0] == position[0] and writes[index - 1][1] == bomb:
        return True
    for n in range(index, len(writes)):
        when, value = writes[n]
        if until is not None and when >= until:
            break
        if value == bomb:
            return True
    return False


def _bomb_intervals(bomb: int, changes: list, close: tuple | None, bodies, inventory: dict) -> list:
    """One bomb's custody changes as intervals, the last ending at its close."""
    rows = []
    for n, (position, owner, kind, carrier, proxy, owner_class) in enumerate(changes):
        until = changes[n + 1][0] if n + 1 < len(changes) else close
        t, end = position[0], until[0] if until else None
        rows.append({
            "bomb_net_guid": bomb, "from_ms": t, "to_ms": end,
            "duration_ms": (end - t) if end is not None else None,
            "owner_net_guid": owner,
            # None, never "": "" would group as a real category.
            "owner_class": owner_class, "holder_kind": kind, "carrier_pawn_guid": carrier,
            "carrier_subject": bodies.subjects.get(carrier) or None,
            # The manifest's (last) SpawnedCharacter or an earlier one.
            "carrier_identity_provenance": bodies.provenance.get(carrier),
            "via_proxy_class": proxy or None,
            "in_hand": _in_hand(inventory.get(owner, ()), bomb, position, until),
        })
    return rows


def build(out_dir: Path, *, strict=False):
    fields, actors, manifest, events = load(out_dir, strict=strict)
    round_starts, malformed_round_meta = _round_starts(events)
    round_ts = [t for t, _ in round_starts]
    evidence = _Evidence(out_dir, manifest) if strict else None
    custody = _read_custody(fields, evidence)

    # A SpawnedCharacter error still wins over a custody-row error.
    bodies = player_bodies(manifest, custody.spawned_rows)
    if custody.error is not None:
        raise ValueError(custody.error)
    proxies = {owner for log in custody.owner_log.values() for _, owner in log
               if owner in custody.histories and owner not in bodies.subjects}
    for owner in proxies:
        history = custody.histories[owner]
        history.extend((position, None) for position, _, _ in actors.get(owner, ()))
        history.sort(key=itemgetter(0))

    rows = []
    for bomb, log in sorted(custody.owner_log.items()):
        for entries, close in _bomb_lifetimes(log, actors.get(bomb, ())):
            if strict and any(owner in custody.owner_log for _, owner in entries):
                raise InputError("a spike cannot own another spike")
            changes = list(_custody_changes(entries, custody.histories, close, actors, bodies.subjects, evidence))
            rows.extend(_bomb_intervals(bomb, changes, close, bodies, custody.inventory))
    for row in rows:
        index = bisect.bisect_right(round_ts, row["from_ms"]) - 1
        row["round_number"] = round_starts[index][1] if index >= 0 else None
        row["custody_evidence"] = "measured" if strict else "candidate"

    rows.sort(key=lambda r: (r["from_ms"], r["bomb_net_guid"]))
    return rows, events, malformed_round_meta, bodies.counts


SCHEMA = pa.schema([
    ("round_number", pa.int32()), ("bomb_net_guid", pa.int64()),
    ("from_ms", pa.int64()), ("to_ms", pa.int64()), ("duration_ms", pa.int64()),
    ("owner_net_guid", pa.int64()), ("owner_class", pa.string()), ("holder_kind", pa.string()),
    ("carrier_pawn_guid", pa.int64()), ("carrier_subject", pa.string()),
    ("carrier_identity_provenance", pa.string()), ("via_proxy_class", pa.string()), ("in_hand", pa.bool_()),
    ("custody_evidence", pa.string()),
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
    ap.add_argument("--strict", action="store_true", help="require measured actor and inventory evidence")
    args = ap.parse_args()

    try:
        refuse_input_path(args.out, [*export_inputs(args.export), Path(__file__)])
        rows, events, malformed_round_meta, identity = build(args.export, strict=args.strict)
        table = pa.Table.from_pylist(rows, schema=SCHEMA)
    except (OSError, ValueError, KeyError, TypeError, OverflowError, pa.ArrowException) as exc:
        console(f"FAILED: {exc}", file=sys.stderr)
        return 1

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
