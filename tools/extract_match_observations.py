#!/usr/bin/env python3
"""Extract conservative, joined match observations from a vrfkit export.

Publishes observations and their evidence, never a game metric the replay
cannot support. PurchasedItemComponent rows are snapshots; only Money
decreases are economic events, except those between `switchTeams` and the
next `roundStarted` (no buy phase is open): the team-switch credit reset,
published as `money_decreases_in_team_switch_window`, never as purchases.

RoundInfos start money was populated through 12.03. From 12.04 through
13.11 every start was zero. Suppress all-zero starts and count them. Keep
explicit zeros when another start in the export is nonzero.

An equip interval ends at the next inventory write or at the inventory actor's
close, whichever comes first, and `end_boundary` names which. A `weapon_guid`
of 0 is the wire's empty hand (a null reference), not a weapon.
"""

from __future__ import annotations

import bisect
import itertools
import json
import math
import re
from collections import Counter, defaultdict
from functools import cache
from operator import itemgetter
from pathlib import Path

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import is_file, run_json_cli, sha256_file
from domain_report import source_files
from export_scan import is_i64, is_u32
from player_identity import PLAYER_STATE_GROUPS
from wire_bits import (InputError, column_rows, load_net_guids, read_parquet, read_selected,
                       require_text_columns, text_mask)


MAGAZINE_PATH = "MagazineAmmo"
SHOT_EFFECT_ID = "ReplayPlayContinuousEffectAtLocation.EffectID"
#: Gun-scoped RPC whose actor is the magazine's outer (the weapon).
WEAPON_RPC = "MulticastPlayContinuousEffectFromClient.EffectID"
#: Each ammo decrease by how many WEAPON_RPC rows of its weapon lie within 300 ms.
WEAPON_RPC_TALLY = ("no_weapon", "none", "unique", "multiple")
ROUND_MONEY_RE = re.compile(r"RoundInfos\[(\d+)\]\.(StartOfRoundMoney|EndOfRoundMoney)$")
TEAM_ECONOMY_RE = re.compile(
    r"TeamEconomy\[(\d+)\]\.(LoadoutValue|AverageLoadoutValue)$"
)
PURCHASE_FIELDS = {
    "PurchasingPlayerState",
    "Purchaseable",
    "PurchasableTransactionSource",
}
#: Streams with a same-packet conflict tally, in published order.
AMBIGUOUS_KINDS = ("ammo", "inventory", "reload", "defuse", "round_balance", "team_loadout",
                   "money", "purchased_item", "owner_info", "player_owner")
#: Why an equip interval ended; `actors_unavailable` means no close could be read.
EQUIP_END_BOUNDARIES = ("inventory_change", "ambiguous_same_packet", "untyped_value", "actor_close",
                        "end_of_stream", "actors_unavailable")
# A missing typed write ends an interval at a known row, separately from
# the None produced when several writes in one packet conflict.
_UNTYPED = object()
_COMPONENTS = {"CurrentState": "EquippableStateMachineComponent",
               "AuthResourceAmount": "AmmoComponent", "Money": "MoneyManagementComponent"}
_UNTYPED_FIELDS = ("CurrentState", "CurrentEquippable", "NewCurrentEquippable", "AuthResourceAmount",
                   "Money", "DefuseProgress", "Owner", "LoadoutValue", "AverageLoadoutValue",
                   "StartOfRoundMoney", "EndOfRoundMoney", *sorted(PURCHASE_FIELDS),
                   SHOT_EFFECT_ID, WEAPON_RPC)
EVIDENCE_RULES = {
    "untyped": "an unreadable scalar write breaks the observation history for that value",
    "scalar_dedup": "consecutive equal values collapse by time_ms, packet_id",
    "same_packet_conflict": "conflicting values become unknown boundaries, never value-sorted transitions",
    "equip_end": ("an equip interval ends at the next inventory write or the inventory actor's "
                  "close, whichever comes first"),
    "ammo_shot_join": ("a decrease carries a global EffectID observation and a count "
                       "of its weapon's gun-scoped RPCs within +/-300ms; neither is a "
                       "shot count"),
    "round_start_money": ("RoundInfos.StartOfRoundMoney is published only if at least "
                          "one unambiguous start in this export was nonzero"),
    "defuse_completion": "events.spikeDefused is authoritative; progress is never completion",
    "purchase": "PurchasedItemComponent rows are snapshots; Money decreases are separate events",
    "money_team_switch": ("a Money decrease at or after switchTeams and before the "
                          "next roundStarted (or the end of the stream) is published "
                          "in money_decreases_in_team_switch_window, not "
                          "money_decreases, and is never a snapshot's nearest decrease"),
}


def _collapse(samples):
    """Keep value changes from one replicated scalar stream.

    The source row ordinal breaks `(time_ms, packet_id)` ties. Conflicting
    values in one packet have no observable order, so they become an explicit
    unknown boundary, never a value-sorted invented transition.
    """
    result = []
    ambiguous = 0
    previous = object()
    ordered = sorted(samples, key=itemgetter(0, 1, 2))
    size = len(ordered)
    index = 0
    while index < size:
        time_ms, packet_id, _, value = ordered[index]
        end = index + 1
        conflict = False
        while end < size:
            other_time, other_packet, _, other = ordered[end]
            if other_time != time_ms or other_packet != packet_id:
                break
            if other is not value and other != value:
                conflict = True
            end += 1
        if conflict:
            result.append((time_ms, packet_id, None))
            previous = object()
            ambiguous += 1
        elif value != previous:
            result.append((time_ms, packet_id, value))
            previous = value
        index = end
    return result, ambiguous


def _changes(samples):
    """Return `(time, previous, value, delta)` after replication collapse."""
    values, ambiguous = _collapse(samples)
    return [
        (time_ms, before, after, after - before)
        for (_, _, before), (time_ms, _, after) in itertools.pairwise(values)
        if before is not None and after is not None
    ], ambiguous


def _team_switch_windows(switches: list[int], round_starts: list[int]) -> list[tuple]:
    """`[switchTeams, first roundStarted after it)` per switch; end None = end of stream.

    A side switch resets credits (800 at half time, 5000 in overtime) with an
    ordinary `Money` write while no buy phase is open: 5,616 corpus decreases,
    all 7-10 ms after the switch. Keyed on the decrease's own time, not its
    collapsed interval: a player already on 800 gets no reset sample, and an
    interval rule took 105 real buys.
    """
    windows = []
    for switch in switches:
        index = bisect.bisect_right(round_starts, switch)
        windows.append((switch, round_starts[index] if index < len(round_starts) else None))
    return windows


def _team_switch_window(windows: list[tuple], time_ms: int) -> tuple | None:
    """The first window containing `time_ms`, or None."""
    for start, end in windows:
        if start <= time_ms and (end is None or time_ms < end):
            return start, end
    return None


def _round_context(round_starts: list[int], time_ms: int) -> int | None:
    """Zero-based replay round ordinal, or null before the first round event."""
    index = bisect.bisect_right(round_starts, time_ms) - 1
    return index if index >= 0 else None


def _timeline(samples, ambiguous=None, key=None):
    """Return replication-collapsed `(time, packet)` keys and values, adding
    same-packet conflicts to `ambiguous[key]` when supplied."""
    compact, conflicts = _collapse(samples)
    if ambiguous is not None:
        ambiguous[key] += conflicts
    return [(sample[0], sample[1]) for sample in compact], [sample[2] for sample in compact]


def _value_at(timeline, time_ms: int, packet_id: int):
    """Return the last known scalar value at a packet, preserving unknowns."""
    keys, values = timeline
    index = bisect.bisect_right(keys, (time_ms, packet_id)) - 1
    return values[index] if index >= 0 else None


def _event_times(path):
    times = {"roundStarted": [], "spikeDefused": [], "switchTeams": []}
    columns = ["group", "time1"]
    events = read_parquet(path, columns=columns)
    require_text_columns(events.schema, "group")
    for ordinal, (group, time) in enumerate(column_rows(events.select(columns))):
        if group in times:
            if not is_u32(time):
                raise InputError(f"events row {ordinal} has invalid time1")
            times[group].append(time)
    for values in times.values():
        values.sort()
    return times


def _observation_fields(path):
    # Keep selected rows in physical order without retaining all field columns.
    scalar_names = pa.array(sorted(PURCHASE_FIELDS | {
        "AuthResourceAmount", "CurrentEquippable", "NewCurrentEquippable",
        "CurrentState", "Money", "DefuseProgress", "LoadoutValue",
        "AverageLoadoutValue", "Owner", SHOT_EFFECT_ID, WEAPON_RPC,
    }))
    pattern = "^(?:" + ROUND_MONEY_RE.pattern + "|" + TEAM_ECONOMY_RE.pattern + ")"

    def observed(names):
        return pc.or_kleene(pc.is_in(names, value_set=scalar_names),
                            pc.match_substring_regex(names, pattern))

    keys = ("time_ms", "packet_id", "actor_net_guid")
    columns = [*keys, "object_net_guid", "group_path", "field_name", "value_i64", "value_f64"]
    return read_selected(path, columns, lambda batch: text_mask(batch, "field_name", observed),
                         u32_keys=keys, nullable_u32=("object_net_guid",),
                         text_columns=("group_path", "field_name"))


def _reference(name, value):
    if value is not None and not is_u32(value):
        raise InputError(f"invalid value_i64 NetGUID for {name}")
    return value


def _slot(text):
    # The writer formats an unsigned index in decimal without leading zeros.
    if len(text) <= 10:
        index = int(text)
        if is_u32(index) and str(index) == text:
            return index
    raise InputError("invalid slot in field_name")


def _near(sorted_times: list[int], time_ms: int, window_ms: int) -> int:
    """How many of `sorted_times` lie within +/-window_ms of time_ms."""
    return (bisect.bisect_right(sorted_times, time_ms + window_ms)
            - bisect.bisect_left(sorted_times, time_ms - window_ms))


def _nearby_money(events, time_ms):
    """Count decreases within two seconds and keep the first observed tie."""
    if not events:
        return 0, None
    low = bisect.bisect_left(events, (time_ms - 2000,))
    high = bisect.bisect_left(events, (time_ms + 2000, len(events)), low)
    if low == high:
        return 0, None
    at = bisect.bisect_left(events, (time_ms,), low, high)
    if at == low:
        return high - low, events[at][2]
    # The last earlier time may repeat. Its first observation wins that tie.
    before = bisect.bisect_left(events, (events[at - 1][0],), low, at)
    nearest = events[before]
    if at < high and (events[at][0] - time_ms, events[at][1]) < (time_ms - nearest[0], nearest[1]):
        nearest = events[at]
    return high - low, nearest[2]


def _stable_rows(rows: list[dict]) -> list[dict]:
    """Sort output independently of Parquet's physical row order: by time, then
    by the row's canonical JSON text. Only rows that share a time pay for the
    text; the order is the same as sorting every row on (time, text)."""
    def clock(row):
        return row.get("time_ms", row.get("from_ms"))

    ordered, result = sorted(rows, key=clock), []
    for _, tied in itertools.groupby(ordered, key=clock):
        tied = list(tied)
        if len(tied) > 1:
            tied.sort(key=lambda row: json.dumps(row, sort_keys=True, separators=(",", ":")))
        result.extend(tied)
    return result


class _Streams:
    """The selected rows filed by stream; samples are (time, packet, ordinal, value)."""

    def __init__(self):
        self.magazine = defaultdict(list)
        self.inventory = defaultdict(list)
        self.state_machine = defaultdict(list)
        self.money = defaultdict(list)
        self.defuse_progress = defaultdict(list)
        self.balances = defaultdict(list)
        self.team_samples = defaultdict(list)
        self.purchase_updates = defaultdict(list)
        self.owner_info_controllers = defaultdict(list)
        self.player_controllers = defaultdict(list)
        self.state_groups = {}
        self.shot_times = []
        self.weapon_rpc_times = defaultdict(list)
        self.nonfinite_defuse = 0
        self.missing_component_guid = 0
        self.untyped = dict.fromkeys(_UNTYPED_FIELDS, 0)


def _check_value(name, integer, floating) -> None:
    if integer is not None and not is_i64(integer):
        raise InputError(f"invalid value_i64 for {name}")
    if floating is not None and type(floating) is not float:
        raise InputError(f"invalid value_f64 for {name}")
    if integer is not None and floating is not None:
        raise InputError(f"both value_i64 and value_f64 populated for {name}")


def _read_streams(export_dir: Path, path_of: dict) -> _Streams:
    fields = _observation_fields(export_dir / "fields.parquet")
    streams = _Streams()
    for row, (time_ms, packet_id, actor, obj, group, name, integer, floating) in enumerate(zip(
        fields["time_ms"], fields["packet_id"], fields["actor_net_guid"],
        fields["object_net_guid"], fields["group_path"], fields["field_name"],
        fields["value_i64"], fields["value_f64"], strict=True,
    )):
        group = group or ""
        _check_value(name, integer, floating)
        if name in _COMPONENTS:
            if not group.endswith(_COMPONENTS[name]):
                continue
            if not obj:
                streams.missing_component_guid += 1
                continue
        if name == "CurrentState":
            # By component: an equippable actor can own several.
            streams.untyped[name] += integer is None
            state = _UNTYPED if integer is None else _reference(name, integer)
            streams.state_machine[obj].append((time_ms, packet_id, row, state))
        elif name in ("CurrentEquippable", "NewCurrentEquippable"):
            if group.endswith("AresInventory"):
                streams.untyped[name] += integer is None
                weapon = _UNTYPED if integer is None else _reference(name, integer)
                # Current and New have no documented order inside a packet.
                # Keyed by component AND actor: the actor alone joins wrong.
                streams.inventory[(obj, actor, name)].append(
                    (time_ms, packet_id, row, weapon))
        elif name == "AuthResourceAmount":
            if path_of.get(obj) == MAGAZINE_PATH:
                streams.untyped[name] += integer is None
                streams.magazine[obj].append((time_ms, packet_id, row, integer))
        elif name == "Money":
            streams.untyped[name] += integer is None
            streams.money[obj].append((time_ms, packet_id, row, integer))
        elif name == "DefuseProgress" and group.endswith("TimedBomb_C"):
            if integer is not None:
                raise InputError("DefuseProgress requires value_f64")
            streams.untyped[name] += floating is None
            if floating is not None and not math.isfinite(floating):
                streams.nonfinite_defuse += 1
                floating = None
            streams.defuse_progress[actor].append((time_ms, packet_id, row, floating))
        elif name == "Owner":
            if group.endswith("OwnerExclusivePlayerInfo"):
                streams.untyped[name] += integer is None
                # A cleared controller (zero) ends the join.
                streams.owner_info_controllers[actor].append(
                    (time_ms, packet_id, row, _reference(name, integer)))
            elif group in PLAYER_STATE_GROUPS:
                streams.untyped[name] += integer is None
                # The inverse controller -> player state link.
                streams.player_controllers[actor].append((time_ms, packet_id, row, _reference(name, integer)))
                streams.state_groups[actor] = group
        elif name in ("LoadoutValue", "AverageLoadoutValue"):
            if group.endswith("BaseTeamState"):
                streams.untyped[name] += integer is None
                streams.team_samples[(actor, "BaseTeamState", None, time_ms, packet_id, name)].append(integer)
        elif name in PURCHASE_FIELDS and group.endswith("PurchasedItemComponent"):
            streams.untyped[name] += integer is None
            if name != "PurchasableTransactionSource":
                _reference(name, integer)
            streams.purchase_updates[(actor, obj)].append((time_ms, packet_id, row, name, integer))
        elif name == SHOT_EFFECT_ID and group.endswith("ReplayEffectComponent_ClassNetCache"):
            streams.untyped[name] += integer is None
            streams.shot_times.append(time_ms)
        elif (name == WEAPON_RPC and group.startswith("/Game/Equippables/Guns/")
              and group.endswith("_ClassNetCache")):
            streams.untyped[name] += integer is None
            streams.weapon_rpc_times[actor].append(time_ms)
        elif match := ROUND_MONEY_RE.fullmatch(name or ""):
            slot, value_kind = match.groups()
            streams.untyped[value_kind] += integer is None
            streams.balances[(actor, _slot(slot), value_kind)].append((time_ms, packet_id, row, integer))
        elif match := TEAM_ECONOMY_RE.fullmatch(name or ""):
            slot, value_kind = match.groups()
            streams.untyped[value_kind] += integer is None
            streams.team_samples[(
                actor, "BombGameState.TeamEconomy", _slot(slot), time_ms, packet_id, value_kind
            )].append(integer)
    streams.shot_times.sort()
    for times in streams.weapon_rpc_times.values():
        times.sort()
    return streams


def _collapsed(samples, ambiguous: Counter, kind: str) -> list:
    """`_collapse`'s value changes, its conflicts added to `ambiguous[kind]`."""
    compact, conflicts = _collapse(samples)
    ambiguous[kind] += conflicts
    return compact


def _ammo_changes(streams: _Streams, outer_of: dict, round_starts: list,
                  ambiguous: Counter) -> tuple[list, dict, dict]:
    """(changes, decreases by weapon-RPC count, magazine increases by weapon)."""
    changes = []
    tally = dict.fromkeys(WEAPON_RPC_TALLY, 0)
    increases = defaultdict(list)
    for component, samples in streams.magazine.items():
        weapon = outer_of.get(component)
        compact = _collapsed(samples, ambiguous, "ammo")
        for (before_ms, before_packet, before), (time_ms, packet_id, after) in itertools.pairwise(compact):
            if before is None or after is None or before == after:
                continue
            delta = after - before
            if weapon is not None and delta > 0:
                start = bisect.bisect_left(round_starts, before_ms)
                if start == len(round_starts) or round_starts[start] > time_ms:
                    increases[weapon].append({
                        "time_ms": time_ms, "packet_id": packet_id,
                        "before_ms": before_ms, "before_packet_id": before_packet,
                        "magazine_component_guid": component,
                        "before": before, "after": after, "delta": delta,
                    })
            rpcs = None
            if delta < 0:
                rpcs = _near(streams.weapon_rpc_times.get(weapon, []), time_ms, 300) if weapon else None
                tally[WEAPON_RPC_TALLY[1 + min(rpcs, 2)] if weapon else "no_weapon"] += 1
            changes.append({
                "time_ms": time_ms,
                "magazine_component_guid": component,
                "weapon_guid": weapon,
                "before": before,
                "after": after,
                "delta": delta,
                "kind": "decrease" if delta < 0 else "increase",
                "round_start_within_150ms": bool(_near(round_starts, time_ms, 150)),
                # Global timing only: EffectID has no demonstrated weapon join.
                "global_effect_id_within_300ms": (
                    bool(_near(streams.shot_times, time_ms, 300)) if delta < 0 else None
                ),
                "weapon_rpc_within_300ms": rpcs,
            })
    return changes, tally, increases


def _close_positions(export_dir: Path) -> dict | None:
    """{actor: sorted (time, packet) of its closes}; None without actors.parquet."""
    path = export_dir / "actors.parquet"
    if not is_file(path):
        return None
    keys = ("time_ms", "packet_id", "actor_net_guid")
    rows = read_selected(path, [*keys, "event"],
                         lambda batch: text_mask(batch, "event", pc.equal, "close"),
                         u32_keys=keys, text_columns=("event",))
    closes = defaultdict(list)
    for time_ms, packet_id, actor in zip(*(rows[key] for key in keys), strict=True):
        closes[actor].append((time_ms, packet_id))
    for positions in closes.values():
        positions.sort()
    return closes


def _interval_end(compact: list, index: int, closes: list | None) -> tuple[int | None, str]:
    """(end time, boundary) of the value written at `compact[index]`."""
    start = compact[index][:2]
    write = compact[index + 1] if index + 1 < len(compact) else None
    if closes is not None:
        at = bisect.bisect_left(closes, start)
        if at < len(closes) and (write is None or closes[at] < write[:2]):
            return closes[at][0], "actor_close"
    if write is not None:
        if write[2] is _UNTYPED:
            return write[0], "untyped_value"
        return write[0], "inventory_change" if write[2] is not None else "ambiguous_same_packet"
    return None, "actors_unavailable" if closes is None else "end_of_stream"


def _equip_intervals(inventory: dict, outer_of: dict, closes: dict | None,
                     ambiguous: Counter) -> list:
    intervals = []
    for (component, actor, source_field), samples in inventory.items():
        compact = _collapsed(samples, ambiguous, "inventory")
        actor_closes = None if closes is None else closes.get(actor, [])
        for index, (start_ms, _, weapon) in enumerate(compact):
            if weapon is None or weapon is _UNTYPED:
                continue
            end_ms, boundary = _interval_end(compact, index, actor_closes)
            intervals.append({
                "inventory_component_guid": component,
                "inventory_actor_guid": actor,
                "owner_guid": outer_of.get(component),
                "source_field": source_field,
                "weapon_guid": weapon,
                "from_ms": start_ms,
                "to_ms": end_ms,
                "duration_ms": end_ms - start_ms if end_ms is not None else None,
                "end_boundary": boundary,
            })
    return intervals


def _component_reloads(component: int, compact: list, path_of: dict, outer_of: dict,
                       round_starts: list) -> list:
    """The reload intervals of one state machine's collapsed state changes."""
    intervals = []
    open_start = open_state = None
    left_censored = True
    entry_boundary = "first_observation"
    prior_boundary = "first_observation"
    next_reset = 0

    def close_interval(end_ms, end_packet, boundary):
        nonlocal open_start, open_state
        if open_start is None:
            return
        right_censored = boundary != "state_change"
        observed_span = None if end_ms is None else end_ms - open_start[0]
        intervals.append({
            "state_machine_guid": component,
            "weapon_guid": outer_of.get(component), "state_guid": open_state,
            "from_ms": open_start[0], "from_packet_id": open_start[1],
            "to_ms": end_ms, "to_packet_id": end_packet,
            "observed_span_ms": observed_span,
            "duration_ms": observed_span if not left_censored and not right_censored else None,
            "closed_by_state_change": boundary == "state_change",
            "start_boundary": entry_boundary,
            "left_censored": left_censored, "right_censored": right_censored,
            "end_boundary": boundary,
        })
        open_start = open_state = None

    for time_ms, packet_id, state in compact:
        # Round events have no packet id, so their order against an update
        # at the same time is unknown: reset the entry evidence first.
        while next_reset < len(round_starts) and round_starts[next_reset] <= time_ms:
            close_interval(round_starts[next_reset], None, "round_reset")
            prior_boundary = "after_round_reset"
            next_reset += 1
        state_path = path_of.get(state) if state is not None else None
        if state_path is None:
            boundary = "unknown_state_path" if state is not None else "ambiguous_same_packet"
            if state is _UNTYPED:
                boundary = "untyped_value"
            close_interval(time_ms, packet_id, boundary)
            prior_boundary = "after_" + boundary
            continue
        is_reload = state_path.rsplit("/", 1)[-1] in {"ReloadState", "ReloadStateEmpty"}
        if is_reload and open_start is None:
            open_start, open_state = (time_ms, packet_id), state
            entry_boundary = prior_boundary
            left_censored = prior_boundary != "known_nonreload_transition"
        elif not is_reload:
            close_interval(time_ms, packet_id, "state_change")
            prior_boundary = "known_nonreload_transition"
    if open_start is not None:
        if next_reset < len(round_starts):
            close_interval(round_starts[next_reset], None, "round_reset")
        else:
            close_interval(None, None, "end_of_stream")
    return intervals


def _magazine_increases(reloads: list, increases_by_weapon: dict) -> list:
    """Increases inside each reload; also writes the three join keys onto it."""
    joined = []
    for interval in reloads:
        weapon = interval["weapon_guid"]
        end = interval["to_ms"]
        start_key = (interval["from_ms"], interval["from_packet_id"])
        end_key = ((end, interval.get("to_packet_id")) if end is not None else None)
        evidence = []
        if weapon is not None and interval["end_boundary"] == "state_change":
            evidence = [change for change in increases_by_weapon[weapon]
                        if start_key < (change["time_ms"], change["packet_id"]) < end_key]
        interval["magazine_increase_count"] = len(evidence)
        interval["magazine_increase_join"] = (
            "same_weapon_outer_guid; observed_interval" if evidence else None
        )
        interval["reset_boundary_crossed"] = interval["end_boundary"] == "round_reset"
        for change in evidence:
            joined.append({
                "state_machine_guid": interval["state_machine_guid"],
                "weapon_guid": weapon,
                "reload_from_ms": interval["from_ms"],
                "reload_from_packet_id": interval["from_packet_id"],
                "reload_to_ms": end,
                "reload_to_packet_id": interval.get("to_packet_id"),
                "magazine_component_guid": change["magazine_component_guid"],
                "time_ms": change["time_ms"],
                "packet_id": change["packet_id"],
                "before_ms": change["before_ms"],
                "before_packet_id": change["before_packet_id"],
                "before": change["before"],
                "after": change["after"],
                "delta": change["delta"],
                "evidence": "reload-state interval with same-weapon magazine increase",
            })
    return joined


def _defuse_progress(samples_by_bomb: dict, ambiguous: Counter) -> list:
    transitions = []
    for bomb_guid, samples in samples_by_bomb.items():
        changes, conflicts = _changes(samples)
        ambiguous["defuse"] += conflicts
        for time_ms, before, after, delta in changes:
            if not delta:
                continue
            transitions.append({
                "time_ms": time_ms,
                "bomb_guid": bomb_guid,
                "before_seconds": before,
                "after_seconds": after,
                "delta_seconds": delta,
                "kind": "increase" if delta > 0 else "decrease",
                # Completion is the replay event below, never a threshold.
                "authoritative_completion": False,
            })
    return transitions


def _round_balances(streams: _Streams, ambiguous: Counter) -> tuple[list, int]:
    """RoundInfos money, joined to the player state owned by the same controller."""
    info_timelines = {info: _timeline(samples, ambiguous, "owner_info")
                      for info, samples in streams.owner_info_controllers.items()}
    player_timelines = {player: _timeline(samples, ambiguous, "player_owner")
                        for player, samples in streams.player_controllers.items()}
    balances = []
    for (info_guid, slot, value_kind), samples in streams.balances.items():
        for time_ms, packet_id, value in _collapsed(samples, ambiguous, "round_balance"):
            if value is None:
                continue
            controller = _value_at(info_timelines.get(info_guid, ([], [])), time_ms, packet_id)
            players = [
                player for player, timeline in player_timelines.items()
                if controller not in (None, 0) and _value_at(timeline, time_ms, packet_id) == controller
            ]
            player = players[0] if len(players) == 1 else None
            join_source = "unavailable"
            if player is not None:
                state = ("Swiftplay_EoRCredits_PlayerState"
                         if streams.state_groups[player] == PLAYER_STATE_GROUPS[1] else "BombPlayerState")
                join_source = f"OwnerExclusivePlayerInfo.Owner@time -> {state}.Owner@time"
            balances.append({
                "time_ms": time_ms,
                "packet_id": packet_id,
                "owner_exclusive_info_guid": info_guid,
                "owner_controller_guid": controller,
                "player_state_guid": player,
                "player_join_source": join_source,
                "round_info_slot": slot,
                "value_kind": value_kind,
                "money": value,
            })
    starts = [row for row in balances if row["value_kind"] == "StartOfRoundMoney"]
    if starts and not any(row["money"] for row in starts):
        return [row for row in balances if row["value_kind"] != "StartOfRoundMoney"], len(starts)
    return balances, 0


def _team_loadouts(team_samples: dict, ambiguous: Counter) -> list:
    by_team = defaultdict(lambda: defaultdict(dict))
    for (team_guid, source, slot, time_ms, packet_id, value_kind), samples in sorted(team_samples.items()):
        values = set(samples)
        if len(values) == 1:
            value = values.pop()
        else:
            value = None
            ambiguous["team_loadout"] += 1
        by_team[(team_guid, source, slot)][(time_ms, packet_id)][value_kind] = value
    loadouts = []
    for (team_guid, source, slot), by_time in by_team.items():
        for (time_ms, _), values in sorted(by_time.items()):
            total = values.get("LoadoutValue")
            average = values.get("AverageLoadoutValue")
            loadouts.append({
                "time_ms": time_ms,
                "team_state_guid": team_guid,
                "team_slot": slot,
                "loadout_value": total,
                "average_loadout_value": average,
                "average_times_five_matches_total": (
                    average * 5 == total if average is not None and total is not None else None
                ),
                "source": source,
            })
    return loadouts


def _money_decreases(money: dict, outer_of: dict, switch_windows: list,
                     ambiguous: Counter) -> tuple[list, list]:
    """(decreases, decreases inside a team-switch window)."""
    decreases, in_switch_window = [], []
    for component, samples in money.items():
        player = outer_of.get(component)
        changes, conflicts = _changes(samples)
        ambiguous["money"] += conflicts
        for time_ms, before, after, delta in changes:
            if delta >= 0:
                continue
            decrease = {
                "time_ms": time_ms,
                "money_component_guid": component,
                "player_state_guid": player,
                "before": before,
                "after": after,
                "amount": -delta,
                "evidence": "MoneyManagementComponent.Money decrease",
            }
            window = _team_switch_window(switch_windows, time_ms)
            if window is None:
                decreases.append(decrease)
                continue
            # Kept, not dropped, and kept apart, so it is never a snapshot's
            # nearest decrease.
            in_switch_window.append({
                **decrease,
                "team_switch_ms": window[0],
                "next_round_start_ms": window[1],
                "evidence": ("MoneyManagementComponent.Money decrease between "
                             "switchTeams and the next roundStarted (end of "
                             "stream if none); no buy phase is open"),
            })
    return decreases, in_switch_window


def _purchase_transitions(updates: list, ambiguous: Counter):
    """(time, packet, state) each time a component's (buyer, item) pair changes."""
    state = {}
    previous_pair = object()
    ordered = sorted(updates)
    index = 0
    while index < len(ordered):
        time_ms, packet_id = ordered[index][:2]
        end = index + 1
        while end < len(ordered) and ordered[end][:2] == (time_ms, packet_id):
            end += 1
        packet_updates = ordered[index:end]
        # In row order; a field with two values in one packet is left out
        # of the forward-filled state rather than given a numeric winner.
        for name in sorted({update[3] for update in packet_updates}):
            values = {update[4] for update in packet_updates if update[3] == name}
            if len(values) != 1:
                ambiguous["purchased_item"] += 1
                state.pop(name, None)
            else:
                state[name] = values.pop()
        pair = (state.get("PurchasingPlayerState"), state.get("Purchaseable"))
        if not all(pair):
            previous_pair = object()
        elif pair != previous_pair:
            previous_pair = pair
            yield time_ms, packet_id, state
        index = end


def _transaction_snapshots(purchase_updates: dict, decreases: list, round_starts: list,
                           ambiguous: Counter) -> list:
    money_by_player = defaultdict(list)
    for event in decreases:
        if event["player_state_guid"] is not None:
            money_by_player[event["player_state_guid"]].append(event)

    @cache
    def buyer_index(player):
        return sorted((event["time_ms"], i, event)
                      for i, event in enumerate(money_by_player.get(player, ())))

    snapshots = []
    for (actor, component), updates in purchase_updates.items():
        for time_ms, packet_id, state in _purchase_transitions(updates, ambiguous):
            buyer = state["PurchasingPlayerState"]
            nearby, nearest = _nearby_money(buyer_index(buyer), time_ms)
            snapshots.append({
                "time_ms": time_ms,
                "source_packet_id": packet_id,
                "round_ordinal": _round_context(round_starts, time_ms),
                "purchased_item_component_actor_guid": actor,
                "purchased_item_component_object_guid": component,
                "purchasing_player_state_guid": buyer,
                "purchaseable_guid": state["Purchaseable"],
                "transaction_source": state.get("PurchasableTransactionSource"),
                "nearby_money_decrease_count_2s": nearby,
                "nearest_money_decrease_ms": nearest["time_ms"] if nearest else None,
                "nearest_money_decrease_amount": nearest["amount"] if nearest else None,
                "evidence": "PurchasedItemComponent state transition; not a purchase ledger",
            })
    return snapshots


def _attribution_coverage(equip_intervals: list, round_balances: list) -> dict:
    joined = [row for row in round_balances if row["player_state_guid"] is not None]
    return {
        "equip_owner_outer": {
            "joined": sum(row["owner_guid"] is not None for row in equip_intervals),
            "total": len(equip_intervals),
            "source": "net_guids.outer_net_guid(InventoryComponent)",
        },
        "round_balance_player": {
            "joined": len(joined),
            "total": len(round_balances),
            "source": "; ".join(sorted({row["player_join_source"] for row in joined})) or "unavailable",
        },
    }


def build(export_dir: Path) -> dict:
    """Build evidence-labelled observations for one export directory."""
    required = ("fields.parquet", "net_guids.parquet", "events.parquet")
    missing = [name for name in required if not (export_dir / name).is_file()]
    if missing:
        raise ValueError(f"missing required export tables: {', '.join(missing)}")

    net = load_net_guids(export_dir, "path", "outer_net_guid")
    path_of = {guid: path for guid, (path, _) in net.items() if path}
    outer_of = {guid: outer for guid, (_, outer) in net.items() if outer is not None}
    events = _event_times(export_dir / "events.parquet")
    round_starts, defuse_events = events["roundStarted"], events["spikeDefused"]
    switch_windows = _team_switch_windows(events["switchTeams"], round_starts)
    streams = _read_streams(export_dir, path_of)

    ambiguous = Counter()
    ammo_changes, weapon_rpc_tally, increases = _ammo_changes(streams, outer_of, round_starts, ambiguous)
    equip_intervals = _equip_intervals(streams.inventory, outer_of, _close_positions(export_dir), ambiguous)
    reload_intervals = [
        interval for component, samples in streams.state_machine.items()
        for interval in _component_reloads(component, _collapsed(samples, ambiguous, "reload"),
                                           path_of, outer_of, round_starts)
    ]
    reload_increases = _magazine_increases(reload_intervals, increases)
    progress_transitions = _defuse_progress(streams.defuse_progress, ambiguous)
    round_balances, suppressed = _round_balances(streams, ambiguous)
    team_loadouts = _team_loadouts(streams.team_samples, ambiguous)
    money_decreases, switch_window_decreases = _money_decreases(
        streams.money, outer_of, switch_windows, ambiguous)
    snapshots = _transaction_snapshots(streams.purchase_updates, money_decreases, round_starts, ambiguous)

    observations = {
        "schema_version": 1,
        "evidence_rules": dict(EVIDENCE_RULES),
        "ammo_changes": _stable_rows(ammo_changes),
        "equip_intervals": _stable_rows(equip_intervals),
        "reload_intervals": _stable_rows(reload_intervals),
        "reload_magazine_increases": _stable_rows(reload_increases),
        "defuse_progress_transitions": _stable_rows(progress_transitions),
        "defuse_completions": [
            {"time_ms": time_ms, "source": "events.spikeDefused", "authoritative": True}
            for time_ms in defuse_events
        ],
        "round_balances": _stable_rows(round_balances),
        "suppressed_zero_round_starts": suppressed,
        "team_loadouts": _stable_rows(team_loadouts),
        "money_decreases": _stable_rows(money_decreases),
        "money_decreases_in_team_switch_window": _stable_rows(switch_window_decreases),
        "team_switch_windows": {
            "switches": len(switch_windows),
            "closed_by_round_start": sum(end is not None for _, end in switch_windows),
            "closed_by_end_of_stream": sum(end is None for _, end in switch_windows),
        },
        "transaction_snapshots": _stable_rows(snapshots),
        "attribution_coverage": _attribution_coverage(equip_intervals, round_balances),
        "equip_end_boundary_counts": {
            boundary: sum(row["end_boundary"] == boundary for row in equip_intervals)
            for boundary in EQUIP_END_BOUNDARIES
        },
        "ammo_decrease_weapon_rpc_within_300ms": weapon_rpc_tally,
        "untyped_value_counts": streams.untyped,
        "missing_component_guid": streams.missing_component_guid,
        "nonfinite_value_counts": {"defuse_progress": streams.nonfinite_defuse},
        "ambiguous_same_packet_counts": {kind: ambiguous[kind] for kind in AMBIGUOUS_KINDS},
    }
    observations["quality_gaps"] = [gap for missing, gap in (
        (not round_balances, "RoundInfos money is unavailable in this export"),
        (not team_loadouts, "Team loadout values are unavailable in this export"),
        (not streams.shot_times, "No firing EffectID observations were present"),
        (not defuse_events, "No authoritative spikeDefused events were present"),
    ) if missing]
    return observations


def summary(result, out):
    yield f"wrote {out}"
    for name in ("ammo_changes", "equip_intervals", "reload_intervals",
                 "reload_magazine_increases",
                 "defuse_progress_transitions", "defuse_completions",
                 "round_balances", "team_loadouts", "money_decreases",
                 "money_decreases_in_team_switch_window", "transaction_snapshots"):
        yield f"  {name}: {len(result[name])}"
    yield f"  suppressed zero round starts: {result['suppressed_zero_round_starts']}"
    yield f"  equip interval ends: {json.dumps(result['equip_end_boundary_counts'])}"
    for key, value in result["ambiguous_same_packet_counts"].items():
        yield f"  ambiguous same-packet {key}: {value}"
    yield f"  missing component GUID: {result['missing_component_guid']}"
    for key, value in result["untyped_value_counts"].items():
        yield f"  untyped {key}: {value}"
    for key, value in result["nonfinite_value_counts"].items():
        yield f"  non-finite {key}: {value}"
    yield (f"  ammo decreases by weapon RPCs within 300 ms: "
           f"{json.dumps(result['ammo_decrease_weapon_rpc_within_300ms'])}")
    windows = result["team_switch_windows"]
    yield (f"  team switch windows: {windows['switches']} "
           f"({windows['closed_by_end_of_stream']} open to the end of the stream)")
    for gap in result["quality_gaps"]:
        yield f"  quality gap: {gap}"


def _input_hashes(export_dir):
    files = ["fields.parquet", "net_guids.parquet", "events.parquet"]
    if is_file(export_dir / "actors.parquet"):
        files.append("actors.parquet")
    return {name: sha256_file(export_dir / name) for name in files}


def extract(export_dir):
    """Bracket the CLI's inputs, including the optional actor lifecycle table."""
    before = _input_hashes(export_dir)
    sources = {name: sha256_file(Path(__file__).with_name(name)) for name in source_files(__file__)}
    result = build(export_dir)
    if _input_hashes(export_dir) != before:
        raise InputError("match observation inputs changed during extraction")
    result["provenance"] = {"input_sha256": before, "source_sha256": sources}
    return result


def main(argv=None) -> int:
    sources = [Path(__file__).with_name(name) for name in source_files(__file__)]
    return run_json_cli(__doc__, extract, summary, argv, sources=sources, indent=2,
                        allow_nan=False)


if __name__ == "__main__":
    raise SystemExit(main())
