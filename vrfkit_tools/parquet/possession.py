"""Require agreement of controller, instigator, spawned body, and player state."""
from __future__ import annotations

from bisect import bisect_left
from collections import defaultdict
from dataclasses import dataclass

from ..wire import WireError
from .roster import Body
from .tactical_signals import BODY_CLASSES


@dataclass(frozen=True, slots=True)
class Possession:
    opening: int
    state_row: int
    instigator_row: int
    controller: int
    pawn_owner_row: int
    body_owner_row: int
    state_owner_row: int


@dataclass(frozen=True, slots=True)
class Source:
    pawn: int
    kind: str
    body: Body | None = None
    possession: Possession | None = None

    @property
    def player(self):
        return self.body.state if self.body else None


class Control:
    def __init__(self, roster):
        self.roster = roster
        self.records = defaultdict(list)

    def observe(self, i, row):
        key, actor = row["field_name"], row["actor_net_guid"]
        if key != "Owner" and (row["group_path"] not in BODY_CLASSES or key not in ("PlayerState", "Instigator")):
            return
        try:
            value = self.roster._decode(row, key)
            if value & 1:
                value = None
        except WireError:
            value = None
        self.records[actor, key].append((i, row["time_ms"], row["packet_id"], value))

    def _prior(self, actor, row, key="Owner"):
        seq = self.records.get((actor, key), ())
        end = bisect_left(seq, (row["first_row_ordinal"],))
        if end:
            i, time, packet, value = seq[end - 1]
            if value and time <= row["time_ms"] and packet <= row["packet_id"]:
                return value, i
        return None, None

    def controller(self, state, row):
        body = self.roster.current_body(state, row, row["first_row_ordinal"])
        if body:
            pawn = body["character_net_guid"]
            owner = self._prior(pawn, row)[0]
            if owner not in (None, pawn, state) and owner == self._prior(state, row)[0]:
                return owner
        return None

    def _controlled(self, pawn, row):
        opened = self.roster.actors.at(pawn, row)
        path = opened and BODY_CLASSES.get(opened["class_path"])
        if not path:
            return None
        who, instigator = self._prior(pawn, row, "Instigator")
        state, witness = self._prior(pawn, row, "PlayerState")
        character = self.roster.actors.at(who, row) if who else None
        if not state or not character or character["class_path"] != path:
            return None
        link = self.roster.link(who, row, row["first_row_ordinal"])
        if not link or link.state != state:
            return None
        owners = [self._prior(actor, row) for actor in (pawn, who, state)]
        shared = owners[0][0]
        if shared in (None, pawn, who, state) or any(ref != shared for ref, _ in owners):
            return None
        proof = Possession(opened["physical_row_ordinal"], witness, instigator, shared, *(i for _, i in owners))
        return Source(pawn, "controlled", link, proof)

    def source(self, pawn, row):
        if not pawn:
            return Source(0, "null")
        if result := self._controlled(pawn, row):
            return result
        link = self.roster.link(pawn, row, row["first_row_ordinal"])
        return Source(pawn, "body", link) if link else Source(pawn, "unresolved")
