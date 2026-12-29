"""Opt-in descriptions of measured numeric writes, alongside raw codes.

Use analytics(row, build, declarations, saved=...) with the live declarations
of one stream. Checkpoints are independent snapshots. The descriptions are
observed behaviors, without claims about native enum spellings. Completion
and request labels require separate end-of-match and invocation evidence.
Communication labels describe adjacent ping effects in a measured build.
They carry no information about speech.
Controller labels require independently joined owner-view evidence.
Equip sources refer to owner writes and relinquish inputs. readying_speed
requires paired gun readying intervals without inferring exact durations.
Reward components can be cumulative. They are never computed balance changes.
No label on a write means unknown. No write means omitted.
"""
from __future__ import annotations

from collections import Counter
from enum import Enum, IntEnum
from functools import cache
import math
from typing import NamedTuple

from export_scan import is_u32
from reflection_arrays import array
from reflection_methods import MethodCall
from reflection_schema import measured, resolve, rows
from reflection_values import Field, Name, decode
from wire_bits import WireError, check_typed_column


class Metric(IntEnum):
    COMPLETION_STATE = 1
    ASSIST_TYPE = 2
    REQUEST_STATE = 3
    PURCHASABLE_TRANSACTION_SOURCE = 4
    REWARD_WORD = 5
    REWARD_SOURCE = 6
    REWARD_GRANT_STRATEGY = 7
    COMM_ACTION_ENUM = 8
    ABILITY_TUNING_TYPE = 9
    GAME_RULE_BOOL_VALUE = 10
    GAME_FEATURE_TOGGLE_VALUE = 11
    EQUIP_SOURCE = 12
    CONNECTION_STATUS = 13
    REPLICATED_MOVEMENT_MODE = 14
    AUTH_EQUIP_SPEED = 15


class Numeric(NamedTuple):
    """Sparse indices are outermost first. A reward word adds its static slot."""
    metric: Metric
    compatible_checksum: int
    raw: int
    label: str | None
    indices: tuple[int, ...]
    bit_offset: int
    bit_count: int
    build: str


_DIRECT = {
    1086860633: Metric.COMPLETION_STATE,
    2305320373: Metric.REQUEST_STATE,
    2048697847: Metric.PURCHASABLE_TRANSACTION_SOURCE,
    2753932650: Metric.COMM_ACTION_ENUM,
    107481604: Metric.EQUIP_SOURCE,
    2666583754: Metric.REPLICATED_MOVEMENT_MODE,
    3151779304: Metric.AUTH_EQUIP_SPEED,
}
_ARRAYS = frozenset((3363157907, 976048801, 1374206702, 2281685007, 1274837508, 1349268968))
_CHILDREN = frozenset(((3363157907, 385022507), (385022507, 1722537436)))
_MEMBERS = {
    (1722537436, 1378464178): Metric.ASSIST_TYPE,
    (976048801, 1118571008): Metric.REWARD_SOURCE,
    (976048801, 3589631714): Metric.REWARD_GRANT_STRATEGY,
    (1374206702, 1038463158): Metric.ABILITY_TUNING_TYPE,
    (2281685007, 3120757323): Metric.GAME_RULE_BOOL_VALUE,
    (1274837508, 3457469092): Metric.GAME_FEATURE_TOGGLE_VALUE,
    (1349268968, 2394924769): Metric.CONNECTION_STATUS,
}


@cache
def _labels():
    result = {}
    for crc, code, name, mask in rows("labels"):
        key = int(crc), int(code)
        if key in result:
            raise ValueError("duplicate observation label")
        result[key] = name, mask
    return result


def _label(build, saved, crc, raw):
    match = _labels().get((crc, raw))
    return match[0] if match and measured(match[1], build, saved) else None


@cache
def _reward_shapes():
    result = {}
    for name, source, strategy, one, four, five, coverage in rows("reward_shapes"):
        key = name, int(source), int(strategy), int(one), int(four), int(five)
        if key in result:
            raise ValueError("duplicate reward shape")
        result[key] = coverage
    return result


def _reward(values, edit, build, saved):
    # Slot reuse can retain an older key. Require all nine words in this edit.
    name = values.get(1337472711)
    if not isinstance(name, Name) or name.number != 0:
        return False
    words = {m.field.checksum: int.from_bytes(m.value, "little") for m in edit.members if m.kind == "word"}
    if len(words) != 9:
        return False
    key = (name.text, values.get(1118571008), values.get(3589631714),
           words.pop(2586379184), words.pop(2918708098), words.pop(357274855))
    coverage = _reward_shapes().get(key)
    return (coverage is not None and not any(words.values()) and measured(coverage, build, saved)
            and _label(build, saved, 3589631714, key[2]) is not None
            and (key[1] == 0 or _label(build, saved, 1118571008, key[1]) is not None))


def _tuning(values, code):
    # A populated slot supplies a storage name. No type inferred from all zeros.
    keys = (469025759, 2934329932, 1796445795, 2892091147, 542250176)
    if not all(key in values for key in keys):
        return None
    _, flag, integer, number, guid = (values[key] for key in keys)
    if code == 2 and not flag and not integer and number > 0.0 and not guid:
        return "FloatValue"
    if number or math.copysign(1, number) < 0:
        return None
    if code == 0 and flag and not integer and not guid:
        return "BoolValue"
    if code == 1 and not flag and integer > 0 and not guid:
        return "IntValue"
    if code == 3 and not integer and 128 <= guid <= 16383 and guid & 1:
        return "ClassValue"
    return None


def _collect(delta, build, saved, owner, path):
    parent = owner.checksum
    for edit in delta.edits:
        indices = (*path, edit.index)
        if parent in (976048801, 1374206702):
            values = {m.field.checksum: m.value for m in edit.members}
        reward = parent == 976048801 and _reward(values, edit, build, saved)
        for m in edit.members:
            crc = m.field.checksum
            if (parent, crc) in _CHILDREN:
                yield from _collect(m.value, build, saved, m.field, indices)
                continue
            if parent == 976048801 and m.kind == "word":
                raw = int.from_bytes(m.value, "little")
                label = None
                if reward and raw:
                    if crc == 2586379184:
                        label = "credit_component"
                    elif crc == 357274855:
                        label = "point_component"
                yield Numeric(Metric.REWARD_WORD, crc, raw, label,
                              (*indices, m.field.handle - owner.handle - 1), m.bit_offset, m.bit_count, build)
                continue
            metric = _MEMBERS.get((parent, crc))
            if metric is None:
                continue
            label = None
            if metric is Metric.ASSIST_TYPE:
                label = _label(build, saved, crc, m.value)
            elif metric in (Metric.REWARD_SOURCE, Metric.REWARD_GRANT_STRATEGY) and reward:
                label = _label(build, saved, crc, m.value)
            elif metric is Metric.ABILITY_TUNING_TYPE:
                label = _tuning(values, m.value)
            yield Numeric(metric, crc, m.value, label, indices, m.bit_offset, m.bit_count, build)


def analytics(row, build, declarations, *, saved):
    """Return all explicit samples, None for unrelated rows, or raise on drift.

    AssistType is exclusively the report interaction. Use the damage reader
    for AssistsList. Numeric reward words are unsigned bit patterns.
    """
    crc = row["compatible_checksum"]
    if crc in _ARRAYS:
        update = array(row, build, declarations, saved=saved)
        if update is not None:
            root = Field(update.binding.field_handle, crc)
            return tuple(_collect(update.delta, build, saved, root, ()))
        return None
    metric = _DIRECT.get(crc)
    if metric is None:
        return None
    binding = resolve("analytics", row, build, declarations, saved=saved)
    if binding is None:
        return None
    raw = decode(binding.kind, row["raw_bits"], row["bit_count"])
    check_typed_column(row, "value_i64", "numeric_projection", expected=raw)
    labelled = metric in (Metric.PURCHASABLE_TRANSACTION_SOURCE, Metric.COMM_ACTION_ENUM, Metric.EQUIP_SOURCE)
    label = _label(build, saved, crc, raw) if labelled else None
    return (Numeric(metric, crc, raw, label, (), 0, row["bit_count"], build),)


class WinnerWrites(Enum):
    NEITHER = "neither"
    STATE_ONLY = "state_only"
    CLIENT_ONLY = "client_only"
    BOTH_AGREE = "both_agree"
    BOTH_DISAGREE = "both_disagree"


class CompletionEvidence(NamedTuple):
    """Checked end evidence for one replay. Missing round facts stay None.

    A deciding win requires the leader to win the last played round.
    Surrender awards require a nonempty Surrendered suffix for the winner.
    Draw approval requires the affirmative count to reach a positive threshold.
    """
    winners: WinnerWrites
    checkpoints: int
    round_starts: int
    played_rounds: int | None
    deciding_win: bool
    surrender_awards: bool | None
    tied: bool
    draw_vote_passed: bool


class CompletionCounts:
    """Count (state, checked WinningTeam paths, checkpoint/start mismatch)."""
    def __init__(self):
        self.observations = Counter()

    def observe(self, state, evidence):
        if state.metric is not Metric.COMPLETION_STATE or state.compatible_checksum != 1086860633:
            return None
        e = evidence
        if (not isinstance(e.winners, WinnerWrites) or not is_u32(e.checkpoints) or not is_u32(e.round_starts)
                or e.played_rounds is not None and not is_u32(e.played_rounds)
                or e.surrender_awards is not None and type(e.surrender_awards) is not bool
                or any(type(v) is not bool for v in (e.deciding_win, e.tied, e.draw_vote_passed))):
            raise WireError("completion_evidence")
        code = state.raw
        mismatch = e.checkpoints != e.round_starts
        self.observations[code, e.winners, mismatch] += 1
        played = e.played_rounds == e.round_starts and e.round_starts > 0
        ok = False
        if e.winners is WinnerWrites.BOTH_AGREE and not mismatch and not e.draw_vote_passed:
            if code == 1:
                ok = played and e.surrender_awards is False and e.deciding_win and not e.tied
            if code == 5:
                ok = (e.surrender_awards is True and e.played_rounds is not None
                      and e.played_rounds + 1 == e.round_starts)
        elif code == 6 and e.winners is WinnerWrites.NEITHER:
            ok = (played and not e.deciding_win and e.surrender_awards is False and e.tied
                  and e.draw_vote_passed and e.checkpoints == e.round_starts + 1)
        return state._replace(label=_label(state.build, False, state.compatible_checksum, code) if ok else None)


class ControllerEvidence(NamedTuple):
    """Use the explicit status row and slot of a verified controller vote.

    Count views of the same player with the assigned nonzero controller
    as owner at the end of the assignment millisecond and one ms earlier.
    """
    assignment_ms: int
    view_owner_write_ms: int
    view_actor_net_guid: int
    slot: int
    matching_nonzero_views: int
    prior_matches: int

    def __repr__(self):
        return "ControllerEvidence(<private join>)"


def controller_status(row, build, declarations, evidence, *, saved):
    """Describe one fresh assignment, retaining every explicit status code.

    No assertion of connectivity, inactivity or a reconnect is made.
    """
    if row["compatible_checksum"] != 1349268968:
        return None
    if not isinstance(evidence, ControllerEvidence) or not all(map(is_u32, evidence)) or not is_u32(row["time_ms"]):
        raise WireError("controller_evidence")
    items = analytics(row, build, declarations, saved=saved)
    if (items is None or saved or row["group_path"] != "/Script/ShooterGame.OwnerExclusivePlayerInfo"
            or not 0 < row["time_ms"] == evidence.assignment_ms == evidence.view_owner_write_ms
            or not evidence.view_actor_net_guid or row["actor_net_guid"] != evidence.view_actor_net_guid
            or evidence.matching_nonzero_views != 1 or evidence.prior_matches != 0):
        return items
    return tuple(item._replace(label=_label(build, saved, item.compatible_checksum, item.raw))
                 if item.indices == (evidence.slot,) else item for item in items)


class ReadyingEvidence(NamedTuple):
    """Independent timing observations for one uninterrupted gun transition.

    Require a unique live open and a unique hand assignment for both item
    and inventory owner. IdleState must be the next state of the same primary
    machine after ReadyingState. Use bounds for this component, lifetime and
    owner only. Missing bounds are zero. Any speed override or always-fast
    flag in the lifetime disqualifies the comparison.
    """
    live_open: dict
    readying_net_guid: int
    readying_ms: int
    hand_ms: int
    idle_ms: int
    overridden: bool
    shortest_one_ms: int
    longest_two_ms: int

    def __repr__(self):
        return "ReadyingEvidence(<private join>)"


def readying_speed(row, build, declarations, registry, evidence, *, saved):
    """Compare the original AuthEquipSpeed with paired gun readying times."""
    if row["compatible_checksum"] != 3151779304:
        return None
    e = evidence
    if (not isinstance(e, ReadyingEvidence) or not isinstance(e.live_open, dict)
            or type(e.overridden) is not bool
            or not all(map(is_u32, (e.readying_net_guid, e.readying_ms, e.hand_ms, e.idle_ms,
                                    e.shortest_one_ms, e.longest_two_ms)))
            or not all(is_u32(record.get(k)) for record in (row, e.live_open)
                       for k in ("packet_id", "time_ms", "actor_net_guid", "channel_index"))):
        raise WireError("readying_evidence")
    items = analytics(row, build, declarations, saved=saved)
    opened = e.live_open
    name = opened.get("class_path")
    if (items is None or saved or e.overridden or opened.get("event") != "open"
            or opened["packet_id"] > row["packet_id"] or opened["time_ms"] > row["time_ms"]
            or opened["channel_index"] != row["channel_index"] or opened["actor_net_guid"] != row["actor_net_guid"]
            or row["actor_net_guid"] & 1
            or not isinstance(name, str) or not name.startswith("/Game/Equippables/Guns/") or not name.endswith("_C")
            or row["object_net_guid"] != e.readying_net_guid or e.readying_net_guid & 1
            or registry.get(e.readying_net_guid) != ("ReadyingState", row["actor_net_guid"])
            or not e.readying_ms == row["time_ms"] == e.hand_ms
            or not e.shortest_one_ms > e.longest_two_ms > 0):
        return items
    item, = items
    duration = e.idle_ms - row["time_ms"]
    if ((item.raw == 1 and duration >= e.shortest_one_ms)
            or (item.raw == 2 and 0 < duration <= e.longest_two_ms)):
        return (item._replace(label=_label(build, saved, item.compatible_checksum, item.raw)),)
    return items


class RequestState(NamedTuple):
    method: str
    raw: int
    label: str | None


_METHODS = {
    (0, "NetMulticastCancelGunRequest", 4271824674): "cancel",
    (1, "NetMulticastFulfillGunRequest", 1564672233): "fulfill",
    (2, "NetMulticastMakeGunRequest", 1542813171): "make",
}


class RequestCounts:
    """Count method, code, non-null gun and non-null payer on full calls."""
    def __init__(self):
        self.observations = Counter()

    def observe(self, call: MethodCall):
        m = call.method
        if m.receiver != "/Script/ShooterGame.GunRequestComponent_ClassNetCache":
            return None
        method = _METHODS.get((m.handle, m.name, m.checksum))
        arg = call.argument(1)
        if not method or not arg or arg.checksum != 2305320373 or arg.bit_count != 2:
            return None
        request = call.gun_request()
        if (not is_u32(request.requested_gun) or not is_u32(request.request_state)
                or request.fulfilling_player is not None and not is_u32(request.fulfilling_player)):
            return None
        gun, payer, code = bool(request.requested_gun), request.fulfilling_player, request.request_state
        self.observations[method, code, gun, bool(payer)] += 1
        label = None
        if method == "cancel" and code == 0 and not gun and payer is None:
            label = "requested_gun_cleared"
        elif code == 1 and gun and ((method == "make" and payer is None) or (method == "fulfill" and payer)):
            label = "requested_gun_present"
        return RequestState(method, code, label)
