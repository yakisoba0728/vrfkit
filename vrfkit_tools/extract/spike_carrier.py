"""Derive carrier intervals without extending a claim through a channel close."""
from __future__ import annotations

from bisect import bisect_left, bisect_right
from collections import Counter, defaultdict
from operator import itemgetter

from ..parquet import Export, main_declarations
from ..parquet.equippable_table import BOMB
from ..parquet.export_scan import ordered_round_starts
from ..parquet.inventory_slots import BUILDS, INVENTORY, LEGACY, SHIFTED, actor_ref, row_reference
from ..parquet.movement_evidence import Actors, boundaries
from ..parquet.player_identity import COLUMNS, player_bodies
from ..parquet.reader import projected_file
from ..parquet.spike_events import BOT
from ..wire import (FIELDS, PROPERTY_COLUMNS, InputError, is_u32, optional_scalar, owner_reference, remember_component,
                    require_field_keys, same_coordinates)
from ._model import Table

LAYOUT = ("round_number:i bomb_net_guid:l from_ms:l to_ms:l duration_ms:l owner_net_guid:l owner_class:s "
          "holder_kind:s carrier_pawn_guid:l carrier_subject:s carrier_identity_provenance:s via_proxy_class:s "
          "in_hand:b custody_evidence:s")
LOOSE_CLASSES = frozenset(f"/Game/Weapons/WeaponPickups/{name}.{name}_C" for name in
                          ("EquippablePickupProjectile", "EquippableGroundPickup"))
HELD_KINDS = ("player", "proxy")
KEY = itemgetter(0)


def classify_owner(owner, path, subjects, sources):
    if owner in subjects:
        return "player", owner, ""
    if path in LOOSE_CLASSES:
        return "loose", None, ""
    source = sources.get(owner)
    if path == BOT and source in subjects:
        return "proxy", source, BOT.split("/")[-1]
    return "unknown", None, ""


def carrier_at(rows, t_ms):
    hits = [r for r in rows if r["from_ms"] <= t_ms and (r["to_ms"] is None or r["to_ms"] >= t_ms)]
    if not hits or hits[-1]["to_ms"] == t_ms or any(r["holder_kind"] not in HELD_KINDS for r in hits):
        return None
    if len({(r["bomb_net_guid"], r["owner_net_guid"], r["carrier_pawn_guid"]) for r in hits}) != 1:
        return None
    return hits[-1]


def _rounds(source, counts):
    starts, plants = [], []
    if not source.has("events"):
        return starts, plants
    with projected_file(source.table("events")) as reader:
        if set(reader.schema_arrow.names).isdisjoint(("word0", "metadata")):
            raise InputError("events require word0 or legacy metadata")
    for _, r in source.events(("roundStarted", "spikePlanted"), ["group", "time1", "word0", "metadata"],
                              required=["group", "time1"]):
        when = r["time1"]
        if not is_u32(when):
            raise InputError("invalid spike event time")
        if r["group"] == "spikePlanted":
            plants.append(when)
            continue
        number = r.get("word0", r.get("metadata"))
        if ("word0" not in r and type(number) is str and number.isascii() and number.isdecimal()
                and len(number) <= 10 and str(int(number)) == number):
            number = int(number)
        if not is_u32(number) or number >= 2**31:
            counts["malformed_round_meta"] += 1
            number = None
        starts.append((when, number))
    return ordered_round_starts(starts), plants


def _in_hand(log, bomb, start, end):
    index = bisect_left(log, start, key=KEY)
    if index and log[index - 1][0][0] == start[0] and log[index - 1][1] == bomb:
        return True
    for offset in range(index, len(log)):
        when, item = log[offset]
        if end is not None and when >= end:
            break
        if item == bomb:
            return True
    return False


def _class_at(entries, at):
    n = bisect_right(entries, at, key=KEY)
    if n:
        if entries[n - 1][1] == "open":
            return entries[n - 1][2], True
        if n > 1 and entries[n - 2][1] == "open":
            return entries[n - 2][2], False
    elif entries:
        first, event, path = entries[0]
        if (event == "open" and first[0] == at[0] and path in LOOSE_CLASSES
                and (len(entries) < 2 or entries[1][0][0] > first[0])):
            return path, False
    return None, False


def _checked(row, actors, declared, registry, slots):
    opened = actors.on_channel(row)
    if not opened or not same_coordinates(row, row) or row["value_i64"] is None:
        raise InputError("unscoped spike custody write")
    name = row["field_name"]
    if name in ("Owner", "Instigator"):
        if row["group_path"] != opened["class_path"]:
            raise InputError("incorrect spike custody actor")
        actor_ref(row, declared)
    else:
        h, crc = slots[name]
        obj = row["object_net_guid"]
        if (row["group_path"] != INVENTORY or not obj or obj & 1 or obj in actors.opens
                or registry.get(obj) != ("InventoryComponent", row["actor_net_guid"])
                or (row["handle"], row["compatible_checksum"]) != (h, crc)
                or declared.get(INVENTORY, {}).get(h) != (name, crc)):
            raise InputError("incorrect spike inventory member or component")
        row_reference(row)


def build(source: Export, *, strict=False) -> Table:
    counts, rows = Counter(), []
    starts, plants = _rounds(source, counts)
    edges, proxy, equip = defaultdict(list), defaultdict(list), defaultdict(list)
    actors, components, spawns = None, {}, []
    if strict:
        if source.build not in BUILDS:
            raise InputError("unmeasured spike inventory layout")
        actors = Actors.read(source)
        declarations = main_declarations(source.info, paths=(BOMB, BOT, INVENTORY))
        registry = source.registry()
        shift = 0 if source.build in LEGACY else 2 if source.build in SHIFTED else 1
        slots = {"CurrentEquippable": (28 + shift, 1729235497),
                 "NewCurrentEquippable": (21 + (shift == 2), 3387035138)}
    for guid, at, change in boundaries(source):
        if change["event"] != "dormant":
            edges[guid].append((at, change["event"], change["class_path"]))
    for entries in edges.values():
        entries.sort(key=KEY)
    log = defaultdict(list)
    fields = ("SpawnedCharacter", "Owner", "Instigator", "CurrentEquippable", "NewCurrentEquippable")
    columns = FIELDS if strict else PROPERTY_COLUMNS
    for i, row in source.fields(fields, columns=columns, required=FIELDS if strict else COLUMNS):
        name, group = row["field_name"], row["group_path"]
        body, obj, value = row["actor_net_guid"], row["object_net_guid"], row["value_i64"]
        if name == "SpawnedCharacter":
            spawns.append(row)
            continue
        require_field_keys(i, row)
        if not isinstance(group, str):
            raise InputError("missing group_path")
        at = row["time_ms"], row["packet_id"], i
        if name in ("Owner", "Instigator"):
            expected = BOMB if name == "Owner" else BOT
            if obj is not None and (not strict or group != expected):
                continue
            if name == "Instigator":
                optional_scalar(row, "ref")
            if group != expected:
                if actors and actors.opens.get(body, {}).get("class_path") == expected:
                    raise InputError("incorrect actor group")
                continue
            if value is None:
                raise InputError("custody reference has no typed value")
            if name == "Owner":
                owner_reference(row)
                log[body].append((at, value))
            else:
                proxy[body].append((at, value))
        elif group.split(".")[-1] == "AresInventory":
            optional_scalar(row, "ref")
            remember_component(components, row)
            equip[body].append((at, value))
        else:
            continue
        if actors:
            _checked(row, actors, declarations, registry, slots)

    players = player_bodies(source.info, spawns)
    counts.update(players.counts)
    for owner, writes in proxy.items():
        writes.extend((at, None) for at, _, _ in edges[owner])
        writes.sort(key=KEY)
    for writes in equip.values():
        writes.sort(key=KEY)

    def holder(at, owner, via):
        path, live = _class_at(edges[owner], at)
        kind, carrier, role = classify_owner(owner, path, players.subjects, {owner: via if live else None})
        if actors:
            body = actors.at(carrier, {"time_ms": at[0], "packet_id": at[1]}) if carrier else None
            if owner in actors.conflicts or (carrier and (not body or not body["class_path"].endswith("_PC_C"))):
                kind, carrier, role = "unknown", None, ""
        return kind, carrier, role or None, path.split("/")[-1] if path else None

    for bomb, owners in sorted(log.items()):
        events = edges[bomb]
        ordered = sorted(owners, key=KEY)
        for k, (at, owner) in enumerate(ordered):
            n = bisect_right(events, at, key=KEY)
            if n and (events[n - 1][1] == "close" or events[n - 1][2] not in (BOMB, None, "")):
                raise InputError("invalid bomb opening for Owner")
            if n < len(events) and events[n][1] != "close":
                raise InputError("ambiguous bomb lifetime")
            if strict and owner in log:
                raise InputError("a spike cannot own another spike")
            close = events[n][0] if n < len(events) else None
            if k + 1 < len(owners):
                following = ordered[k + 1][0]
                if close is None or following < close:
                    close = following
            history = proxy.get(owner, ())
            j = bisect_right(history, at, key=KEY)
            changes = [(at, holder(at, owner, history[j - 1][1] if j else None))]
            if changes[0][1][0] not in ("player", "loose"):
                for index in range(j, len(history)):
                    when, proxy_body = history[index]
                    if close is not None and when >= close:
                        break
                    new = holder(when, owner, proxy_body)
                    if new != changes[-1][1]:
                        changes.append((when, new))
            for index, (position, (kind, pawn, role, leaf)) in enumerate(changes):
                end = changes[index + 1][0] if index + 1 < len(changes) else close
                time, stop = position[0], end[0] if end else None
                round_index = bisect_right(starts, time, key=KEY)
                rows.append(dict(round_number=starts[round_index - 1][1] if round_index else None,
                                 bomb_net_guid=bomb, from_ms=time, to_ms=stop,
                                 duration_ms=stop - time if end else None, owner_net_guid=owner,
                                 owner_class=leaf, holder_kind=kind, carrier_pawn_guid=pawn,
                                 carrier_subject=players.subjects.get(pawn) or None,
                                 carrier_identity_provenance=players.provenance.get(pawn),
                                 via_proxy_class=role, in_hand=_in_hand(equip[owner], bomb, position, end),
                                 custody_evidence="measured" if strict else "candidate"))
    rows.sort(key=itemgetter("from_ms", "bomb_net_guid"))
    problems = [] if rows else ["no custody intervals"]
    problems.extend("ambiguous carrier at plant" for t in plants if carrier_at(rows, t) is None)
    return Table(LAYOUT, rows, counts, tuple(problems))
