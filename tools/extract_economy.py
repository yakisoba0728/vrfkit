#!/usr/bin/env python3
"""Derive economy.json from an export: per-player per-round money and loadout
value, and the purchase log.

`round_snapshots` come from `OwnerExclusivePlayerInfo.RoundInfos`, an array of
(RoundNumber, StartOfRoundMoney, StartOfRoundLoadoutValue, EndOfRoundMoney,
EndOfRoundLoadoutValue). The exporter writes each changed member as a child row
`RoundInfos[i].<member>` next to the raw window; when a window has no child rows
(an export made without them) it is decoded from its bits with the member
handles the export declares (manifest net_field_export_groups, or
checkpoint_export_fields.parquet). Where a window has both they must agree, or
the run fails.

The `Start*` members were populated on 11.06-12.03 and zero on every observed
row from 12.04 through 13.11. Once any element of an export carries a non-zero value
for one, every value of that member is reported as `round_infos_start_money` /
`_loadout_value`, explicit zeros included; a member that is zero everywhere stays
null. `start_money` is the `MoneyManagementComponent.StartOfRoundMoney` write of
the round and `start_loadout_value` is null. The two start columns are not
interchangeable: on 12.03 they differ on 194 of the 200 snapshots, all of which
have both.
A round whose component write was not sent (an unchanged value is never resent)
takes the last earlier write and is counted.

For each RoundInfos update, join the info actor to the PlayerState that
shares its nonzero `Owner` at that time and packet. A clear ends that link.
The match must be unique in both directions and agree across all updates to
the element. Count and leave unassigned any snapshot that fails those checks.

`money_low` is the minimum of the component's `start_money`, the last
`Money` value before the round's roundStarted (the carry-in) and every
write in [roundStarted, next
roundStarted), except the writes in [switchTeams, next roundStarted), which are
the side switch's credit reset and are counted. An overtime reset without
`switchTeams` requires a zero start and 5000 grant in one packet and a
5000 start in the next round. The reset value is the next
round's carry-in. A carry-in or a write without a value is never guessed: the
first is left out, the second keeps `money_low` null.
`start_money` and `total_money_granted` leave the reset out in the same way: 8 ms
after the switch the replay writes 0 and 800 to them, which describe the next half.

`purchases` are the equippable actors that carry a `PurchasedItemComponent`
(`Purchaseable` resolved through net_guids.parquet, `PurchasingPlayerState`
joined to the manifest). `purchased_for_other` compares the buyer with the
subject the actor's first `Owner` names. `PurchasableTransactionSource` is null
when it was not replicated (0 is the default, so it is never sent): 2 is a
teammate's purchase (17 of 17 on 13.01/13.11 had buyer != owner), 12 and 14 are
the buyer's own.

`end_money` is the money `RoundInfos` closes the round with: after the round's
rewards on 13.01/13.05/13.10/13.11 and one china-13.11 export (equal to the
round's last `Money` write on every snapshot, the credit reset included, which
the replay also writes to the half's `EndOfRoundMoney`) but not on another china-13.11
export (0 of 50) or all of 13.08 (109 of 160), so it is reported with
`end_money_before_rewards` (the scalar `EndOfRoundBeforeRewardsMoney`) and never
summed or compared across builds; the tally of `Money` agreement is in the counts.

Rounds are the `roundStarted` events; the buy phase follows the event, so a
purchase belongs to the round whose event precedes it.
"""

from __future__ import annotations

import bisect
from collections import Counter, defaultdict
from pathlib import Path
from typing import NamedTuple

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import load_manifest, path_exists, run_json_cli
from domain_report import closed_counts
from equippable_table import EQUIPPABLE_BY_PATH
from export_scan import declaration_groups, is_u32, read_round_starts
from player_identity import PLAYER_STATE_GROUPS, load_player_bodies, manifest_subjects, pending_bodies
from wire_bits import (PROPERTY_SUFFIX, VALUE_COLUMNS, InputError, check_typed_column,
                       checkpoint_groups, indexed_member, iter_selected, optional_scalar, parse_array,
                       read_parquet, selected_guid_names, text_mask, unique_names)

SCHEMA_VERSION = 1
OEPI_GROUP = "/Script/ShooterGame.OwnerExclusivePlayerInfo"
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
_COLUMNS = ["time_ms", "packet_id", "actor_net_guid", "object_net_guid", "group_path", "field_name",
            "bit_count", "raw_bits", *VALUE_COLUMNS]

COUNT_KEYS = (
    "RoundInfos child rows", "RoundInfos child rows without a value", "RoundInfos raw windows",
    "RoundInfos windows from child rows",
    "RoundInfos windows decoded from bits", "RoundInfos windows with both (agreeing)",
    "RoundInfos windows with both (disagreeing)", "RoundInfos windows that did not decode",
    "RoundInfos start members non-zero", "RoundInfos elements without a RoundNumber",
    "RoundInfos actors without a player", "RoundInfos actors whose controller names two players",
    "RoundInfos actors with more than one owner",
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
    "purchase actors", "purchases without a buyer", "purchases with an unknown buyer",
    "purchases without a resolvable item", "purchases for another player",
    "purchase source 2 with buyer == owner", "purchases before the first round",
    "purchases without a time", "purchase owners without a player",
)


def declared_members(export: Path, manifest: dict, group_suffix: str, names=None) -> dict:
    """{handle: member name} the export declares for the group whose path ends
    with `group_suffix`, from the manifest's export groups and, when the export
    has checkpoint tables, from checkpoint_export_fields.parquet. A handle
    named two ways fails the run. `names` limits the result to those names; a
    suffix of `_<number>_<32 hex>` (the game's property GUID suffix) is
    removed first."""
    found: dict = {}

    def add(handle, name):
        if not isinstance(name, str):
            raise ValueError(f"{group_suffix} declaration has no name")
        name = PROPERTY_SUFFIX.sub("", name)
        if names is not None and name not in names:
            return
        if not is_u32(handle):
            raise ValueError(f"{group_suffix} declaration has an invalid handle")
        if found.setdefault(handle, name) != name:
            raise ValueError(f"{group_suffix} handle {handle} is declared as {found[handle]} "
                             f"and {name}")

    if "net_field_export_groups" in manifest:
        for path, fields in declaration_groups(manifest):
            if path.endswith(group_suffix):
                for field in fields:
                    add(field.get("handle"), field.get("name"))
    groups_path, fields_path = (export / "checkpoint_export_groups.parquet",
                                export / "checkpoint_export_fields.parquet")
    has_groups = path_exists(groups_path)
    if has_groups != path_exists(fields_path):
        raise ValueError(f"{group_suffix} checkpoint declaration tables are incomplete: "
                         "checkpoint_export_groups.parquet and "
                         "checkpoint_export_fields.parquet must exist together")
    if has_groups:
        groups, conflicts = checkpoint_groups(export, lambda path: path.endswith(group_suffix),
                                               checksum=False, optional_key="path_name_index")
        if conflicts:
            raise InputError(f"{group_suffix} checkpoint declarations conflict")
        for group in groups:
            for handle, name in group.fields:
                add(handle, name)
    return found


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


_FIELDS = pa.array([ROUND_INFOS, "Owner", BEFORE_REWARDS, *MONEY_FIELDS, *PURCHASE_FIELDS])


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
    purchase: dict  # equippable actor -> {field: value, "time_ms", "component"}


def _read(export: Path, counts: Counter, pending) -> _Reads:
    reads = _Reads(defaultdict(dict), defaultdict(dict), {},
                   defaultdict(lambda: {"child": {}, "raw": []}), defaultdict(list),
                   defaultdict(list), {})
    for ordinal, row in iter_selected(export / "fields.parquet", _COLUMNS, _mask,
                                      require_columns=True, collect=(pending,)):
        name, actor, group = row["field_name"], row["actor_net_guid"], row["group_path"]
        for key in ("actor_net_guid", "time_ms", "packet_id", "object_net_guid"):
            if (row[key] is not None or key == "actor_net_guid") and not is_u32(row[key]):
                raise InputError(f"fields row {ordinal} has invalid {key}")
        # Require the projection to agree with any raw evidence. Missing typed
        # values remain missing, including writes that interrupt a money history.
        if name == "Owner":
            if row["object_net_guid"] is not None:
                raise InputError("Owner must be an actor property")
            optional_scalar(row, "ref")
            _add_owner(reads, row, counts)
        elif name == BEFORE_REWARDS:
            if group == OEPI_GROUP:
                optional_scalar(row, "int")
                if row["time_ms"] is None:
                    counts["before rewards rows without a time"] += 1
                else:
                    reads.before_rewards[actor].append(
                        (row["time_ms"], row["packet_id"], row["value_i64"]))
        elif name == ROUND_INFOS or name.startswith(ROUND_INFOS + "["):
            if group == OEPI_GROUP:
                _add_round_infos(reads.windows[(actor, *_coordinate(row))], row, counts)
        elif group == MONEY_GROUP and name in MONEY_FIELDS:
            optional_scalar(row, "int")
            counts["money component rows"] += 1
            if row["value_i64"] is None:
                counts["money component rows without a value"] += 1
            if row["time_ms"] is None:
                counts["money rows without a time"] += 1
                continue
            reads.money[actor].append((row["time_ms"], row["packet_id"], name, row["value_i64"]))
        elif group == PURCHASED_GROUP and name in PURCHASE_FIELDS:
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
    group, actor, controller = row["group_path"], row["actor_net_guid"], row["value_i64"]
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


def _info_players(reads: _Reads, positions: dict, subjects: dict, counts: Counter) -> dict:
    """Match each element at its own updates, including clears and reconnects."""
    changes = []
    for side, histories in enumerate((reads.info_owners, reads.state_owners)):
        for actor, history in histories.items():
            if side == 0:
                owners = {v for values in history.values() for v in values if v}
                counts["RoundInfos actors with more than one owner"] += len(owners) > 1
            for point, values in history.items():
                counts["ambiguous Owner updates"] += len(values) > 1
                changes.append((point, side, actor, next(iter(values)) if len(values) == 1 else None))
    changes.sort(key=lambda item: item[0])
    current = {}
    linked = (defaultdict(set), defaultdict(set))
    candidates = defaultdict(set)
    shared, multiple = set(), set()
    cursor = 0
    for point, key in sorted((point, key) for key, points in positions.items() for point in points):
        while cursor < len(changes) and changes[cursor][0] <= point:
            _, side, actor, controller = changes[cursor]
            cursor += 1
            if previous := current.get((side, actor)):
                linked[side][previous].discard(actor)
            current[(side, actor)] = controller
            if controller:
                linked[side][controller].add(actor)
        info = key[0]
        controller = current.get((0, info))
        states = linked[1].get(controller, ())
        player = None
        if len(states) > 1:
            multiple.add(info)
        elif states:
            if len(linked[0][controller]) > 1:
                shared.add(info)
            elif (state := next(iter(states))) in subjects:
                player = state
        candidates[key].add(player)

    counts["RoundInfos actors whose controller names two players"] += len(multiple)
    counts["RoundInfos actors sharing a player with another info actor"] += len(shared)
    players = {key: next(iter(states)) for key, states in candidates.items()
               if len(states) == 1 and None not in states}
    unassigned = positions.keys() - players.keys()
    counts["RoundInfos elements without a current player"] += len(unassigned)
    counts["RoundInfos actors without a player"] += len({actor for actor, _ in unassigned})
    return players


def _switch_times(export: Path) -> list:
    events = read_parquet(export / "events.parquet", columns=["group", "time1"])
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
        player = players.get((actor, index))
        number = values.get("RoundNumber")
        if number is None:
            counts["RoundInfos elements without a RoundNumber"] += 1
        row = {"subject": subjects.get(player), "player_state_net_guid": player,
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
    members = declared_members(export, manifest, "OwnerExclusivePlayerInfo",
                               names=set(ROUND_INFO_MEMBERS))
    subjects = manifest_subjects(manifest)
    rounds = read_round_starts(export)
    counts["roundStarted events without a round number"] = rounds[1].count(None)

    pending = pending_bodies()
    reads = _read(export, counts, pending)
    state, positions = _round_state(reads.windows, members, counts)
    players = _info_players(reads, positions, subjects, counts)
    snapshots = _snapshots(state, players, subjects, reads, rounds, _switch_times(export), counts)
    bodies = load_player_bodies(export, manifest, pending=pending).subjects
    purchases = _purchases(export, bodies, subjects, reads, rounds, counts)
    summary = {"round_snapshots": len(snapshots), "purchases": len(purchases),
               "players": len({r["subject"] for r in snapshots if r["subject"]}),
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
        rows.append({
            "time_ms": time_ms, "round_number": number, "equippable_net_guid": actor,
            "equippable_class_path": path, "equippable_name": hit[0] if hit else None,
            "purchaseable_net_guid": purchaseable, "purchaseable": item,
            "buyer_subject": buyer, "buyer_player_state_net_guid": buyer_guid,
            "owner_subject": owner_subject, "purchased_for_other": other,
            "transaction_source": source,
            "is_current_session_purchase": record.get("bIsCurrentSessionPurchase")})
    return rows


def summarize(document: dict, out: Path):
    yield (f"{document['summary']['round_snapshots']} round snapshot(s) for "
           f"{document['summary']['players']} player(s), {document['summary']['purchases']} purchase(s)")
    for key, value in document["counts"].items():
        yield f"  {key}: {value}"
    yield f"  purchases by transaction source: {document['summary']['purchases_by_transaction_source']}"
    snapshots = document["round_snapshots"]
    yield "  non-null: " + ", ".join(
        f"{column} {sum(r[column] is not None for r in snapshots)}"
        for column in ("subject", "round_number", "start_money", "end_money", "end_loadout_value",
                       "end_money_before_rewards", "total_money_granted", "money_low"))
    yield f"wrote {out}"


def main(argv=None) -> int:
    return run_json_cli(__doc__, build, summarize, argv, sources=[Path(__file__)],
                        indent=None, sort_keys=False)


if __name__ == "__main__":
    raise SystemExit(main())
