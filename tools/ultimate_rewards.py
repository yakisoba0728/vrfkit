"""Sparse main-stream reward lives, presence and independent loss-streak writes.

A word is the transmitted little-endian bit pattern. Its potential association
with an ultimate balance is an additional witness. No application receipt or
currency enum is invented from a label.
"""
from __future__ import annotations

from collections import defaultdict
from dataclasses import dataclass, replace
from functools import lru_cache
import json
from pathlib import Path
from typing import NamedTuple

import pyarrow as pa
import pyarrow.compute as pc

import combat_stream

import continuous_values
from effect_links import actor_ref
from extract_round_rewards import ARRAY, OEPI
from inventory_slots import row_reference, BUILDS
from player_identity import PLAYER_STATE_GROUPS
from team_state import GAME
from validate_type_evidence import Bits, _ftext_tree
from wire_bits import (FIELDS, InputError, WireError, array_window, check_typed_column, group_slots,
                       iter_selected, require_field_clock, same_array_source, same_coordinates, text_mask)

MEMBERS = ((ARRAY, 976048801),
           *(("Rewards", n) for n in (580216021, 2586379184, 2291969118, 807455547, 2918708098,
                                      357274855, 134101769, 3208797292, 3877719098)),
           ("RewardName", 1337472711), ("LocalizedRewardName", 483770233),
           ("InstancesOfReward", 2922243316), ("RewardGrantStrategy", 3589631714),
           ("Source", 1118571008))
ROLES = {("Kill", 1): "K", ("Death", 2): "D", ("SP1-K3 Inititated", 3): "P", ("BombDefused", 3): "F"}
STREAK, TEAM = "CurrentLossStreak", "LossStreakTeam"


class Binding(NamedTuple):
    direct: int | None
    player_info_row: int | None
    shared: int | None

    @property
    def player(self):
        # Direct PlayerInfo is the join. A missing Owner (e.g. disconnect)
        # is not a contradictory state and remains explicit in "shared".
        return self.direct if self.shared in (None, self.direct) else None

    @property
    def agreement(self):
        return self.direct == self.shared if self.direct and self.shared else None


class Position(NamedTuple):
    row: int
    time_ms: int
    packet_id: int
    actor: int

    @classmethod
    def at(cls, i, row):
        return cls(i, row["time_ms"], row["packet_id"], row["actor_net_guid"])

    def before(self, other):
        return self.row < other.row and self.time_ms <= other.time_ms and self.packet_id <= other.packet_id


class SlotWitness(NamedTuple):
    """One earlier slot carrying the identical reward data before this update."""
    slot: int
    at: Position
    first_row: int


@dataclass(frozen=True, slots=True)
class Edit:
    at: Position
    binding: Binding
    slot: int
    first_row: int
    mask: int
    words: tuple[int | None, ...]
    label: str | None
    instances: int | None
    strategy: int | None
    source: int | None
    previous_r5: int | None
    prior_slot: SlotWitness | None = None

    def _displaced(self, before, after):
        if (not self.amount or not self.role or self.binding.player is None
                or self.instances is None or None in self.words):
            return None

        def same(old):
            return (old.words == self.words and old.label == self.label and old.instances == self.instances
                    and old.strategy == self.strategy and old.source == self.source)

        candidates = [old for old in before if same(old)]
        if len(candidates) != 1 or sum(map(same, after)) != 1:
            return None
        old, = candidates
        if (old.slot == self.slot or old.binding.player != self.binding.player
                or old.at.actor != self.at.actor or not old.at.before(self.at)):
            return None
        return SlotWitness(old.slot, old.at, old.first_row)

    def transmitted(self, i: int) -> bool:
        """Zero-based word index. Bits 9-13 describe label, text, count, strategy and source."""
        if not 0 <= i < 9:
            raise IndexError("reward word")
        return bool(self.mask & (1 << i))

    @property
    def role(self):
        return ROLES.get((self.label, self.source)) if self.strategy == 0 else None

    @property
    def amount(self):
        """A positive transmitted R5 change within one reward life, independent of its role."""
        if not self.transmitted(5):
            return None
        if self.first_row == self.at.row:
            return self.words[5] or None
        if self.previous_r5 is None:
            return None
        change = self.words[5] - self.previous_r5
        return change if change > 0 else None


class Retirement(NamedTuple):
    at: Position
    slot: int
    first_row: int
    reason: str


class Streak(NamedTuple):
    """One observation after the complete packet. A zero team reference is an explicit clear."""
    game: int
    time_ms: int
    packet_id: int
    streak: int | None
    streak_row: int | None
    team: int | None
    team_row: int | None
    color: str | None
    streak_present: bool
    team_present: bool


def _leaf(h, width, raw):
    if h in (10, 11):
        bits = Bits(raw, width)
        if h == 10:
            if bits.bit():
                raise WireError("reward_label")
            value = bits.fstring()
            if not value or bits.bits(32) != 0:
                raise WireError("reward_label")
        else:
            value = _ftext_tree(bits)
            if value.get("kind") not in ("string_table", "format"):
                raise WireError("reward_text")
        if bits.remaining():
            raise WireError("reward_width")
        return value
    if width != {13: 2, 14: 3}.get(h, 32):
        raise WireError("reward_width")
    value = int.from_bytes(raw, "little")
    if (h == 12 and value >= 2**31) or (h == 13 and value > 1) or (h == 14 and value > 3):
        raise WireError("reward_value")
    return value


def _child(parent, child, slot, h, payload, width, value):
    if (not same_array_source(child, parent)
            or child["compatible_checksum"] is not None or child["handle"] != parent["handle"] + h
            or child["field_name"] != f"{ARRAY}[{slot}].{MEMBERS[h][0]}"
            or child["bit_count"] != width or child["raw_bits"] != payload):
        raise WireError("reward_child")
    key = None if h <= 9 else "value_str" if h <= 11 else "value_i64"
    check_typed_column(child, key, "reward_column")
    if key and child[key] is not None and (json.loads(child[key]) if h == 11 else child[key]) != value:
        raise WireError("reward_projection")


def _patch(roster, rows):
    ordinal, parent = rows[-1]
    _, handle, _ = _handles(roster.build)
    decl = roster.declared.get(OEPI, {})
    active = roster.actors.on_channel(parent)
    if (roster.build not in BUILDS or not active or active["class_path"] != OEPI
            or parent["object_net_guid"] is not None or parent["group_path"] != OEPI
            or parent["field_name"] != ARRAY or parent["handle"] != handle
            or not same_coordinates(parent, parent) or parent["compatible_checksum"] != MEMBERS[0][1]
            or decl.get(handle) != MEMBERS[0]):
        raise WireError("reward_parent")
    check_typed_column(parent, None, "reward_parent")
    raw, bits = parent["raw_bits"], parent["bit_count"]
    (size, count, leaves), trailer = array_window(raw, bits, canonical=True)
    if size > 7 or (trailer and (raw, bits) != (bytes((2, 0, 0)), 24)) or (size and not count and not trailer):
        raise WireError("reward_size")
    children = rows[:-1]
    if children and len(children) != len(leaves):
        raise WireError("reward_count")
    edits = {}
    previous = (-1, 0)
    for j, (index, physical, width, payload) in enumerate(leaves):
        key = physical - handle
        if (not 1 <= key < len(MEMBERS) or decl.get(physical) != MEMBERS[key]
                or (index, key) <= previous):
            raise WireError("reward_handle")
        previous = index, key
        value = _leaf(key, width, payload)
        if children:
            i, child = children[j]
            if i != ordinal - len(children) + j:
                raise WireError("reward_order")
            _child(parent, child, index, key, payload, width, value)
        edits.setdefault(index, {})[key] = value
    if len(edits) != count:
        raise WireError("reward_empty")
    return size, edits


class Fold:
    def __init__(self):
        self.slots = defaultdict(dict)
        self.edits, self.retirements = [], []

    def apply(self, at, binding, size, edits):
        slots = self.slots[at.actor]
        start = len(self.edits)
        before = tuple(slots.values()) if any(patch.get(6) for patch in edits.values()) else ()
        for slot in list(slots):
            if slot >= size:
                old = slots.pop(slot)
                self.retirements.append(Retirement(at, slot, old.first_row, "truncated"))
        for slot, patch in edits.items():
            prior = slots.get(slot)
            first = prior.first_row if prior else at.row
            if prior and 10 in patch and prior.label != patch[10]:
                self.retirements.append(Retirement(at, slot, first, "renamed"))
                first = at.row
            # Renaming preserves omitted wire fields but creates a new life.
            # An inherited R5 can never be a positive write by itself.
            words = tuple(patch.get(i + 1, prior.words[i] if prior else None) for i in range(9))
            mask = sum(1 << (i - 1) for i in patch)
            current = Edit(at, binding, slot, first, mask, words, patch.get(10, prior and prior.label),
                           patch.get(12, prior and prior.instances), patch.get(13, prior and prior.strategy),
                           patch.get(14, prior and prior.source), prior and prior.words[5])
            slots[slot] = current
            self.edits.append(current)
        # Later slots in the same update can remove or duplicate a value.
        if before:
            for i in range(start, len(self.edits)):
                edit = self.edits[i]
                if old := edit._displaced(before, slots.values()):
                    slots[edit.slot] = self.edits[i] = replace(edit, prior_slot=old)


def _streak_handle(build):
    v = build.removeprefix("++Ares-Core+release-").removeprefix("china-")
    if v == "11.06":
        return 151
    if v <= "12.05":
        return 153
    if v <= "12.08" or v in ("13.00", "13.01"):
        return 156
    if v <= "12.11":
        return 159
    return {"13.02": 144, "13.04": 145, "13.05": 149, "13.06": 149, "13.08": 130}.get(v, 137)


def _check(roster, row, handle, name, crc):
    active = roster.actors.on_channel(row)
    if (roster.build not in BUILDS or not active or active["class_path"] != row["group_path"]
            or row["object_net_guid"] is not None or not same_coordinates(row, row)
            or row["handle"] != handle or row["field_name"] != name
            or row["compatible_checksum"] != crc
            or roster.declared.get(row["group_path"], {}).get(handle) != (name, crc)):
        raise WireError("reward_identity")


class History(NamedTuple):
    """Reward edits and streak observations have independent presence bits."""
    edits: tuple[Edit, ...]
    retirements: tuple[Retirement, ...]
    streaks: tuple[Streak, ...]
    windows: int
    transmitted_words: int
    zero_words: int
    refused: tuple[int, ...]

    def pulses(self):
        """Return each positive transmitted R5 change with its edit."""
        return ((e, v) for e in self.edits if (v := e.amount) is not None)

    def slot_repeats(self):
        """A repeated value leaves the original pulse and both slot lives intact."""
        return ((e, e.prior_slot) for e in self.edits if e.prior_slot is not None)

    def life(self, info, slot, first_row):
        return (e for e in self.edits if (e.at.actor, e.slot, e.first_row) == (info, slot, first_row))

    def for_game(self, state):
        return (s for s in self.streaks if s.game == state)

    def counts(self):
        return (s for s in self.streaks if s.streak_present)

    def recipients(self):
        return (s for s in self.streaks if s.team_present)


@lru_cache(maxsize=32)
def _handles(build):
    version = build.removeprefix("++Ares-Core+release-").removeprefix("china-")
    return 26 if version <= "12.05" else 29, 21 if version <= "12.03" else 18, _streak_handle(build)


def _selection(build):
    info, parent, streak = _handles(build)
    owners = pa.array([OEPI, *PLAYER_STATE_GROUPS])
    by_slot = (group_slots(PLAYER_STATE_GROUPS, (11, info)), group_slots((OEPI,), (11, parent)),
               group_slots(GAME, (streak, streak + 1)))

    def mask(batch):
        owner = pc.and_(text_mask(batch, "group_path", pc.is_in, owners),
                        text_mask(batch, "field_name", pc.equal, "Owner"))
        named = text_mask(batch, "field_name", pc.match_substring_regex,
                          "^(?:TrackedRewards|PlayerInfo$|CurrentLossStreak$|LossStreakTeam$)")
        keep = pc.or_kleene(owner, named)
        for select in by_slot:
            keep = pc.or_kleene(keep, select(batch))
        return keep

    return mask


class Reader:
    def __init__(self, roster):
        self.roster = roster
        self.fold = Fold()
        self.refused, self.children, self.streaks = [], [], []
        self.players, self.owners, self.latest = {}, {}, {}
        self.windows = self.words = self.zeros = 0

    def finish(self):
        """Keep an unterminated child sequence visible in diagnostics."""
        refused = self.refused + [i for i, _ in self.children]
        return History(tuple(self.fold.edits), tuple(self.fold.retirements), tuple(self.streaks),
                       self.windows, self.words, self.zeros, tuple(sorted(refused)))

    def binding(self, at, row):
        def prior(mapping, actor):
            record = mapping.get(actor)
            if record and record[0].before(at) and self.roster.actors.at(actor, row):
                return record[1]
            return None

        direct = [p for p in self.players if prior(self.players, p) == at.actor]
        owner = prior(self.owners, at.actor)
        shared = [p for p in self.roster.states if owner and owner not in (p, at.actor)
                  and prior(self.owners, p) == owner]
        state = direct[0] if len(direct) == 1 else None
        return Binding(state, self.players[state][0].row if state else None, shared[0] if len(shared) == 1 else None)

    def observe(self, i, row):
        group, key = row["group_path"], row["field_name"] or ""
        at = Position.at(i, row)
        info, parent, streak = _handles(self.roster.build)
        h = row["handle"]
        try:
            # A mangled name on a known handle must invalidate the old
            # association or slot before a later sparse update arrives.
            if group == OEPI and h == parent and key != ARRAY:
                self.children.clear()
                raise WireError("reward_parent")
            if group == OEPI and key.startswith(ARRAY + "["):
                self.children.append((i, row))
            elif group == OEPI and key == ARRAY:
                rows, self.children = self.children + [(i, row)], []
                size, edits = _patch(self.roster, rows)
                self.fold.apply(at, self.binding(at, row), size, edits)
                self.windows += 1
                for patch in edits.values():
                    self.words += sum(h <= 9 for h in patch)
                    self.zeros += sum(h <= 9 and v == 0 for h, v in patch.items())
            elif (key == "Owner" or h == 11) and (group == OEPI or group in PLAYER_STATE_GROUPS):
                _check(self.roster, row, 11, "Owner", 1022089157)
                value = actor_ref(row, self.roster.declared)
                self.owners[at.actor] = at, value if not value & 1 else None
            elif (key == "PlayerInfo" or h == info) and group in PLAYER_STATE_GROUPS:
                _check(self.roster, row, info, "PlayerInfo", 2773443645)
                check_typed_column(row, "value_i64", "player_info")
                value = row_reference(row)
                self.players[at.actor] = at, value if not value & 1 else None
            elif group in GAME and (key in (TEAM, STREAK) or h in (streak, streak + 1)):
                if key not in (TEAM, STREAK):
                    raise WireError("loss_name")
                self._streak(at, row, key)
        except (WireError, InputError, ValueError, IndexError, OverflowError):
            self.refused.append(i)
            if group == OEPI and (key == ARRAY or h == parent):
                self.fold.slots.pop(at.actor, None)
            if group in PLAYER_STATE_GROUPS and (key == "PlayerInfo" or h == info):
                self.players.pop(at.actor, None)
            if key == "Owner" or h == 11:
                self.owners.pop(at.actor, None)
            if group in GAME and (key in (TEAM, STREAK) or h in (streak, streak + 1)):
                self.latest.pop(at.actor, None)

    def _streak(self, at, row, key):
        slot = _streak_handle(self.roster.build)
        previous = self.latest.get(at.actor)
        prior = self.streaks[previous] if previous is not None else None
        if prior:
            last = max(i for i in (prior.streak_row, prior.team_row) if i is not None)
            if not Position(last, prior.time_ms, prior.packet_id, at.actor).before(at):
                raise WireError("loss_order")
        same = prior is not None and prior.packet_id == at.packet_id
        count, index = (prior.streak, prior.streak_row) if prior else (None, None)
        team, team_row, color = (prior.team, prior.team_row, prior.color) if prior else (None, None, None)
        if key == STREAK:
            _check(self.roster, row, slot, key, 1863385026)
            count, index = continuous_values.scalar(row, "<i", "value_i64"), at.row
        else:
            _check(self.roster, row, slot + 1, key, 22256526)
            check_typed_column(row, "value_i64", "loss_team")
            team, team_row = row_reference(row), at.row
            label, outer = self.roster.registry.get(team, (None, None))
            if team and (team & 1 or label not in ("RedTeam", "BlueTeam") or outer != at.actor):
                raise WireError("loss_recipient")
            color = label.removesuffix("Team") if team else None
        now = Streak(at.actor, at.time_ms, at.packet_id, count, index, team, team_row, color,
                     key == STREAK or same and prior.streak_present, key == TEAM or same and prior.team_present)
        if same:
            if (prior.time_ms != at.time_ms
                    or (prior.streak_present if key == STREAK else prior.team_present)):
                raise WireError("loss_duplicate")
            self.streaks[previous] = now
        else:
            self.latest[at.actor] = len(self.streaks)
            self.streaks.append(now)


def build(directory: Path | str) -> History:
    """Collect reward slots and streaks without scanning balances or combat."""
    directory = Path(directory)
    roster = combat_stream.roster(directory)
    reader = Reader(roster)
    for i, row in iter_selected(directory / "fields.parquet", FIELDS, _selection(roster.build)):
        require_field_clock(i, row)
        reader.observe(i, row)
    return reader.finish()
