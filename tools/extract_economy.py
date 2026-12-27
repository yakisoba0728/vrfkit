#!/usr/bin/env python3
"""Read round snapshots, balance changes and purchased-item components.

Keep all five RoundInfos members, including explicit zeroes. Start columns
zero throughout an export remain unavailable for analysis. Component money
is separate. An unchanged balance can carry into a later round. Side-switch
and evidenced overtime resets are excluded from the preceding buy minimum.

Compare each update's timed controller join with the earlier PlayerInfo
binding. A conflict leaves the player unresolved. EndOfRoundMoney can differ
from the last component write and from EndOfRoundBeforeRewardsMoney.

Purchased-item components can belong to ability actors without a buyer or
a catalog entry. Keep their rows and distinguish them from identified items.
The actor's first owner and the player who paid are independent observations.
"""

from __future__ import annotations

import bisect
from collections import Counter, defaultdict
from pathlib import Path
from typing import NamedTuple

import pyarrow as pa
import pyarrow.compute as pc

from ability_classes import ABILITY_CLASSES
from atomic_io import count_lines, non_null_line, load_manifest, path_exists, run_json_cli
from domain_report import closed_counts
from equippable_table import ARMOR_BY_PATH, EQUIPPABLE_BY_PATH
from export_scan import declaration_groups, is_u32, read_round_starts
import player_info
from player_identity import PLAYER_STATE_GROUPS, load_player_bodies, manifest_subjects, pending_bodies
from wire_bits import (PROPERTY_SUFFIX, PROPERTY_COLUMNS as _COLUMNS, InputError, check_typed_column,
                       checkpoint_groups, event_table, indexed_member, iter_selected, optional_scalar,
                       owner_reference, parse_array, remember_component, require_field_keys, selected_guid_names,
                       text_mask, unique_names)

SCHEMA_VERSION = 1
OEPI_GROUP = player_info.GROUP
MONEY_GROUP = "/Script/ShooterGame.MoneyManagementComponent"
PURCHASED_GROUP = "/Script/ShooterGame.PurchasedItemComponent"
ROUND_INFOS = "RoundInfos"
BEFORE_REWARDS = "EndOfRoundBeforeRewardsMoney"
ROUND_INFO_MEMBERS = ("RoundNumber", "StartOfRoundMoney", "StartOfRoundLoadoutValue",
                      "EndOfRoundMoney", "EndOfRoundLoadoutValue")
START_MEMBERS = {"StartOfRoundMoney": "round_infos_start_money",
                 "StartOfRoundLoadoutValue": "round_infos_start_loadout_value"}
MONEY_FIELDS = ("Money", "StartOfRoundMoney", "TotalMoneyGranted")
PURCHASE_FIELDS = {"Purchaseable": "ref", "PurchasingPlayerState": "ref",
                   "PurchasableTransactionSource": "enum", "bIsCurrentSessionPurchase": "bool"}
#: Every RoundInfos member is an int32.
MEMBER_WIDTH = 32

COUNT_KEYS = (
    "RoundInfos child rows", "RoundInfos child rows without a value", "RoundInfos raw windows",
    "RoundInfos windows from child rows",
    "RoundInfos windows decoded from bits", "RoundInfos windows with both (agreeing)",
    "RoundInfos windows with both (disagreeing)", "RoundInfos windows that did not decode",
    "RoundInfos start members non-zero", "RoundInfos elements without a RoundNumber",
    "RoundInfos actors without a player", "RoundInfos actors whose controller names two players",
    "RoundInfos actors with more than one owner",
    "RoundInfos elements without a controller match", "RoundInfos elements recovered by PlayerInfo",
    "RoundInfos elements with both player links", "RoundInfos elements with conflicting player links",
    "RoundInfos elements without a current player", "ambiguous Owner updates",
    "untyped Owner updates", "overtime credit resets without switchTeams",
    "RoundInfos actors sharing a player with another info actor",
    "roundStarted events without a round number",
    "before rewards rows without a time",
    "money component rows", "money component rows without a value", "money rows without a time",
    "money component actors without a player",
    "start money carried from an earlier round",
    "end money before rewards carried from an earlier round",
    "money rows before the first round",
    "Money writes excluded from money_low as the side-switch credit reset",
    "end money equals the last Money write",
    "end money differs from the last Money write", "end money without a Money write",
    "end money with an untyped last Money write",
    "unattributed ability components", "buyer and item identified",
    "purchase actors", "purchases without a buyer", "purchases with an unknown buyer",
    "purchases without a resolvable item", "purchases for another player",
    "purchase source 2 with buyer == owner", "purchases before the first round",
    "purchases without a time", "purchase owners without a player",
)


def declared_members(export: Path, manifest: dict, group_suffix: str, names=None, *, fallback=None) -> dict:
    """Use one exact group. A checkpoint can supply a missing declaration, never rename a handle."""
    path = OEPI_GROUP if group_suffix == "OwnerExclusivePlayerInfo" else group_suffix
    scopes = {}

    def add(scope, fields):
        if scope in scopes:
            raise InputError(f"{path} occurs twice in one declaration scope")
        local = scopes[scope] = {}
        for handle, name, *rest in fields:
            checksum = rest[0] if rest else None
            if not is_u32(handle) or (checksum is not None and not is_u32(checksum)):
                raise InputError(f"{path} declaration has an invalid handle or checksum")
            if not isinstance(name, str) or not name or handle in local:
                raise InputError(f"{path} declaration has no name or repeats a handle")
            local[handle] = PROPERTY_SUFFIX.sub("", name), checksum

    if "net_field_export_groups" in manifest:
        for group, fields in declaration_groups(manifest):
            if group == path:
                add(None, ((f.get("handle"), f.get("name"), f.get("compatible_checksum")) for f in fields))
    has_groups = path_exists(export / "checkpoint_export_groups.parquet")
    if has_groups != path_exists(export / "checkpoint_export_fields.parquet"):
        raise ValueError(f"{path} checkpoint declaration tables are incomplete: "
                         "checkpoint_export_groups.parquet and checkpoint_export_fields.parquet must exist together")
    if has_groups:
        groups, conflicts = checkpoint_groups(export, lambda group: group == path,
                                              checksum=None, optional_key="path_name_index")
        if conflicts:
            raise InputError(f"{path} checkpoint declarations conflict")
        for group in groups:
            add(group.scope, group.fields)

    selected = {h for fields in scopes.values() for h, (n, _) in fields.items() if names is None or n in names}
    main = scopes.get(None)
    result = {}
    for h in sorted(selected):
        spellings = {fields[h] for fields in scopes.values() if h in fields}
        labels = {name for name, _ in spellings}
        checksums = {crc for _, crc in spellings if crc is not None}
        if len(labels) != 1 or len(checksums) > 1:
            raise InputError(f"{path} handle {h} is declared as conflicting names or checksums")
        if main and h not in main:
            continue
        result[h], = labels
        if not main and fallback is not None:
            fallback.append(h)
    return result


def decode_round_infos(raw: bytes, bit_count: int, members: dict) -> dict:
    """{(index, member): int} of one RoundInfos window; any bit not accounted
    for, an undeclared handle or a width other than 32 raises InputError."""
    _, _, leaves = parse_array(raw, bit_count, allowed=set(members), canonical=True)
    writes = {}
    for index, handle, width, payload in leaves:
        if width != MEMBER_WIDTH:
            raise InputError(f"RoundInfos member {members[handle]} is {width} bits wide")
        key = index, members[handle]
        if key in writes:
            raise InputError(f"duplicate RoundInfos member {key}")
        writes[key] = int.from_bytes(payload, "little", signed=True)
    return writes


_FIELDS = pa.array([player_info.FIELD, ROUND_INFOS, "Owner", BEFORE_REWARDS, *MONEY_FIELDS, *PURCHASE_FIELDS])


def _mask(batch):
    return text_mask(batch, "field_name", lambda names: pc.or_(
        pc.is_in(names, _FIELDS), pc.starts_with(names, ROUND_INFOS + "[")))


def _position(time_ms, packet_id):
    """Ordering key with a missing coordinate before any present one."""
    return (time_ms is not None, time_ms if time_ms is not None else 0,
            packet_id is not None, packet_id if packet_id is not None else 0)


def _latest(writes):
    """The last write by (time_ms, packet_id); an exact tie keeps physical order."""
    best = None
    for write in writes:
        if best is None or _position(write[0], write[1]) >= _position(best[0], best[1]):
            best = write
    return best


class _Reads(NamedTuple):
    """The selected fields.parquet rows, filed by what they feed."""

    info_owners: defaultdict  # info actor -> (time, packet) -> Owner writes
    state_owners: defaultdict  # player state -> (time, packet) -> Owner writes
    first_owner: dict  # equippable actor -> the first Owner it names
    windows: defaultdict  # (info actor, time, packet) -> {"child": {}, "raw": []}, in wire order
    money: defaultdict  # money actor -> [(time_ms, packet_id, field, value)]
    before_rewards: defaultdict  # info actor -> [(time_ms, packet_id, value)]
    links: list
    purchase: dict  # equippable actor -> {field: value, "time_ms", "component"}


def _read(export: Path, counts: Counter, pending) -> _Reads:
    owners = {}
    reads = _Reads(defaultdict(dict), defaultdict(dict), {},
                   defaultdict(lambda: {"child": {}, "raw": []}), defaultdict(list),
                   defaultdict(list), [], {})
    columns = [*_COLUMNS, *player_info.EXTRAS]
    for ordinal, row in iter_selected(export / "fields.parquet", columns, _mask, require_columns=_COLUMNS,
                                      fill_missing=player_info.EXTRAS, collect=(pending,)):
        name, actor, group = row["field_name"], row["actor_net_guid"], row["group_path"]
        require_field_keys(ordinal, row, optional_clocks=True)
        # Require the projection to agree with any raw evidence. Missing typed
        # values remain missing, including writes that interrupt a money history.
        if name == player_info.FIELD and group in PLAYER_STATE_GROUPS:
            reads.links.append((ordinal, row))
        elif name == "Owner" or group == OEPI_GROUP:
            if row["object_net_guid"] is not None:
                raise InputError(f"{name} must be an actor property")
            if name == "Owner":
                _add_owner(reads, row, counts)
            elif name == BEFORE_REWARDS:
                optional_scalar(row, "int")
                if row["time_ms"] is None:
                    counts["before rewards rows without a time"] += 1
                else:
                    reads.before_rewards[actor].append(
                        (row["time_ms"], row["packet_id"], row["value_i64"]))
            elif name == ROUND_INFOS or name.startswith(ROUND_INFOS + "["):
                window = reads.windows[actor, *_coordinate(row)]
                window.setdefault("first", (ordinal, row))
                _add_round_infos(window, row, counts)
        elif group == MONEY_GROUP and name in MONEY_FIELDS:
            remember_component(owners, row)
            optional_scalar(row, "int")
            counts["money component rows"] += 1
            if row["value_i64"] is None:
                counts["money component rows without a value"] += 1
            if row["time_ms"] is None:
                counts["money rows without a time"] += 1
                continue
            reads.money[actor].append((row["time_ms"], row["packet_id"], name, row["value_i64"]))
        elif group == PURCHASED_GROUP and name in PURCHASE_FIELDS:
            remember_component(owners, row)
            kind = PURCHASE_FIELDS[name]
            optional_scalar(row, kind)
            record = reads.purchase.setdefault(actor, {"time_ms": row["time_ms"],
                                                      "component": row["object_net_guid"]})
            if record["component"] != row["object_net_guid"]:
                raise InputError("conflicting purchase components on one actor")
            value = row["value_bool" if kind == "bool" else "value_i64"]
            if record.setdefault(name, value) != value:
                raise InputError(f"conflicting {name} writes on one purchase")
    return reads


def _coordinate(row):
    point = row["time_ms"], row["packet_id"]
    if None in point:
        raise InputError("Owner or RoundInfos update lacks a valid time and packet")
    return point


def _add_owner(reads: _Reads, row: dict, counts: Counter) -> None:
    group, actor, controller = row["group_path"], row["actor_net_guid"], owner_reference(row)
    if group == OEPI_GROUP:
        owners = reads.info_owners
    elif group in PLAYER_STATE_GROUPS:
        owners = reads.state_owners
    else:  # the first Owner an equippable names, kept for the purchases
        reads.first_owner.setdefault(actor, controller)
        return
    counts["untyped Owner updates"] += controller is None
    owners[actor].setdefault(_coordinate(row), set()).add(controller)


def _add_round_infos(window: dict, row: dict, counts: Counter) -> None:
    name = row["field_name"]
    if name == ROUND_INFOS:
        check_typed_column(row, None, "unexpected RoundInfos projection")
        counts["RoundInfos raw windows"] += 1
        window["raw"].append((row["raw_bits"], row["bit_count"]))
        return
    optional_scalar(row, "int")
    counts["RoundInfos child rows"] += 1
    if row["value_i64"] is None:
        counts["RoundInfos child rows without a value"] += 1
    key = indexed_member(name, ROUND_INFOS)
    if key[1] not in ROUND_INFO_MEMBERS or key in window["child"]:
        raise InputError(f"unexpected or duplicate RoundInfos child {name}")
    window["child"][key] = row["value_i64"]


def _round_state(windows: dict, members: dict, counts: Counter) -> tuple[dict, dict]:
    """Return the final members and all update positions of each element."""
    state, positions = defaultdict(dict), defaultdict(set)
    for (actor, time_ms, packet), window in sorted(windows.items()):
        decoded = None
        if window["raw"]:
            try:
                decoded = {}
                for raw, bit_count in window["raw"]:
                    part = decode_round_infos(raw, bit_count, members)
                    if not decoded.keys().isdisjoint(part):
                        raise InputError("duplicate RoundInfos updates in one packet")
                    decoded.update(part)
            except InputError:
                counts["RoundInfos windows that did not decode"] += 1
                decoded = None
        child = window["child"]
        if child and window["raw"]:
            counts["RoundInfos windows with both (agreeing)" if child == decoded
                   else "RoundInfos windows with both (disagreeing)"] += 1
        if child:
            counts["RoundInfos windows from child rows"] += 1
            writes = child
        elif decoded is not None:
            counts["RoundInfos windows decoded from bits"] += 1
            writes = decoded
        else:
            continue
        for (index, member), value in writes.items():
            state[(actor, index)][member] = value
            positions[(actor, index)].add((time_ms, packet))
    if counts["RoundInfos windows with both (disagreeing)"]:
        raise ValueError("RoundInfos child rows disagree with their raw windows in "
                         f"{counts['RoundInfos windows with both (disagreeing)']} window(s)")
    return state, positions


def _info_players(reads, positions, subjects, counts, bindings):
    """Match each element at its own updates, including clears and reconnects."""
    changes = []
    for side, histories in enumerate((reads.info_owners, reads.state_owners)):
        for actor, history in histories.items():
            if side == 0:
                owners = {v for values in history.values() for v in values if v}
                counts["RoundInfos actors with more than one owner"] += len(owners) > 1
            for point, values in history.items():
                counts["ambiguous Owner updates"] += len(values) > 1
                changes.append((point, side, actor, values))
    changes.sort(key=lambda item: item[0])
    current = {}
    linked = (defaultdict(set), defaultdict(set))
    candidates = defaultdict(set)
    shared, multiple = set(), set()
    cursor = 0
    for point, key in sorted((point, key) for key, points in positions.items() for point in points):
        while cursor < len(changes) and changes[cursor][0] <= point:
            _, side, actor, values = changes[cursor]
            cursor += 1
            for previous in current.get((side, actor), ()):
                if previous:
                    linked[side][previous].discard(actor)
            current[side, actor] = values
            for controller in values:
                if controller:
                    linked[side][controller].add(actor)
        info = key[0]
        owners = current.get((0, info), ())
        states = {state for owner in owners if owner for state in linked[1].get(owner, ())}
        candidates[key].update(states)
        player = None
        if len(states) > 1:
            multiple.add(info)
        elif states and len(owners) == 1:
            controller, = owners
            state, = states
            if len(linked[0][controller]) > 1:
                shared.add(info)
            elif state in subjects and len(current[1, state]) == 1:
                player = state
        candidates[key].add(player)

    counts["RoundInfos actors whose controller names two players"] += len(multiple)
    counts["RoundInfos actors sharing a player with another info actor"] += len(shared)
    players = {key: next(iter(states)) for key, states in candidates.items()
               if len(states) == 1 and None not in states}
    counts["RoundInfos elements without a controller match"] = len(positions) - len(players)
    result = {}
    for key, points in positions.items():
        matches = [bindings.prior(*reads.windows[key[0], *point]["first"]) for point in points]
        link = player_info.reconcile(players.get(key), matches, witnesses=candidates[key] - {None})
        counts["RoundInfos elements recovered by PlayerInfo"] += link.source == "player_info" and link.player in subjects
        counts["RoundInfos elements with both player links"] += link.source == "both"
        counts["RoundInfos elements with conflicting player links"] += link.source == "conflict"
        result[key] = link
    unassigned = [key for key, link in result.items() if link.player not in subjects]
    counts["RoundInfos elements without a current player"] += len(unassigned)
    counts["RoundInfos actors without a player"] += len({actor for actor, _ in unassigned})
    return result


def _switch_times(export: Path) -> list:
    events = event_table(export / "events.parquet")
    times = events.filter(text_mask(events, "group", pc.equal, "switchTeams"))["time1"].to_pylist()
    for time in times:
        if not is_u32(time):
            raise ValueError(f"switchTeams event has no usable time: {time!r}")
    return sorted(times)


def _in_credit_reset(time_ms: int, switches: list, starts: list) -> bool:
    """Whether `time_ms` is in [a switchTeams, the first roundStarted after it)."""
    latest = bisect.bisect_right(switches, time_ms) - 1
    return latest >= 0 and bisect.bisect_right(starts, time_ms) == bisect.bisect_right(starts, switches[latest])


def _money_by_round(money: dict, subjects: dict, starts: list, counts: Counter) -> dict:
    """{(player state, round index): {field: [(time_ms, packet_id, value)]}};
    index -1 holds the writes before the first round."""
    per_round = defaultdict(lambda: defaultdict(list))
    for actor, rows in money.items():
        if actor not in subjects:
            counts["money component actors without a player"] += 1
            continue
        for t, packet, name, value in rows:
            index = bisect.bisect_right(starts, t) - 1
            counts["money rows before the first round"] += index < 0
            per_round[(actor, index)][name].append((t, packet, value))
    return per_round


def _overtime_resets(per_round, switches, starts):
    """A paired reset and the next start can bracket OT without switchTeams."""
    resets = set()
    for (player, window), fields in per_round.items():
        if window < 0 or window + 1 >= len(starts):
            continue
        zeroes = {(t, p) for t, p, v in fields.get("StartOfRoundMoney", ()) if p is not None and v == 0}
        if not zeroes:
            continue
        grants = {(t, p) for t, p, v in fields.get("TotalMoneyGranted", ()) if v == 5000}
        following = per_round.get((player, window + 1), {}).get("StartOfRoundMoney", ())
        if following and min(following, key=lambda v: _position(*v[:2]))[2] == 5000:
            resets.update((player, t, p) for t, p in zeroes & grants
                          if not _in_credit_reset(t, switches, starts))
    return resets


def _writes(per_round: dict, player: int, window: int, field: str, reset) -> tuple[list, list]:
    """(earlier writes, those of round `window`); `reset` marks the side switch's
    writes, which reach only the rounds after it."""
    earlier = [write for index in range(-1, window)
               for write in per_round.get((player, index), {}).get(field, ())]
    written = per_round.get((player, window), {}).get(field, ())
    return earlier, [write for write in written if not reset(player, *write[:2])]


def _money_low(per_round: dict, player: int, window: int, reset, start) -> int | None:
    """The lowest balance held during round `window`, or None."""
    carried, writes = _writes(per_round, player, window, "Money", reset)
    values = [_latest(carried)[2]] if carried else []
    values = [value for value in [start, *values] if value is not None]
    written = [value for _, _, value in writes]
    if any(value is None for value in written):
        return None
    return min(values + written, default=None)


def _fill_money(row: dict, per_round: dict, player: int, window: int, reset, counts: Counter) -> None:
    """The component-money columns of one snapshot."""
    earlier, written = _writes(per_round, player, window, "StartOfRoundMoney", reset)
    # An unchanged property is not sent again: its last value stands.
    if start := _latest(written or earlier):
        if start[2] != 0 or not reset(player, *start[:2]):
            row["start_money"] = start[2]
            counts["start money carried from an earlier round"] += not written
    row["money_low"] = _money_low(per_round, player, window, reset, row["start_money"])
    # RoundInfos closes the half with the reset balance too, so compare every write.
    money_writes = per_round.get((player, window), {}).get("Money")
    if money_writes:
        last = _latest(money_writes)[2]
        if row["end_money"] is not None:
            if last is None:
                counts["end money with an untyped last Money write"] += 1
            else:
                counts["end money equals the last Money write" if last == row["end_money"]
                       else "end money differs from the last Money write"] += 1
    elif row["end_money"] is not None:
        counts["end money without a Money write"] += 1
    earlier, written = _writes(per_round, player, window, "TotalMoneyGranted", reset)
    if granted := _latest(earlier + written):
        row["total_money_granted"] = granted[2]


def _fill_before_rewards(row: dict, writes: list, starts: list, window: int,
                         counts: Counter) -> None:
    hi = starts[window + 1] if window + 1 < len(starts) else None
    written = [write for write in writes if hi is None or write[0] < hi]
    if written:  # an unchanged value is not resent: the last write stands
        latest = _latest(written)
        row["end_money_before_rewards"] = latest[2]
        counts["end money before rewards carried from an earlier round"] += (
            latest[0] < starts[window])


def _snapshots(state: dict, players: dict, subjects: dict, reads: _Reads, rounds: tuple,
               switches: list, counts: Counter) -> list:
    """One row per (info actor, RoundInfos element), in publication order."""
    starts, round_numbers = rounds
    per_round = _money_by_round(reads.money, subjects, starts, counts)

    overtime = _overtime_resets(per_round, switches, starts)
    counts["overtime credit resets without switchTeams"] = len(overtime)

    def reset(player, time_ms, packet):
        return ((player, time_ms, packet) in overtime
                or _in_credit_reset(time_ms, switches, starts))

    counts["Money writes excluded from money_low as the side-switch credit reset"] = sum(
        _in_credit_reset(t, switches, starts)
        for fields in per_round.values() for t, _, _ in fields.get("Money", ()))
    filled = {member for member in START_MEMBERS
              if any(values.get(member) for values in state.values())}
    snapshots = []
    for (actor, index), values in sorted(state.items()):
        link = players[actor, index]
        player = link.player if link.player in subjects else None
        number = values.get("RoundNumber")
        if number is None:
            counts["RoundInfos elements without a RoundNumber"] += 1
        row = {"subject": subjects.get(player), "player_state_net_guid": player,
               "player_join_source": link.source, "controller_player_state_net_guid": link.controller,
               "controller_player_state_candidates": link.controller_candidates,
               "direct_player_state_net_guid": link.direct, "player_info_row_ordinals": link.ordinals,
               "round_infos_values": {member: values.get(member) for member in ROUND_INFO_MEMBERS},
               "owner_info_net_guid": actor, "round_index": index, "round_number": number,
               "start_money": None, "start_loadout_value": None,
               "end_money": values.get("EndOfRoundMoney"),
               "end_loadout_value": values.get("EndOfRoundLoadoutValue"),
               "end_money_before_rewards": None, "total_money_granted": None, "money_low": None,
               "round_infos_start_money": None, "round_infos_start_loadout_value": None}
        for member, column in START_MEMBERS.items():
            counts["RoundInfos start members non-zero"] += bool(values.get(member))
            if member in filled:
                row[column] = values.get(member)
        window = window_of_round(starts, round_numbers, number)
        if window is not None:
            _fill_before_rewards(row, reads.before_rewards.get(actor, ()), starts, window, counts)
            if player is not None:
                _fill_money(row, per_round, player, window, reset, counts)
        snapshots.append(row)
    snapshots.sort(key=lambda r: (
        r["subject"] or "",
        r["round_number"] if r["round_number"] is not None else -1,
        r["owner_info_net_guid"] is not None,
        r["owner_info_net_guid"] if r["owner_info_net_guid"] is not None else 0,
        r["round_index"]))
    return snapshots


def build(export: Path) -> dict:
    manifest = load_manifest(export)
    counts = Counter(dict.fromkeys(COUNT_KEYS, 0))
    fallback = []
    members = declared_members(export, manifest, OEPI_GROUP, names=ROUND_INFO_MEMBERS, fallback=fallback)
    subjects = manifest_subjects(manifest)
    rounds = read_round_starts(export)
    counts["roundStarted events without a round number"] = rounds[1].count(None)

    pending = pending_bodies()
    reads = _read(export, counts, pending)
    state, positions = _round_state(reads.windows, members, counts)
    bindings = player_info.Bindings.read(export, reads.links, manifest)
    players = _info_players(reads, positions, subjects, counts, bindings)
    snapshots = _snapshots(state, players, subjects, reads, rounds, _switch_times(export), counts)
    bodies = load_player_bodies(export, manifest, pending=pending).subjects
    purchases = _purchases(export, bodies, subjects, reads, rounds, counts)
    summary = {"checkpoint_only_member_handles": fallback, "round_snapshots": len(snapshots), "purchases": len(purchases),
               "players": len({r["subject"] for r in snapshots if r["subject"]}),
               "components_by_evidence": dict(sorted(Counter(p["evidence"] for p in purchases).items())),
               "purchases_by_transaction_source": dict(sorted(Counter(
                   "not replicated" if p["transaction_source"] is None else str(p["transaction_source"])
                   for p in purchases).items())),
               "start_members_reported": bool(counts["RoundInfos start members non-zero"])}
    return {"schema_version": SCHEMA_VERSION, "build": manifest.get("replay_build"),
            "round_snapshots": snapshots, "purchases": purchases, "summary": summary,
            "counts": closed_counts(counts, COUNT_KEYS)}


def window_of_round(starts, numbers, number):
    """Index into `starts` of the roundStarted event carrying `number`, or None."""
    if number is None:
        return None
    matches = [i for i, n in enumerate(numbers) if n == number]
    return matches[0] if len(matches) == 1 else None


def _purchases(export, bodies, subjects, reads: _Reads, rounds: tuple, counts) -> list:
    purchase, first_owner = reads.purchase, reads.first_owner
    starts, round_numbers = rounds
    counts["purchase actors"] = len(purchase)
    classes, conflicts = unique_names(selected_guid_names(export, purchase, actors=True))
    if conflicts:
        raise InputError("conflicting purchase actor classes")
    wanted = {p["Purchaseable"] for p in purchase.values() if p.get("Purchaseable")}
    items, conflicts = unique_names(selected_guid_names(export, wanted) if wanted else ())
    if conflicts:
        raise InputError("conflicting purchaseable paths")
    rows = []
    for actor, record in sorted(purchase.items(),
                                key=lambda kv: _position(kv[1].get("time_ms"), kv[0])):
        purchaseable = record.get("Purchaseable") or None
        buyer_guid = record.get("PurchasingPlayerState") or None
        buyer = subjects.get(buyer_guid)
        if buyer_guid is None:
            counts["purchases without a buyer"] += 1
        elif buyer is None:
            counts["purchases with an unknown buyer"] += 1
        owner = first_owner.get(actor)
        owner_subject = bodies.get(owner)
        if owner and owner_subject is None:
            counts["purchase owners without a player"] += 1
        other = None if buyer is None or owner_subject is None else buyer != owner_subject
        counts["purchases for another player"] += bool(other)
        source = record.get("PurchasableTransactionSource")
        counts["purchase source 2 with buyer == owner"] += bool(source == 2 and other is False)
        item = items.get(purchaseable)
        counts["purchases without a resolvable item"] += item is None
        time_ms = record.get("time_ms")
        number = None
        if type(time_ms) is not int:
            counts["purchases without a time"] += 1
        else:
            index = bisect.bisect_right(starts, time_ms) - 1
            if index < 0:
                counts["purchases before the first round"] += 1
            else:
                number = round_numbers[index]
        path = classes.get(actor)
        hit = EQUIPPABLE_BY_PATH.get(path)
        label = ABILITY_CLASSES.get(path)
        category = hit[1] if hit else None
        if path in ARMOR_BY_PATH:
            category = "armor"
        elif label and label.actor_category == "ability":
            category = "ability"
        evidence = "incomplete"
        if buyer and item:
            evidence = "buyer_and_item"
            counts["buyer and item identified"] += 1
        elif (category == "ability" and buyer_guid is None and item is None
              and purchaseable and not purchaseable & 1):
            evidence = "unattributed_ability"
            counts["unattributed ability components"] += 1
        rows.append({
            "evidence": evidence, "ability_name": label.ability_name if label else None,
            "ability_slot": label.ability_slot if label else None,
            "time_ms": time_ms, "round_number": number, "equippable_net_guid": actor,
            "equippable_class_path": path, "equippable_category": category,
            "equippable_name": hit[0] if hit else ARMOR_BY_PATH.get(path),
            "purchaseable_net_guid": purchaseable, "purchaseable": item,
            "buyer_subject": buyer, "buyer_player_state_net_guid": buyer_guid,
            "owner_subject": owner_subject, "purchased_for_other": other,
            "transaction_source": source,
            "is_current_session_purchase": record.get("bIsCurrentSessionPurchase")})
    return rows


def summarize(document: dict, out: Path):
    yield (f"{document['summary']['round_snapshots']} round snapshot(s) for "
           f"{document['summary']['players']} player(s), {document['summary']['purchases']} purchase(s)")
    yield from count_lines(document["counts"])
    yield f"  purchases by transaction source: {document['summary']['purchases_by_transaction_source']}"
    yield non_null_line(document["round_snapshots"],
                        ("subject", "round_number", "start_money", "end_money", "end_loadout_value",
                         "end_money_before_rewards", "total_money_granted", "money_low"))
    yield f"wrote {out}"


def main(argv=None) -> int:
    return run_json_cli(__doc__, build, summarize, argv, sources=[Path(__file__)])


if __name__ == "__main__":
    raise SystemExit(main())
