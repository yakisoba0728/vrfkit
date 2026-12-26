#!/usr/bin/env python3
"""Derive round_rewards.parquet from an export: one row per TrackedRewards element.

`OwnerExclusivePlayerInfo.TrackedRewards` is the per-player list of economy
rewards of the current round. Its `Rewards` member is nine 32-bit windows the
overlay leaves raw; this view reads them from the parent array window
(`wire_bits.parse_array`), so it does not depend on the child rows the export
splits out (11.06 emits none). Each window is read as a little-endian int32.
Index 1 is credits; what the other indices mean is in docs/DATA.md.

A row is one element's life: it starts when a slot appears or its RewardName
changes, and ends when the array is truncated below it, the name changes, or
the export ends. `first_ms` is the time of the window the life starts in and
`last_ms` of the last window that carries a leaf of it; no end time is
published. Slots are kept per index, and each window updates only the
leaves it carries, as Unreal sends only changed properties.

The credits are checked, not assumed: at each `EndOfRoundBeforeRewardsMoney`
write E, the player's next `MoneyManagementComponent.Money` must equal
min(9000, E + the element credits paid at round end), and every round end is
counted into exactly one category below, zeros included (an E or a next Money
without a value is its own category, never skipped over). The player is joined
through the `Owner` value the two actors share; a run whose round ends could not
join a player and checked none fails. A child `Rewards` row that
differs from its parent window's leaf fails the run.
"""

from __future__ import annotations

import bisect
from collections import Counter, defaultdict
from pathlib import Path
from typing import NamedTuple

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import load_manifest, parquet_cli
from export_scan import declaration_groups
from player_identity import PLAYER_STATE_GROUPS, manifest_subjects
from validate_type_evidence import Bits, fname
from wire_bits import PROPERTY_SUFFIX, InputError, iter_selected, parse_array, property_names, text_mask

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

ROUND_KEYS = (
    "round ends",
    "round ends: equal",
    "round ends: equal, a round-start grant added after E",
    "round ends: equal, the round-start grant already in E",
    "round ends: equal, save grant in E and missing-player grant after E",
    "round ends: equal, reset to the GameStart/OvertimeStart credits",
    "round ends: of the equal, capped at 9000",
    "round ends: balance already the expected value, no Money row",
    "round ends: player not connected or AFK",
    "round ends: unexplained",
    "round ends: no Money at or after E",
    "round ends: an element without Rewards",
    "round ends: info not joined to a PlayerState",
    "round ends: no TrackedRewards window yet",
    "round ends: unobserved reward slots",
    "round ends: E without a value",
    "round ends: next Money without a value",
)
COUNT_KEYS = (
    "TrackedRewards windows", "windows with a zero trailer", "Rewards leaves",
    "child Rewards rows", "child Rewards rows equal to their leaf", "parent leaves without a child row",
    "element lives", "lives ended by truncation", "lives ended by rename", "lives open at the end",
    "unobserved slots truncated",
    "info actors", "info actors joined to a PlayerState", "players without a manifest subject",
    "SubjectUniqueId leaves not read", "child status rows equal to their leaf",
    "Money rows without a value",
    *ROUND_KEYS,
)


def array_window(raw: bytes, bit_count: int):
    """parse_array, plus the optional zero IntPacked after the index
    terminator that the Rust walker accepts when exactly 8 bits remain."""
    try:
        return parse_array(raw, bit_count), False
    except InputError as exc:
        if str(exc) != "array has residual root bits" or bit_count < 16:
            raise
    value = int.from_bytes(raw, "little")
    if value >> (bit_count - 8):
        raise InputError("array has residual root bits")
    width = bit_count - 8
    return parse_array((value & ((1 << width) - 1)).to_bytes((width + 7) // 8, "little"), width), True


def leaf_int(payload: bytes, width: int, signed: bool) -> int:
    value = int.from_bytes(payload, "little") & ((1 << width) - 1)
    return value - (1 << width) if signed and value >> (width - 1) else value


def subject_unique_id(raw: bytes, bit_count: int) -> str:
    """An FUniqueNetIdRepl as replicated here: one byte, the type FString
    ("Riot"), the id FString; all bits consumed."""
    bits = Bits(raw, bit_count)
    bits.bits(8)
    bits.fstring()
    subject = bits.fstring()
    if bits.remaining():
        raise ValueError("SubjectUniqueId has residual bits")
    return subject


def _mask(batch):
    info = text_mask(batch, "group_path", pc.equal, OEPI)
    name = property_names(batch.column("field_name"))
    ours = pc.and_(info, pc.or_(
        pc.or_(pc.starts_with(name, ARRAY), pc.is_in(name, value_set=pa.array([EORB, "Owner"]))),
        pc.starts_with(name, PLAYERS)))
    state = text_mask(batch, "group_path", pc.is_in, pa.array(PLAYER_STATE_GROUPS))
    state_owner = pc.and_(state, pc.equal(name, "Owner"))
    money = pc.and_(text_mask(batch, "group_path", pc.equal, MONEY_GROUP), pc.equal(name, "Money"))
    return pc.or_(pc.or_(ours, state_owner), money)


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
            if (type(handle) is not int or not 0 <= handle <= 0xFFFFFFFF
                    or not isinstance(name, str) or not name):
                raise ValueError("invalid OwnerExclusivePlayerInfo field")
            if handle in declared:
                problems.append(f"repeated OwnerExclusivePlayerInfo handle {handle}")
            declared[handle] = PROPERTY_SUFFIX.sub("", name)
    return declared or {}


class _Rows(NamedTuple):
    """The selected fields.parquet rows, filed by what they feed."""

    windows: defaultdict  # info actor -> [(time_ms, packet_id, ordinal, raw, bit_count)]
    children: dict  # (actor, packet, time, "TrackedRewards[i", handle) -> a child Rewards window
    eorb: defaultdict  # info actor -> [(position, E or None)]
    owners: defaultdict  # info actor -> its Owner values
    state_owners: defaultdict  # Owner value -> the player states that carry it
    money: defaultdict  # player state -> [(time_ms, packet_id, ordinal, Money or None)]
    player_windows: list  # (position, actor, length, {slot: status members})
    parent_status: dict  # (actor, packet, time, slot, member) -> the parent leaf
    child_status: list  # ((actor, packet, time, slot, member), the child value)


def _read_players(rows: _Rows, position: tuple, actor: int, row: dict, declared: dict,
                  counts: Counter) -> None:
    (length, _, leaves), _ = array_window(row["raw_bits"], row["bit_count"])
    updates = defaultdict(dict)
    for index, handle, width, payload in leaves:
        member = declared.get(handle)
        if member == "SubjectUniqueId":
            try:
                updates[index][member] = subject_unique_id(payload, width)
            except ValueError:
                updates[index][member] = None
                counts["SubjectUniqueId leaves not read"] += 1
        elif member in ("ConnectionStatus", "bIsAfk"):
            value = leaf_int(payload, width, signed=False)
            updates[index][member] = value
            rows.parent_status[(actor, position[1], position[0], index, member)] = value
    rows.player_windows.append((position, actor, length, updates))


def _read_info(rows: _Rows, position: tuple, name: str, row: dict, declared: dict,
               counts: Counter) -> None:
    """File one OwnerExclusivePlayerInfo row."""
    t, packet, ordinal = position
    actor = row["actor_net_guid"]
    if name == ARRAY:
        rows.windows[actor].append((t, packet, ordinal, row["raw_bits"], row["bit_count"]))
    elif name == EORB:
        rows.eorb[actor].append((position, row["value_i64"]))
    elif name == "Owner":
        if row["value_i64"]:
            rows.owners[actor].add(row["value_i64"])
    elif name == PLAYERS:
        _read_players(rows, position, actor, row, declared, counts)
    elif name.startswith(PLAYERS + "["):
        slot, _, member = name[len(PLAYERS) + 1:].partition("].")
        if member in ("ConnectionStatus", "bIsAfk"):
            value = row["value_i64"] if member == "ConnectionStatus" else row["value_bool"]
            rows.child_status.append(((actor, packet, t, int(slot), member), value))
    elif declared.get(row["handle"]) == "Rewards":
        counts["child Rewards rows"] += 1
        rows.children[(actor, packet, t, name.partition("]")[0], row["handle"])] = \
            (row["raw_bits"], row["bit_count"])


def _read(export: Path, declared: dict, counts: Counter) -> _Rows:
    rows = _Rows(defaultdict(list), {}, defaultdict(list), defaultdict(set), defaultdict(set),
                 defaultdict(list), [], {}, [])
    columns = ["time_ms", "packet_id", "actor_net_guid", "group_path", "field_name", "handle",
               "bit_count", "raw_bits", "value_i64", "value_bool"]
    for ordinal, row in iter_selected(export / "fields.parquet", columns, _mask):
        group, raw_name, actor = row["group_path"], row["field_name"], row["actor_net_guid"]
        name = PROPERTY_SUFFIX.sub("", raw_name) if raw_name is not None else None
        position = row["time_ms"], row["packet_id"], ordinal
        if group == MONEY_GROUP:
            counts["Money rows without a value"] += row["value_i64"] is None
            rows.money[actor].append((*position, row["value_i64"]))
        elif group != OEPI:
            if row["value_i64"]:
                rows.state_owners[row["value_i64"]].add(actor)
        else:
            _read_info(rows, position, name, row, declared, counts)
    return rows


def _check_child_status(rows: _Rows, counts: Counter, problems: list) -> None:
    for key, value in rows.child_status:
        if value is None:
            # A child row without its typed value is not a status of 0 or 1.
            raise ValueError(f"child {key[4]} row at {key[2]} ms has no typed value")
        if key not in rows.parent_status or rows.parent_status[key] != int(value):
            problems.append(f"child {key[4]} row at {key[2]} ms differs from its parent leaf")
        else:
            counts["child status rows equal to their leaf"] += 1


class _Replay(NamedTuple):
    """What replaying any actor's TrackedRewards windows reads and reports to."""

    declared: dict  # handle -> member name
    children: dict  # the child Rewards rows no leaf has claimed yet
    counts: Counter
    problems: list


def _check_child(replay: _Replay, key: tuple, payload: bytes, width: int) -> None:
    child = replay.children.pop(key, None)
    if child is None:
        replay.counts["parent leaves without a child row"] += 1
    elif child != (payload, width):
        replay.problems.append(f"child Rewards row at {key[2]} ms differs from its parent leaf")
    else:
        replay.counts["child Rewards rows equal to their leaf"] += 1


def _changes(replay: _Replay, actor: int, position: tuple, leaves: list) -> dict:
    """{slot: {reward index or member name: value}} of one window's leaves."""
    t, packet = position[:2]
    base = min((h for h, n in replay.declared.items() if n == "Rewards"), default=None)
    changed = defaultdict(dict)
    for index, handle, width, payload in leaves:
        member = replay.declared.get(handle)
        if member == "Rewards":
            replay.counts["Rewards leaves"] += 1
            if width != 32:
                raise InputError(f"Rewards leaf of {width} bits at {t} ms")
            _check_child(replay, (actor, packet, t, f"{ARRAY}[{index}", handle), payload, width)
            changed[index][handle - base] = leaf_int(payload, width, signed=True)
        elif member == "RewardName":
            bits = Bits(payload, width)
            changed[index][member] = fname(bits)
            if bits.remaining():
                raise InputError(f"RewardName leaf has residual bits at {t} ms")
        elif member in MEMBERS:
            changed[index][member] = leaf_int(payload, width, signed=member == "InstancesOfReward")
    return changed


def _resize(slots: list, length: int, closed: list, counts: Counter) -> None:
    while len(slots) > length:
        element = slots.pop()
        if element is None:
            counts["unobserved slots truncated"] += 1
        else:
            closed.append((element, "ended by truncation"))
    slots.extend([None] * (length - len(slots)))


def _update(slots: list, changed: dict, t: int, closed: list) -> None:
    for index, values in sorted(changed.items()):
        element = slots[index]
        if element is not None and "RewardName" in values and values["RewardName"] != element["RewardName"]:
            closed.append((element, "ended by rename"))
            # Unchanged leaves are not resent: the new life starts from the old values.
            element = dict(element, rewards=list(element["rewards"]), first_ms=t)
        elif element is None:
            element = {"slot": index, "first_ms": t, "rewards": [None] * REWARDS_LEN,
                       **dict.fromkeys(MEMBERS)}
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
    for t, packet, ordinal, raw, bit_count in sorted(windows, key=lambda w: w[:3]):
        replay.counts["TrackedRewards windows"] += 1
        (length, _, leaves), trailer = array_window(raw, bit_count)
        replay.counts["windows with a zero trailer"] += trailer
        if length and "Rewards" not in replay.declared.values():
            replay.problems.append("TrackedRewards window observed without declared Rewards handles")
            return None
        _resize(slots, length, closed, replay.counts)
        _update(slots, _changes(replay, actor, (t, packet), leaves), t, closed)
        observed = [dict(e, rewards=list(e["rewards"])) for e in slots if e is not None]
        snapshots.append(((t, packet, ordinal), observed, len(observed) != length))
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


def _joined_player(actor: int, rows: _Rows, subjects: dict, counts: Counter) -> tuple:
    """`(PlayerState, subject)` of an info actor; None where the Owner values name none or several."""
    owners = rows.owners.get(actor, ())
    joined = set().union(*(rows.state_owners.get(o, ()) for o in owners))
    state = joined.pop() if len(joined) == 1 else None
    counts["info actors joined to a PlayerState"] += state is not None
    subject = subjects.get(state)
    if state is not None and subject is None:
        counts["players without a manifest subject"] += 1
    return state, subject


def _check_coverage(counts: Counter, problems: list) -> None:
    """Fail when too many checked round ends are unexplained, or none could be checked."""
    checked = sum(counts[key] for key in ROUND_KEYS if key.startswith("round ends: equal"))
    checked += sum(counts[key] for key in (
        "round ends: balance already the expected value, no Money row",
        "round ends: player not connected or AFK", "round ends: unexplained"))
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
    _check_child_status(read, counts, problems)
    by_subject = _connection_history(read.player_windows)
    replay = _Replay(declared, read.children, counts, problems)
    rows = []
    # A round end without a reward window is still an observation.
    for actor in read.eorb:
        read.windows.setdefault(actor, [])
    counts["info actors"] = len(read.windows)
    for actor, windows in read.windows.items():
        state, subject = _joined_player(actor, read, subjects, counts)
        replayed = _replay_actor(replay, actor, windows)
        if replayed is None:
            return [], counts, problems
        closed, snapshots = replayed
        rows.extend(_row(element, how, actor, state, subject, counts) for element, how in closed)
        _check_round_ends(counts, read.eorb.get(actor, []), snapshots, state,
                          read.money.get(state, []), by_subject.get(subject, []))

    if read.children:
        problems.append(f"{len(read.children)} child Rewards row(s) have no leaf in their parent window")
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
    if incomplete:
        return "unobserved reward slots"
    if any(e["rewards"][CREDITS_INDEX] is None for e in elements):
        return "an element without Rewards"
    return None


def _compare(position: tuple, before_rewards: int, elements: list, money: list) -> tuple:
    """`(category, Money after E)` of a comparable round end; a None category
    is a Money value the rewards do not explain."""
    t = position[0]
    paid = sum(e["rewards"][CREDITS_INDEX] for e in elements if e["RewardGrantStrategy"] == PAID_AT_ROUND_END)
    now = [e for e in elements if e["RewardGrantStrategy"] != PAID_AT_ROUND_END
           and e["first_ms"] == t and e["rewards"][CREDITS_INDEX]]
    resets = [e["rewards"][CREDITS_INDEX] for e in now if e["RewardName"] in RESETS]
    granted = sum(e["rewards"][CREDITS_INDEX] for e in now if e["RewardName"] not in RESETS)
    expected = min(MAX_CREDITS, before_rewards + paid)
    with_grant = min(MAX_CREDITS, expected + granted)
    i = bisect.bisect_left(money, position)
    if i == len(money):
        previous = money[-1][3] if money else None
        if previous in (expected, with_grant) and money[-1][0] < t:
            return "balance already the expected value, no Money row", None
        return "no Money at or after E", None
    after, previous = money[i][3], money[i - 1][3] if i else None
    if after is None:
        return "next Money without a value", None
    if resets:
        if after == resets[-1]:
            return "equal, reset to the GameStart/OvertimeStart credits", None
    elif after == expected:
        return ("equal, the round-start grant already in E" if granted else "equal"), after
    elif granted and after == with_grant:
        return "equal, a round-start grant added after E", after
    elif (previous is not None and len(now) == 2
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
    if previous in (expected, with_grant) and money[i][0] > t:
        return "balance already the expected value, no Money row", None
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
            category, after = _compare(position, before_rewards, snapshot[1], money)
        if category is None:
            category = ("player not connected or AFK" if _disconnected_at(connection, position)
                        else "unexplained")
        counts[f"round ends: {category}"] += 1
        counts["round ends: of the equal, capped at 9000"] += after == MAX_CREDITS


def main(argv=None) -> int:
    return parquet_cli(__doc__, build, SCHEMA, "reward element(s)", argv, source=Path(__file__))


if __name__ == "__main__":
    raise SystemExit(main())
