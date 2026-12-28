"""Explicit ultimate-orb RPC pairs and independently closed reciprocal holds."""
from __future__ import annotations

from collections import Counter, defaultdict
from dataclasses import dataclass
from itertools import groupby
from pathlib import Path

import pyarrow as pa
import pyarrow.compute as pc

import combat_stream
import extract_ultimate_balance as balance

import extract_hold_interactions as holds
import hold_interactions as wire
from inventory_slots import BUILDS, row_reference
from player_identity import PLAYER_STATE_GROUPS
from team_state import GAME
from wire_bits import (FIELDS, WireError, check_typed_column, group_slots, iter_selected, same_coordinates,
                       text_mask)

ORB = "/Game/GameObjects/CollectibleOrbs/UltPointOrb.UltPointOrb_C"
RECLAIM = ("/Game/Characters/AggroBot/S0/ReclaimOrbs/GameObject_Aggrobot_X_Reclaim_Orb"
           ".GameObject_Aggrobot_X_Reclaim_Orb_C")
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
        """Canonical positive GUID encodings make matching argument bytes unique."""
        return (self.last_row + 1 == other.first_row and self.packet_id + 1 == other.packet_id
                and self.time_ms == other.time_ms and self.actor == other.actor
                and self.channel == other.channel and self.body == other.body and self.player == other.player
                and self.orb == other.orb and self.opening == other.opening)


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
        return self.status == "closed" and self.finish == 2

    @property
    def completed(self):
        return bool(self.status == "closed" and self.finish == 1 and self.player
                    and self.positive_samples and self.reciprocal)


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
        return (r for r in self.receipts if r.first.player == player)

    def interrupted(self):
        return (h for h in self.holds if h.interrupted)


def _call(roster, rows):
    if len(rows) != 2 or roster.build not in BUILDS:
        raise WireError("orb_arguments")
    first, row = rows[0]
    channel = roster.actors.on_channel(row)
    if (not channel or channel["class_path"] not in GAME or row["object_net_guid"] is not None
            or channel["class_path"] + "_ClassNetCache" != row["group_path"] or row["handle"] != 9
            or roster.declared.get(row["group_path"], {}).get(9) != (RPC, 1724495172)):
        raise WireError("orb_route")
    values = []
    for h, (i, arg) in enumerate(rows):
        if (first + h != i or not same_coordinates(arg, row)
                or arg["field_name"] != RPC + "." + ARGS[h][0]
                or arg["compatible_checksum"] != ARGS[h][1]
                or roster.declared.get(PARAMETERS, {}).get(h) != ARGS[h]
                or not arg["value_i64"] or arg["bit_count"] not in (16, 24)):
            raise WireError("orb_argument")
        check_typed_column(arg, "value_i64", "orb_projection")
        value = row_reference(arg)
        if not value or value & 1:
            raise WireError("orb_reference")
        values.append(value)
    body, orb = values
    opening = roster.actors.at(orb, row)
    source = roster.body(body, row, first)
    if not source or not opening or opening["class_path"] != ORB or orb in roster.registry:
        raise WireError("orb_identity")
    return Call(first, row["time_ms"], row["packet_id"], row["actor_net_guid"], row["channel_index"],
                body, source["player_state_net_guid"], orb, opening["physical_row_ordinal"])


def collect(calls, attempts, closes):
    """A third delivery or a second completed hold invalidates the whole claim."""
    grouped, closed = defaultdict(list), defaultdict(list)
    for call in calls:
        grouped[call.orb, call.opening].append(call)
    for hold in attempts:
        if hold.completed:
            closed[hold.orb, hold.opening].append(hold)
    for key, deliveries in grouped.items():
        if len(deliveries) != 2 or len(closed[key]) != 1:
            continue
        a, b = deliveries
        h, = closed[key]
        end = closes.get(a.orb)
        if (a.twin(b) and end and end["time_ms"] == a.time_ms == h.end_ms
                and end["packet_id"] >= b.packet_id and a.body == h.body and h.player == a.player):
            yield Collection(a, b, h, end["physical_row_ordinal"])


def _confirmation(auth, samples, user, original, start):
    proof = holds._target_confirmation(auth, user, original, start)
    if proof or start != original or any(a["time_ms"] == start for a in auth):
        return proof
    # Two measured starts deliver the reciprocal pointer one tick later.
    # Require the first positive progress, the matching duration, and the
    # immediately adjacent child and parent in the very same target packet.
    sample = next((s for s in samples if s["time_ms"] >= start), None)
    if (not sample or sample["time_ms"] != start + 8 or sample["value"] is None
            or abs(sample["value"] * 1000 - 8) > .5):
        return None
    later = [a for a in auth if start < a["time_ms"] <= start + 8]
    if len(later) != 1:
        return None
    a, = later
    if (a["user_net_guid"] == user and a["time_ms"] == sample["time_ms"]
            and a["packet_id"] == sample["packet_id"] and a["row"] == sample["row"] + 2):
        return a
    return None


def _selection():
    deliveries = group_slots([game + "_ClassNetCache" for game in GAME], [9])
    targets = group_slots([wire.USABLE], [4, 5, 6])

    def mask(batch):
        target = pc.and_(text_mask(batch, "group_path", pc.equal, wire.USABLE),
                         text_mask(batch, "field_name", pc.match_substring_regex,
                                   "^(?:AuthUsingCharacters|HighestProgress$)"))
        keep = pc.or_kleene(target, targets(batch))
        keep = pc.or_kleene(keep, text_mask(batch, "group_path", pc.equal, wire.USER))
        keep = pc.or_kleene(keep, text_mask(batch, "field_name", pc.starts_with, RPC))
        return pc.or_kleene(keep, deliveries(batch))

    return mask


class Reader:
    """Collect physically ordered user windows and target progress without input guesses."""

    def __init__(self, roster):
        self.roster = roster
        self.users, self.calls, self.refused = [], [], []
        self.authority, self.samples = defaultdict(list), defaultdict(list)
        self.counts, self.reasons = Counter(), Counter()

    def observe(self, source):
        roster = self.roster
        args = roster.declared, roster.registry, roster.build
        for key, entries in groupby(source, holds._packet_key):
            _, _, _, actor, obj, group = key
            rows = list(entries)
            if group == wire.USER:
                user = holds._packet(rows, *args, len(self.users), self.counts, self.reasons)
                if user["kind"] == "rejected" or not roster.actors.on_channel(rows[0][1]):
                    self.refused.append(rows[0][0])
                    user["kind"], user["values"] = "rejected", None
                self.users.append(user)
            elif group == wire.USABLE:
                opened = roster.actors.opens.get(actor)
                if not opened or opened["class_path"] not in (ORB, RECLAIM):
                    continue
                target = []
                for i, row in rows:
                    if row["field_name"] == "HighestProgress" or row["handle"] == 4:
                        try:
                            if not roster.actors.on_channel(row):
                                raise WireError("orb_progress_owner")
                            value = wire.progress(row, *args)
                        except WireError:
                            self.refused.append(i)
                            value = None
                        self.samples[actor, obj].append(dict(time_ms=row["time_ms"], packet_id=row["packet_id"],
                                                             row=i, value=value))
                    else:
                        target.append((i, row))
                if target:
                    i, head = target[0]
                    try:
                        if not roster.actors.on_channel(head):
                            raise WireError("orb_target_owner")
                        user = wire.target_user(target, *args)
                    except WireError:
                        self.refused.append(i)
                        user = None
                    self.authority[actor, obj].append(dict(time_ms=head["time_ms"], packet_id=head["packet_id"],
                                                            user_net_guid=user, row=target[-1][0]))
            else:
                try:
                    self.calls.append(_call(roster, rows))
                except WireError:
                    self.refused.append(rows[0][0])

    def _attempts(self, target):
        for span in holds._spans(self.users, self.counts):
            first = self.users[span["start_user_index"]]["windows"][0]
            original = self.users[span["target_user_index"]]
            component = original["values"]["CurrentUsingComponent"]
            orb = self.roster.registry[component][1]
            opening = self.roster.actors.at(orb, first)
            if not opening or opening["class_path"] != target:
                continue
            actor, user = first["actor_net_guid"], first["object_net_guid"]
            start, source = first["time_ms"], first["physical_row_ordinal"]
            body = self.roster.body(actor, first, source)
            auth = self.authority[orb, component]
            origin = original["windows"][0]["time_ms"]
            proof = _confirmation(auth, self.samples[orb, component], user, origin, start)
            last = end = finish = progress = None
            if span["end_user_index"] is not None:
                closing = self.users[span["end_user_index"]]
                last = closing["windows"][-1]["physical_row_ordinal"]
                end = closing["windows"][0]["time_ms"]
                finish = closing["values"].get("UseFinishType")
                if (proof and proof["time_ms"] <= end
                        and not any(a is not proof and start < a["time_ms"] < end for a in auth)):
                    progress = holds._progress(self.samples[orb, component], start, end, None)
            yield Hold(orb, opening["physical_row_ordinal"], actor, body and body["player_state_net_guid"],
                       component, user, source, last, start, end, finish, span["status"], proof is not None,
                       progress["positive_samples"] if progress else 0, progress and progress["peak"]["value"],
                       proof and proof["row"], proof and proof["time_ms"] - origin)

    def finish(self):
        attempts = tuple(self._attempts(ORB))
        receipts = tuple(collect(self.calls, attempts, self.roster.actors.closes))
        matched = {c.first_row for r in receipts for c in (r.first, r.second)}
        opened = sum(o["class_path"] == ORB for o in self.roster.actors.opens.values())
        return Evidence(tuple(self.calls), attempts, receipts,
                        tuple(c for c in self.calls if c.first_row not in matched), tuple(self.refused), opened,
                        sum(len(v) for (a, _), v in self.samples.items()
                            if self.roster.actors.opens[a]["class_path"] == ORB),
                        tuple(self._attempts(RECLAIM)))


def build(directory: Path | str) -> Evidence:
    """Read orb calls, closed holds and interruptions without a balance model."""
    directory = Path(directory)
    roster = combat_stream.roster(directory)
    reader = Reader(roster)
    orbs = _selection()
    spawn = wire.state_routes(roster.build)[wire.SPAWN][0]
    states = group_slots(PLAYER_STATE_GROUPS, (spawn,))
    groups = pa.array(PLAYER_STATE_GROUPS)
    player = balance.ROSTER_FIELDS["PlayerState"][0]

    def mask(batch):
        body = text_mask(batch, "group_path", pc.ends_with, "_PC_C")
        state = text_mask(batch, "group_path", pc.is_in, groups)
        link = pc.or_kleene(pc.equal(batch.column("handle"), player),
                            text_mask(batch, "field_name", pc.equal, "PlayerState"))
        named = pc.and_(state, text_mask(batch, "field_name", pc.equal, wire.SPAWN))
        keep = pc.or_kleene(states(batch), pc.or_kleene(named, pc.and_(body, link)))
        return pc.or_kleene(keep, orbs(batch))

    def records():
        for i, row in iter_selected(directory / "fields.parquet", FIELDS, mask):
            if not balance._observe_body(roster, i, row, spawn):
                yield i, row

    reader.observe(records())
    return reader.finish()
