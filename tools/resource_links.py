"""Corroborate counter writes without assigning a reason for every change.

An item owner, an inventory slot, the player controlling a character and a
cast first seen at that millisecond are distinct observations. In particular,
the first word of a death event can differ from the player receiving credit.
"""
from __future__ import annotations

from collections import defaultdict

from ability_resources import AMOUNT, SIGNAL
from combat_reports import _typed
from combat_scores import Deaths
from effect_links import actor_ref, witness
from extract_kill_ledger import MAX_REPLICATION_LAG_MS
from reload_evidence import _prior
from resource_history import ORDER, TIME
from wire_bits import WireError, same_coordinates

KILLS = "AggregateKills"


class Context:
    def __init__(self, stream, rounds):
        self.stream, self.rounds = stream, rounds
        self.owners, self.kills = defaultdict(list), defaultdict(list)
        self.deaths = Deaths()
        self.events = defaultdict(list)
        self.casts = defaultdict(list)

    def owner(self, i, row):
        a = row["actor_net_guid"]
        roster = self.stream.roster
        opened = roster.actors.at(a, row)
        try:
            if (not same_coordinates(row, row) or not opened or a & 1 or opened["class_path"] != row["group_path"]
                    or row["field_name"] != "Owner" or row["channel_index"] != opened["channel_index"]):
                raise WireError("resource_owner")
            _typed(row, "value_i64")
            value, status = actor_ref(row, roster.declared), "decoded"
        except WireError as exc:
            value, status = None, str(exc)
        record = dict(witness(row, i, value), status=status)
        self.owners[a].append(record)
        return record

    def score(self, i, row):
        if row["field_name"] == KILLS:
            record = self.stream.roster.observe(i, row)
        else:
            record = dict(witness(row, i, None), status="resource_score_name")
        seq = self.kills[row["actor_net_guid"]]
        previous = _prior(seq, record) if record["status"] == "decoded" else None
        seq.append(record)
        return dict(record, previous_row_ordinal=previous and ORDER(previous),
                    difference=record["value"] - previous["value"] if previous else None)

    def death(self, i, row):
        entry = self.deaths.add(i, row)
        if entry["status"] == "decoded":
            start = self.rounds.at(row["time1"])
            if start:
                self.events[start["round"]].append(entry)
        return entry

    def cast(self, cast):
        values = cast["values"]
        key = (cast["source_character_net_guid"], cast["source_player_state_net_guid"],
               values["round"], values["slot"], cast["first_seen_ms"])
        self.casts[key].append(cast["cast_index"])

    def _signature(self, row, body, number, amounts):
        def candidates(t):
            return [dict(event_row_ordinal=e["event_row_ordinal"], lag_ms=t-e["time1"],
                         owner_agrees=body and e["word0"] == body["character_net_guid"])
                    for e in self.events.get(number, ()) if 0 <= t-e["time1"] <= MAX_REPLICATION_LAG_MS]

        def scores(t):
            if not body:
                return []
            return [ORDER(r) for r in self.stream.roster.scores(body["player_state_net_guid"], KILLS, t)]

        t = TIME(row)
        return dict(amounts=amounts.at(row["actor_net_guid"], t, row["object_net_guid"]),
                    score_rows=scores(t), shifted_score_rows=scores(t+2000),
                    deaths=candidates(t), shifted_deaths=candidates(t+2000))

    def compare(self, history, amounts):
        rounds = {}
        for row in history.rows:
            name = row["field_name"]
            if row["status"] != "decoded" or name not in (AMOUNT, SIGNAL):
                continue
            a, t, i = row["actor_net_guid"], TIME(row), ORDER(row)
            start = self.rounds.at(t)
            number = rounds[i] = start and start["round"]
            previous = rounds.get(row["previous_row_ordinal"])
            same = previous == number if previous is not None and number is not None else None
            owner = _prior(self.owners.get(a, ()), row)
            pawn = owner and owner["value"]
            body = self.stream.roster.body(pawn, row, i) if pawn else None
            slot = self.stream.slots.find(pawn, a, row, i) if pawn else None
            at, later = [], []
            if body and slot and start:
                key = pawn, body["player_state_net_guid"], number, slot["slot"]
                at = self.casts.get((*key, t), [])
                later = self.casts.get((*key, t+2000), [])
            signature = self._signature(row, body, number, amounts) if name == SIGNAL else None
            yield dict(resource_row_ordinal=i, round=number, round_event_row_ordinal=start and start["event_row_ordinal"],
                       same_round_as_previous=same, owner_row_ordinal=owner and ORDER(owner), owner_net_guid=pawn,
                       body=body, inventory=slot, casts=at, shifted_casts=later, signature=signature)
