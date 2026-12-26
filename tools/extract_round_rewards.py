#!/usr/bin/env python3
"""Derive round_rewards.parquet from an export: one row per TrackedRewards element.

`OwnerExclusivePlayerInfo.TrackedRewards` is the per-player list of economy
rewards of the current round. Its `Rewards` member is nine 32-bit windows the
overlay leaves raw; this view reads them from the parent array window
(`wire_bits.array_window`), so it does not depend on the child rows the export
splits out (11.06 emits none). Each window is read as a little-endian int32.
Index 1 is credits; what the other indices mean is in docs/DATA.md.

A row is one element's life: it starts when a slot appears or its RewardName
changes, and ends when the array is truncated below it, the name changes, or
the export ends. `first_ms` is the time of the window the life starts in and
`last_ms` of the last window that carries a leaf of it; no end time is
published. Slots are kept per index, and each window updates only the
leaves it carries, as Unreal sends only changed properties.

The credits are checked, not assumed: at each `EndOfRoundBeforeRewardsMoney`
write E, compare the player's Money with min(9000, E + the element credits
paid at round end), allowing the explicit reset and grant cases below.
Money can precede E at the same timestamp. Every round end is
counted into exactly one category below, zeros included (an E or a next Money
without a value is its own category, never skipped over). The player is joined
through the `Owner` value the two actors share; a run whose round ends could not
join a player and checked none fails. A child `Rewards` row that
differs from its parent window's leaf fails the run.
"""

from __future__ import annotations

import bisect
from collections import Counter, defaultdict
from contextlib import closing
from functools import lru_cache
from pathlib import Path
from typing import NamedTuple

import pyarrow as pa
import pyarrow.compute as pc
import pyarrow.parquet as pq

from atomic_io import load_manifest, parquet_cli
from check_unique_ids import decode as subject_unique_id
from export_scan import declaration_groups, is_u32
from player_identity import PLAYER_STATE_GROUPS, manifest_subjects
from validate_type_evidence import Bits, fname
from wire_bits import (PROPERTY_SUFFIX, InputError, array_window, check_typed_column, indexed_member,
                       iter_selected, optional_scalar, owner_reference, remember_component, require_projection,
                       require_selected_keys, require_text_columns, string_codes)

OEPI = "/Script/ShooterGame.OwnerExclusivePlayerInfo"
MONEY_GROUP = "/Script/ShooterGame.MoneyManagementComponent"
ARRAY = "TrackedRewards"
EORB = "EndOfRoundBeforeRewardsMoney"
PLAYERS = "AllPlayersObfuscatedPlayerInformation"
REWARDS_LEN = 9
CREDITS_INDEX = 1
#: The credit cap: every capped round end in the 60-export sample lands on it.
MAX_CREDITS = 9000
#: RewardGrantStrategy 1 is paid at round end (Kill credits, WinRound,
#: LoseRound, StrikeRecovery); 0 is paid when granted.
PAID_AT_ROUND_END = 1
#: Set the balance rather than add to it: 489 round ends land on exactly the
#: element's credits, whatever E was.
RESETS = frozenset({"GameStart", "OvertimeStart"})
#: AllPlayersObfuscatedPlayerInformation.ConnectionStatus that comes with
#: bIsAfk; 4 is the common value, and viewers disagree on 2 and 3.
DISCONNECTED = 1

#: More unexplained round ends than this share of the checked ones fails the
#: run: 0 of 8,624 on the 60-export sample, and over 94% when another
#: index or big-endian is read as credits.
MAX_UNEXPLAINED_PERCENT = 1

MEMBERS = ("RewardName", "InstancesOfReward", "RewardGrantStrategy", "Source")
SCHEMA = pa.schema([
    ("player_state_net_guid", pa.int64()), ("subject", pa.string()),
    ("info_net_guid", pa.int64()), ("slot", pa.int32()),
    ("first_ms", pa.int64()), ("last_ms", pa.int64()), ("end", pa.string()),
    ("reward_name", pa.string()), ("instances", pa.int64()),
    ("grant_strategy", pa.int32()), ("source", pa.int32()),
    ("credits", pa.int64()), ("rewards", pa.list_(pa.int64())),
])

UNCHANGED = "balance already the expected value, no Money row"
EARLY_GRANT = "equal, a round-start grant in earlier Money"
OVERTIME_GRANT = "equal, overtime reset plus missing-player grant"
EARLIER_MONEY = "Money written earlier at the timestamp of E"
ROUND_KEYS = (
    "round ends",
    *(f"round ends: {case}" for case in (
        "equal", "equal, a round-start grant added after E", "equal, the round-start grant already in E",
        EARLY_GRANT, "equal, save grant in E and missing-player grant after E",
        "equal, reset to the GameStart/OvertimeStart credits", OVERTIME_GRANT,
        "of the equal, capped at 9000", UNCHANGED, "player not connected or AFK", "unexplained",
        "no Money at or after E", "an element without Rewards", "info not joined to a PlayerState",
        "no TrackedRewards window yet", "unobserved reward slots", "E without a value",
        "next Money without a value", "earlier Money without a value")),
)
COUNT_KEYS = (
    "TrackedRewards windows", "windows with a zero trailer", "Rewards leaves",
    "child Rewards rows", "child Rewards rows equal to their leaf", "parent leaves without a child row",
    "element lives", "lives ended by truncation", "lives ended by rename", "lives open at the end",
    "unobserved slots truncated",
    "info actors", "info actors joined to a PlayerState", "players without a manifest subject",
    "SubjectUniqueId leaves not read", "child status rows equal to their leaf",
    "Money rows without a value", EARLIER_MONEY, *ROUND_KEYS,
)


def leaf_int(payload: bytes, width: int, signed: bool) -> int:
    if signed and not width:
        raise InputError("signed integer has no sign bit")
    value = int.from_bytes(payload, "little") & ((1 << width) - 1)
    return value - (1 << width) if signed and value >> (width - 1) else value


_WIDTHS = {"Rewards": 32, "RewardGrantStrategy": 2, "InstancesOfReward": 32, "Source": 3,
           "bIsAfk": 1, "ConnectionStatus": 3}
_STATUS = ("ConnectionStatus", "bIsAfk")
_REWARD_LEAVES = (*MEMBERS, "Rewards")
_COLUMNS = {"Rewards": None, "RewardName": "value_str", "bIsAfk": "value_bool"}


def _number(member, payload, width):
    if width != _WIDTHS[member]:
        raise InputError(f"{member} leaf of {width} bits")
    value = leaf_int(payload, width, signed=member in ("Rewards", "InstancesOfReward"))
    if member == "RewardGrantStrategy" and value not in (0, 1):
        raise InputError("unknown RewardGrantStrategy")
    if member == "ConnectionStatus" and not 1 <= value <= 4:
        raise InputError("unknown ConnectionStatus")
    return bool(value) if member == "bIsAfk" else value


# Match each group to its permitted properties through a single bit per route.
_GROUPS = {None: None, OEPI: 1, MONEY_GROUP: 2, **dict.fromkeys(PLAYER_STATE_GROUPS, 4)}
_NAMES = {EORB: 1, ARRAY: 1, PLAYERS: 1, "Owner": 1 | 4, "Money": 2}


@lru_cache(maxsize=2048)
def _name_code(value):
    if value is None:
        return None
    name = PROPERTY_SUFFIX.sub("", value)
    return 1 if name.startswith((ARRAY + "[", PLAYERS + "[")) else _NAMES.get(name, 0)


def _mask(batch):
    groups, names = batch.column("group_path"), batch.column("field_name")
    group = string_codes(pc.dictionary_encode(groups), lambda g: _GROUPS.get(g, 0), pa.uint8())
    name = string_codes(pc.dictionary_encode(names), _name_code, pa.uint8())
    return pc.not_equal(pc.bit_wise_and(group, name), 0)


@lru_cache(maxsize=2048)
def _label(raw):
    name = PROPERTY_SUFFIX.sub("", raw)
    root, nested, _ = name.partition("[")
    return (root, *indexed_member(name, root)) if nested else (name, None, name)


def _declarations(manifest: dict, problems: list[str]) -> dict[int, str]:
    if "net_field_export_groups" not in manifest:
        return {}
    declared = None
    for path, fields in declaration_groups(manifest):
        if path != OEPI:
            continue
        if declared is not None:
            raise ValueError("repeated OwnerExclusivePlayerInfo declaration")
        declared = {}
        for field in fields:
            handle, name = field.get("handle"), field.get("name")
            if (not is_u32(handle)
                    or not isinstance(name, str) or not name):
                raise ValueError("invalid OwnerExclusivePlayerInfo field")
            if handle in declared:
                problems.append(f"repeated OwnerExclusivePlayerInfo handle {handle}")
            declared[handle] = PROPERTY_SUFFIX.sub("", name)
    return declared or {}


class _Rows(NamedTuple):
    """The selected fields.parquet rows, filed by what they feed."""

    windows: defaultdict  # info actor -> [(position, channel, raw, bit_count)]
    children: dict  # (actor, packet, time, channel, slot, handle) -> unclaimed child
    eorb: defaultdict  # info actor -> [(position, E or None)]
    owners: defaultdict  # info actor -> its Owner values
    state_owners: defaultdict  # Owner value -> the player states that carry it
    money: defaultdict  # player state -> [(time_ms, packet_id, ordinal, Money or None)]
    player_windows: list  # (position, actor, channel, raw, bit_count)


class _Replay(NamedTuple):
    """Declarations and child rows shared by both arrays."""

    declared: dict
    children: dict
    counts: Counter
    problems: list


def _read_info(rows, position, row, declared, counts):
    t, packet, _ = position
    actor, channel, handle = row["actor_net_guid"], row["channel_index"], row["handle"]
    root, index, member = _label(row["field_name"])
    if declared and declared.get(handle) != member:
        raise InputError(f"{root} handle {handle} disagrees with its declaration")
    if index is None:
        if root == EORB:
            rows.eorb[actor].append((position, row["value_i64"]))
        elif root == "Owner":
            if row["value_i64"] != 0:  # A clear is known. An untyped owner blocks the join.
                rows.owners[actor].add(row["value_i64"])
        else:
            check_typed_column(row, None, f"unexpected {root} projection")
            window = channel, row["raw_bits"], row["bit_count"]
            if root == ARRAY:
                rows.windows[actor].append((position, *window))
            else:
                rows.player_windows.append((position, actor, *window))
        return

    if root == ARRAY and member in _REWARD_LEAVES:
        if member == "Rewards":
            counts["child Rewards rows"] += 1
    elif root == PLAYERS and member in _STATUS:
        column = "value_bool" if member == "bIsAfk" else "value_i64"
        if row[column] is None:
            raise InputError(f"child {member} row at {t} ms has no typed value")
    elif member in _REWARD_LEAVES or member in _STATUS:
        raise InputError(f"unexpected {root} member {member}")
    else:
        return
    key = actor, packet, t, channel, index, handle
    if key in rows.children:
        raise InputError(f"duplicate child {member} at {t} ms")
    rows.children[key] = row


def _read(export: Path, declared: dict, counts: Counter) -> _Rows:
    owners = {}
    rows = _Rows(defaultdict(list), {}, defaultdict(list), defaultdict(set), defaultdict(set),
                 defaultdict(list), [])
    columns = ["time_ms", "packet_id", "actor_net_guid", "group_path", "field_name", "handle",
               "bit_count", "raw_bits", "value_i64", "value_bool"]
    path = export / "fields.parquet"
    optional = ("channel_index", "object_net_guid", "value_f64", "value_str")
    with pq.ParquetFile(path, pre_buffer=False) as source:
        require_projection(source, columns)
        require_text_columns(source.schema_arrow, "group_path", "field_name")
        missing = dict.fromkeys(k for k in optional if k not in source.schema_arrow.names)
    nullable = [k for k in optional[:2] if k not in missing]

    def mask(batch):
        keep = _mask(batch)
        require_selected_keys(batch, keep, ("time_ms", "packet_id", "actor_net_guid", "handle"), nullable)
        return keep

    with closing(iter_selected(path, [*columns, *optional], mask)) as selected:
        for ordinal, row in selected:
            if missing:
                row.update(missing)
            group, actor = row["group_path"], row["actor_net_guid"]
            name = _label(row["field_name"])[0]
            position = row["time_ms"], row["packet_id"], ordinal
            if group != MONEY_GROUP and row["object_net_guid"] is not None:
                raise InputError(f"{group} must be an actor property")
            if name == "Owner":
                owner_reference(row)
            elif name in ("Money", EORB):
                optional_scalar(row, "int")
            if group == MONEY_GROUP:
                remember_component(owners, row)
                counts["Money rows without a value"] += row["value_i64"] is None
                rows.money[actor].append((*position, row["value_i64"]))
            elif group == OEPI:
                _read_info(rows, position, row, declared, counts)
            elif row["value_i64"]:
                rows.state_owners[row["value_i64"]].add(actor)
    return rows


def _claim(replay, key, member, payload, width, value):
    """Require one matching parent for every published or consulted child."""
    child = replay.children.pop(key, None)
    if child is None:
        if member == "Rewards":
            replay.counts["parent leaves without a child row"] += 1
        return
    column = _COLUMNS.get(member, "value_i64")
    check_typed_column(child, column, f"invalid {member} child", expected=value)
    if (member == "Rewards" or child["raw_bits"] is not None) and (
            child["raw_bits"] != payload or child["bit_count"] != width):
        replay.problems.append(f"child {member} row at {key[2]} ms differs from its parent leaf")
    elif member == "Rewards":
        replay.counts["child Rewards rows equal to their leaf"] += 1
    elif member in _STATUS:
        replay.counts["child status rows equal to their leaf"] += 1


def _read_players(replay, windows):
    seen = set()
    for position, actor, channel, raw, bits in windows:
        (length, _, leaves), _ = array_window(raw, bits, canonical=True)
        updates = defaultdict(dict)
        for index, handle, width, payload in leaves:
            member = replay.declared.get(handle)
            key = (actor, position[1], position[0], channel, index, handle)
            if key in seen:
                raise InputError("duplicate viewer update in one packet")
            seen.add(key)
            if member == "SubjectUniqueId":
                try:
                    value = subject_unique_id(payload, width)
                except ValueError:
                    value = None
                    replay.counts["SubjectUniqueId leaves not read"] += 1
            elif member in _STATUS:
                value = _number(member, payload, width)
                _claim(replay, key, member, payload, width, value)
            else:
                raise InputError(f"unexpected viewer handle {handle}")
            updates[index][member] = value
        yield position, actor, length, updates


def _changes(replay, source, leaves, base):
    """{slot: {reward index or member name: value}} of one window's leaves."""
    changed = defaultdict(dict)
    for index, handle, width, payload in leaves:
        member = replay.declared.get(handle)
        if member == "LocalizedRewardName":
            continue
        if member == "RewardName":
            bits = Bits(payload, width)
            value = fname(bits)
            if bits.remaining():
                raise InputError(f"RewardName leaf has residual bits at {source[2]} ms")
        elif member in _REWARD_LEAVES:
            value = _number(member, payload, width)
        else:
            raise InputError(f"unexpected TrackedRewards handle {handle}")
        _claim(replay, (*source, index, handle), member, payload, width, value)
        if member == "Rewards":
            replay.counts["Rewards leaves"] += 1
            member = handle - base
        if member in changed[index]:
            raise InputError("duplicate TrackedRewards member")
        changed[index][member] = value
    return changed


def _resize(slots: list, length: int, closed: list, counts: Counter) -> None:
    while len(slots) > length:
        element = slots.pop()
        if element is None:
            counts["unobserved slots truncated"] += 1
        else:
            closed.append((element, "ended by truncation"))
    slots.extend([None] * (length - len(slots)))


def _update(slots: list, changed: dict, position: tuple, closed: list) -> None:
    t, packet, _ = position
    for index, values in sorted(changed.items()):
        element = slots[index]
        if element is not None and "RewardName" in values and values["RewardName"] != element["RewardName"]:
            closed.append((element, "ended by rename"))
            # Unchanged leaves are not resent: the new life starts from the old values.
            element = dict(element, rewards=list(element["rewards"]), first_ms=t, first_packet=packet)
        elif element is None:
            element = {"slot": index, "first_ms": t, "first_packet": packet,
                       "rewards": [None] * REWARDS_LEN, **dict.fromkeys(MEMBERS)}
        element["last_ms"] = t
        for key, value in values.items():
            if isinstance(key, int):
                element["rewards"][key] = value
            else:
                element[key] = value
        slots[index] = element


def _replay_actor(replay: _Replay, actor: int, windows: list) -> tuple | None:
    """`(closed lives in order, snapshots)` of one info actor's windows, or None
    when a window cannot be read for want of declarations."""
    slots, closed, snapshots = [], [], []
    base = min((h for h, n in replay.declared.items() if n == "Rewards"), default=None)
    for position, channel, raw, bit_count in sorted(windows, key=lambda w: w[0]):
        t, packet, _ = position
        replay.counts["TrackedRewards windows"] += 1
        (length, _, leaves), trailer = array_window(raw, bit_count, canonical=True)
        replay.counts["windows with a zero trailer"] += trailer
        if length and base is None:
            replay.problems.append("TrackedRewards window observed without declared Rewards handles")
            return None
        _resize(slots, length, closed, replay.counts)
        _update(slots, _changes(replay, (actor, packet, t, channel), leaves, base), position, closed)
        observed = [dict(e, rewards=list(e["rewards"])) for e in slots if e is not None]
        snapshots.append((position, observed, len(observed) != length))
    closed.extend((element, "open") for element in slots if element is not None)
    return closed, snapshots


def _row(element: dict, how: str, actor: int, state, subject, counts: Counter) -> dict:
    counts[f"lives {how}" if how != "open" else "lives open at the end"] += 1
    counts["element lives"] += 1
    return {"player_state_net_guid": state, "subject": subject, "info_net_guid": actor,
            "slot": element["slot"], "first_ms": element["first_ms"], "last_ms": element["last_ms"],
            "end": how, "reward_name": element["RewardName"], "instances": element["InstancesOfReward"],
            "grant_strategy": element["RewardGrantStrategy"], "source": element["Source"],
            "credits": element["rewards"][CREDITS_INDEX], "rewards": list(element["rewards"])}


def _joined_players(rows):
    """A reconnect can change the controller while retaining one info actor.

    Every nonzero Owner needs a witness. No other info actor can also claim
    that PlayerState, even when one of its own controllers is unresolved.
    """
    candidates, claims = {}, defaultdict(set)
    for actor, controllers in rows.owners.items():
        states = set().union(*(rows.state_owners.get(owner, (None,)) for owner in controllers))
        for state in states:
            claims[state].add(actor)
        if len(states) == 1:
            candidates[actor] = states.pop()
    return {actor: state for actor, state in candidates.items() if state and len(claims[state]) == 1}


def _check_coverage(counts: Counter, problems: list) -> None:
    """Fail when too many checked round ends are unexplained, or none could be checked."""
    checked = sum(counts[key] for key in ROUND_KEYS if key.startswith("round ends: equal"))
    checked += sum(counts[key] for key in (
        f"round ends: {UNCHANGED}", "round ends: player not connected or AFK", "round ends: unexplained"))
    if counts["round ends: unexplained"] * 100 > checked * MAX_UNEXPLAINED_PERCENT:
        problems.append(f"{counts['round ends: unexplained']} of {checked} checked round ends are "
                        f"unexplained, over {MAX_UNEXPLAINED_PERCENT}%")
    if not checked and counts["round ends: info not joined to a PlayerState"]:
        problems.append(f"none of {counts['round ends']} round ends could be checked: "
                        f"{counts['round ends: info not joined to a PlayerState']} join no PlayerState")


def build(export: Path) -> tuple[list[dict], Counter, list[str]]:
    """`(rows, counts, problems)`; any problem means the rows are not trusted."""
    counts, problems = Counter(dict.fromkeys(COUNT_KEYS, 0)), []
    manifest = load_manifest(export)
    declared = _declarations(manifest, problems)
    rewards = sorted(h for h, n in declared.items() if n == "Rewards")
    if declared and rewards != list(range(rewards[0], rewards[0] + REWARDS_LEN) if rewards else []):
        problems.insert(0, f"Rewards is declared at handles {rewards}, not {REWARDS_LEN} consecutive ones")
    if problems:
        return [], counts, problems
    subjects = manifest_subjects(manifest)

    read = _read(export, declared, counts)
    replay = _Replay(declared, read.children, counts, problems)
    by_subject = _connection_history(_read_players(replay, read.player_windows))
    rows = []
    # A round end without a reward window is still an observation.
    for actor in read.eorb:
        read.windows.setdefault(actor, [])
    counts["info actors"] = len(read.windows)
    players = _joined_players(read)
    for actor, windows in read.windows.items():
        state = players.get(actor)
        subject = subjects.get(state)
        counts["info actors joined to a PlayerState"] += state is not None
        counts["players without a manifest subject"] += state is not None and subject is None
        replayed = _replay_actor(replay, actor, windows)
        if replayed is None:
            return [], counts, problems
        closed, snapshots = replayed
        rows.extend(_row(element, how, actor, state, subject, counts) for element, how in closed)
        _check_round_ends(counts, read.eorb.get(actor, []), snapshots, state,
                          read.money.get(state, []), by_subject.get(subject, []))

    if read.children:
        unmatched = Counter(declared.get(key[-1]) for key in read.children)
        for member, count in unmatched.items():
            problems.append(f"{count} child {member} row(s) have no leaf in their parent window")
    _check_coverage(counts, problems)
    return rows, counts, problems


def _connection_history(windows):
    """Bind status to the subject at each delta, clearing a reused viewer slot."""
    by_subject, viewers = defaultdict(list), defaultdict(dict)
    for position, actor, length, updates in sorted(windows, key=lambda w: w[0]):
        slots = viewers[actor]
        for index in list(slots):
            if index >= length:
                by_subject[slots.pop(index)].append((position, (actor, index), None, None))
        for index, delta in updates.items():
            key = (actor, index)
            old = slots.get(index)
            subject = delta.get("SubjectUniqueId", old)
            if old and old != subject:
                by_subject[old].append((position, key, None, None))
                del slots[index]
            if subject:
                slots[index] = subject
                for member in ("ConnectionStatus", "bIsAfk"):
                    if member in delta:
                        by_subject[subject].append((position, key, member, delta[member]))
    return by_subject


def _disconnected_at(events, position) -> bool:
    """Whether any viewer's latest slot for the player says DISCONNECTED or
    bIsAfk at this write. Viewers disagree on 2 and 3, so only these two count."""
    latest = {}
    for when, viewer, member, value in events:
        if when > position:
            break
        if member is None:
            latest.pop((viewer, "ConnectionStatus"), None)
            latest.pop((viewer, "bIsAfk"), None)
        else:
            latest[(viewer, member)] = value
    return any(value == DISCONNECTED if member == "ConnectionStatus" else bool(value)
               for (_, member), value in latest.items())


def _unchecked(before_rewards, state, snapshot) -> str | None:
    """Why a round end cannot be compared at all, or None."""
    if before_rewards is None:
        return "E without a value"
    if state is None:
        return "info not joined to a PlayerState"
    if snapshot is None:
        return "no TrackedRewards window yet"
    _, elements, incomplete = snapshot
    if incomplete or any(e["RewardGrantStrategy"] is None or e["RewardName"] is None for e in elements):
        return "unobserved reward slots"
    if any(e["rewards"][CREDITS_INDEX] is None for e in elements):
        return "an element without Rewards"
    return None


def _balance_index(position, money):
    """Prefer the first write after E in its tick, then the last one before it in that tick.

    Different actors can serialize in either order across packets. If no
    Money write shared the tick, retain the next write as a separate check.
    """
    i = bisect.bisect_left(money, position)
    if i and money[i - 1][0] == position[0] and (i == len(money) or money[i][0] > position[0]):
        return i - 1, True
    return i, False


def _compare(position, before_rewards, elements, money, counts):
    """Return the evidence category and the balance eligible for the cap tally."""
    t, packet, _ = position
    paid = sum(e["rewards"][CREDITS_INDEX] for e in elements if e["RewardGrantStrategy"] == PAID_AT_ROUND_END)
    now = [e for e in elements if e["RewardGrantStrategy"] != PAID_AT_ROUND_END
           and e["first_ms"] == t and e["rewards"][CREDITS_INDEX]]
    resets = [e["rewards"][CREDITS_INDEX] for e in now if e["RewardName"] in RESETS]
    granted = sum(e["rewards"][CREDITS_INDEX] for e in now if e["RewardName"] not in RESETS)
    expected = min(MAX_CREDITS, before_rewards + paid)
    with_grant = min(MAX_CREDITS, expected + granted)
    i, earlier = _balance_index(position, money)
    counts[EARLIER_MONEY] += earlier
    previous = money[i - 1][3] if i else None
    if len(resets) > 1:
        return None, None
    unchanged = previous in (resets or (expected, with_grant))
    if i == len(money):
        return (UNCHANGED if unchanged else "no Money at or after E"), None
    after = money[i][3]
    if after is None:
        return ("earlier Money without a value" if earlier else "next Money without a value"), None
    if resets:
        if after == resets[0]:
            return "equal, reset to the GameStart/OvertimeStart credits", None
        if (len(now) == 2 and {e["RewardName"] for e in now} == {"OvertimeStart", "MissingPlayer(s)"}
                and all(e["first_packet"] == packet for e in now) and money[i][0] == t
                and before_rewards == resets[0] and not paid and granted > 0
                and after == before_rewards + granted <= MAX_CREDITS):
            return OVERTIME_GRANT, None
    elif after == expected:
        return ("equal, the round-start grant already in E" if granted else "equal"), after
    elif granted and after == with_grant:
        return (EARLY_GRANT if earlier else "equal, a round-start grant added after E"), after
    elif (not earlier and previous is not None and len(now) == 2
          and {e["RewardName"] for e in now} in (
              {"LoseSaveRoundAttacker", "MissingPlayer(s)"},
              {"LoseSaveRoundDefender", "MissingPlayer(s)"})):
        # Two immediate grants can straddle E. Require independent evidence of
        # both balance steps, not just a matching subset.
        missing = next(e["rewards"][CREDITS_INDEX] for e in now if e["RewardName"] == "MissingPlayer(s)")
        save = granted - missing
        if (save > 0 and missing > 0 and previous + save == before_rewards
                and after == min(MAX_CREDITS, expected + missing)):
            return "equal, save grant in E and missing-player grant after E", after
    if unchanged and money[i][0] > t:
        return UNCHANGED, None
    return None, None


def _check_round_ends(counts, writes, snapshots, state, money, connection):
    money = sorted(money)
    times = [s[0] for s in snapshots]
    for position, before_rewards in writes:
        counts["round ends"] += 1
        at = bisect.bisect_right(times, position)
        snapshot = snapshots[at - 1] if at else None
        category = _unchecked(before_rewards, state, snapshot)
        after = None
        if category is None:
            category, after = _compare(position, before_rewards, snapshot[1], money, counts)
        if category is None:
            category = ("player not connected or AFK" if _disconnected_at(connection, position)
                        else "unexplained")
        counts[f"round ends: {category}"] += 1
        counts["round ends: of the equal, capped at 9000"] += after == MAX_CREDITS


def main(argv=None) -> int:
    return parquet_cli(__doc__, build, SCHEMA, "reward element(s)", argv, source=Path(__file__))


if __name__ == "__main__":
    raise SystemExit(main())
