"""Prove a collection from a unique reciprocal hold, twin RPCs and a timed actor close."""
from __future__ import annotations

from collections import defaultdict
from dataclasses import dataclass
from itertools import groupby
from pathlib import Path

from ..wire import GROUP_COORDINATES, WireError, require_u32_keys, same_coordinates
from . import hold_interactions as hold
from .inventory_slots import BUILDS
from .parameters import CACHE, Run, ref
from .player_identity import GAME
from .reader import Export, group_slots
from .roster import Roster

ORB = "/Game/GameObjects/CollectibleOrbs/UltPointOrb.UltPointOrb_C"
RECLAIM = ("/Game/Characters/AggroBot/S0/ReclaimOrbs/"
           "GameObject_Aggrobot_X_Reclaim_Orb.GameObject_Aggrobot_X_Reclaim_Orb_C")
RPC = "OrbPickedUpRPC"
PARAMETERS = "/Game/BaseGameState.BaseGameState_C:" + RPC
ARGS = (("Orb Gatherer", 2930585102), ("Collectable Orb", 2066098074))


@dataclass(frozen=True, slots=True)
class Call:
    first_row: int
    time_ms: int
    packet_id: int
    actor: int
    channel: int
    body: int
    player: int
    orb: int
    opening: int

    @property
    def last_row(self):
        return self.first_row + 1

    def twin(self, other):
        if not isinstance(other, Call) or other.first_row != self.last_row + 1 or other.packet_id != self.packet_id + 1:
            return False
        return all(getattr(other, key) == getattr(self, key)
                   for key in ("time_ms", "actor", "channel", "body", "player", "orb", "opening"))


@dataclass(frozen=True, slots=True)
class Hold:
    orb: int
    opening: int
    body: int
    player: int | None
    component: int
    user: int
    first_row: int
    last_row: int | None
    start_ms: int
    end_ms: int | None
    finish: int | None
    status: str
    reciprocal: bool
    positive_samples: int
    peak: float | None
    auth_row: int | None
    auth_delay_ms: int | None = None

    @property
    def interrupted(self):
        return (self.status, self.finish) == ("closed", 2)

    @property
    def completed(self):
        return bool((self.status, self.finish) == ("closed", 1) and self.player and self.reciprocal
                    and self.positive_samples)


@dataclass(frozen=True, slots=True)
class Collection:
    first: Call
    second: Call
    hold: Hold
    close_row: int


@dataclass(frozen=True, slots=True)
class Evidence:
    calls: tuple[Call, ...]
    holds: tuple[Hold, ...]
    receipts: tuple[Collection, ...]
    unmatched: tuple[Call, ...]
    refused: tuple[int, ...]
    opened: int
    progress_samples: int
    reclaims: tuple[Hold, ...] = ()

    def for_player(self, player):
        return (record for record in self.receipts if record.first.player == player)

    def interrupted(self):
        return (attempt for attempt in self.holds if attempt.interrupted)


def _delivery(roster, run: Run):
    if roster.build not in BUILDS or len(run) != 2:
        raise WireError("orb_arguments")
    index, first = run[0]
    opened = roster.actors.on_channel(first)
    group = first["group_path"]
    if (not opened or opened["class_path"] not in GAME or group != opened["class_path"] + CACHE
            or first["object_net_guid"] is not None or first["handle"] != 9
            or roster.declared.get(group, {}).get(9) != (RPC, 1724495172)):
        raise WireError("orb_route")
    ids = []
    for slot, (ordinal, row) in enumerate(run):
        name, checksum = ARGS[slot]
        if (ordinal != index + slot or not same_coordinates(row, first)
                or roster.declared.get(PARAMETERS, {}).get(slot) != ARGS[slot]
                or row["field_name"] != RPC + "." + name or row["compatible_checksum"] != checksum
                or row["bit_count"] not in (16, 24) or not row["value_i64"]):
            raise WireError("orb_argument")
        value = ref(row)
        if not value or value & 1:
            raise WireError("orb_reference")
        ids.append(value)
    pawn, item = ids
    body = roster.link(pawn, first, index)
    life = roster.actors.at(item, first)
    if not body or not life or life["class_path"] != ORB or item in roster.registry:
        raise WireError("orb_identity")
    return Call(index, first["time_ms"], first["packet_id"], first["actor_net_guid"], first["channel_index"],
                pawn, body.state, item, life["physical_row_ordinal"])


def collect(calls, attempts, closes):
    """Any extra matching claim at the same opening invalidates the pair."""
    deliveries, completed = defaultdict(list), defaultdict(list)
    for item in calls:
        deliveries[item.orb, item.opening].append(item)
    for attempt in attempts:
        if attempt.completed:
            completed[attempt.orb, attempt.opening].append(attempt)
    for key, pair in deliveries.items():
        close = closes.get(key[0])
        if len(pair) != 2 or not close or len(completed[key]) != 1:
            continue
        a, b = pair
        evidence = completed[key][0]
        if (a.twin(b) and close["packet_id"] >= b.packet_id and close["time_ms"] == a.time_ms == evidence.end_ms
                and (a.body, a.player) == (evidence.body, evidence.player)):
            yield Collection(a, b, evidence, close["physical_row_ordinal"])


def _confirmation(auth, samples, user, origin, start):
    proof = hold.target_confirmation(auth, user, origin, start)
    if proof or origin != start or any(entry["time_ms"] == start for entry in auth):
        return proof
    # The only measured delay is one 8 ms tick, with the pointer directly after progress.
    elapsed = next((r for r in samples if r["time_ms"] >= start), None)
    until = start + 8
    if (not elapsed or elapsed["time_ms"] != until or elapsed["value"] is None
            or abs(1000 * elapsed["value"] - 8) > 0.5):
        return None
    matches = [r for r in auth if start < r["time_ms"] <= until]
    if len(matches) == 1:
        entry = matches[0]
        if (entry["user_net_guid"] == user and entry["time_ms"] == until and entry["row"] == elapsed["row"] + 2
                and entry["packet_id"] == elapsed["packet_id"]):
            return entry
    return None


def _key(pair):
    i, row = pair
    require_u32_keys(i, row, "fields", *GROUP_COORDINATES[:4])
    return tuple(row[k] for k in GROUP_COORDINATES)


class Reader:
    def __init__(self, roster: Roster):
        self.roster = roster
        self.users, self.calls, self.refused = [], [], []
        self.samples, self.authority = defaultdict(list), defaultdict(list)

    def _target(self, key, run):
        roster = self.roster
        if roster.actors.opens.get(key[0], {}).get("class_path") not in (ORB, RECLAIM):
            return
        args = roster.declared, roster.registry, roster.build
        pointers = []
        for i, row in run:
            if row["handle"] != 4 and row["field_name"] != "HighestProgress":
                pointers.append((i, row))
                continue
            try:
                if not roster.actors.on_channel(row):
                    raise WireError("orb_progress_owner")
                value = hold.progress(row, *args)
            except WireError:
                self.refused.append(i)
                value = None
            self.samples[key].append(dict(time_ms=row["time_ms"], packet_id=row["packet_id"], row=i, value=value))
        if pointers:
            first, head = pointers[0]
            try:
                if not roster.actors.on_channel(head):
                    raise WireError("orb_target_owner")
                user = hold.target_user(pointers, *args)
            except WireError:
                self.refused.append(first)
                user = None
            self.authority[key].append(dict(time_ms=head["time_ms"], packet_id=head["packet_id"],
                                            row=pointers[-1][0], user_net_guid=user))

    def observe(self, records):
        for identity, entries in groupby(records, _key):
            actor, component, path = identity[-3:]
            run = list(entries)
            try:
                if path == hold.USER:
                    self.users.append(hold.Update.read(run, self.roster))
                elif path == hold.USABLE:
                    self._target((actor, component), run)
                else:
                    self.calls.append(_delivery(self.roster, run))
            except WireError:
                self.refused.append(run[0][0])
                if path == hold.USER:
                    self.users.append(hold.Update(run[0][0], run[-1][0], run[0][1], "rejected", {}))

    def _attempt(self, span):
        update, stop = span.start, span.stop
        row = update.row
        component = span.binding.values["CurrentUsingComponent"]
        target = self.roster.registry[component][1]
        opened = self.roster.actors.at(target, row)
        if not opened or opened["class_path"] not in (ORB, RECLAIM):
            return None
        actor, user, ms = row["actor_net_guid"], row["object_net_guid"], row["time_ms"]
        body = self.roster.link(actor, row, update.first)
        origin = span.binding.row["time_ms"]
        auth, samples = self.authority[target, component], self.samples[target, component]
        proof = _confirmation(auth, samples, user, origin, ms)
        end = stop.row["time_ms"] if stop else None
        progress = None
        if (proof and end is not None and proof["time_ms"] <= end
                and all(a is proof or not ms < a["time_ms"] < end for a in auth)):
            progress = hold.progress_summary(samples, ms, end)
        return Hold(target, opened["physical_row_ordinal"], actor, body and body.state, component, user, update.first,
                    stop and stop.last, ms, end, stop and stop.values.get("UseFinishType"), span.status, bool(proof),
                    progress["positive_samples"] if progress else 0, progress and progress["peak"]["value"],
                    proof and proof["row"], proof and proof["time_ms"] - origin)

    def finish(self) -> Evidence:
        opened = self.roster.actors.opens
        attempts = defaultdict(list)
        for span in hold.spans(self.users):
            if record := self._attempt(span):
                attempts[opened[record.orb]["class_path"]].append(record)
        receipts = tuple(collect(self.calls, attempts[ORB], self.roster.actors.closes))
        verified = {call for receipt in receipts for call in (receipt.first, receipt.second)}
        orbs = {guid for guid, item in opened.items() if item["class_path"] == ORB}
        count = sum(len(samples) for (guid, _), samples in self.samples.items() if guid in orbs)
        return Evidence(tuple(self.calls), tuple(attempts[ORB]), receipts,
                        tuple(c for c in self.calls if c not in verified), tuple(self.refused),
                        len(orbs), count, tuple(attempts[RECLAIM]))


def candidates(select):
    probe = group_slots([path + CACHE for path in GAME], [9])
    return select(prefixes=(RPC,), groups=(hold.USER, hold.USABLE), mask=probe)


def read(source: Export, roster: Roster, *, selected=None) -> Evidence:
    reader = Reader(roster)
    if selected is None:
        selected = candidates(source.fields)
    reader.observe((i, r) for i, r in selected if r["group_path"] != hold.USABLE
                   or r["handle"] in (4, 5, 6) or (r["field_name"] or "").startswith(hold.AUTH)
                   or r["field_name"] == "HighestProgress")
    return reader.finish()


def build(directory: Path | str) -> Evidence:
    source = Export.open(directory)
    return read(source, Roster.read(source).scan(source))
