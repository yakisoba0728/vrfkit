"""Compare casts, charge writes and kill counters without inferring an unobserved spend."""
from __future__ import annotations

from collections import defaultdict

from ..wire import WireError, raw_hex, same_coordinates
from .ability_resources import AMOUNT, KILLS, SIGNAL
from .events import event_issue, round_at
from .inventory_slots import actor_ref
from .parameters import witness
from .phase_samples import _sample
from .resource_history import ORDER, TIME
from .respawns import typed
from .team_state import prior

LAG, SHIFT, WINDOW = 50, 2000, 32


def _offset(cast, key, ms):
    start = cast["clock"] and cast["clock"][key]
    return start["projected_ms"] - ms if start else None


class Context:
    def __init__(self, stream, starts):
        self.stream, self.starts = stream, starts
        self.owners, self.kills, self.deaths, self.events, self.casts = (defaultdict(list) for _ in range(5))

    def death(self, i, row):
        issue = event_issue(row, "characterDeath", "group")
        entry = dict(event_row_ordinal=i, status=issue or "decoded", time1=row["time1"], word0=row["word0"],
                     word1=row["word1"], raw_payload_hex=raw_hex(row["raw_payload"]))
        if not issue:
            self.deaths[row["word1"]].append(entry)
            if start := round_at(self.starts, row["time1"]):
                self.events[start["round"]].append(entry)
        return entry

    def owner(self, i, row):
        roster, guid = self.stream.roster, row["actor_net_guid"]
        opened = roster.actors.on_channel(row)
        try:
            if (not same_coordinates(row, row) or not opened or guid & 1 or opened["class_path"] != row["group_path"]
                    or row["field_name"] != "Owner"):
                raise WireError("resource_owner")
            typed(row, "value_i64")
            value, status = actor_ref(row, roster.declared), "decoded"
        except WireError as exc:
            value, status = None, str(exc)
        item = dict(witness(i, row, value), status=status)
        self.owners[guid].append(item)
        return item

    def score(self, i, row):
        if row["field_name"] == KILLS:
            item = self.stream.roster.observe(i, row)
        else:
            item = dict(witness(i, row, None), status="resource_score_name")
        seq = self.kills[row["actor_net_guid"]]
        previous = prior(seq, row, i) if item["status"] == "decoded" else None
        seq.append(item)
        return dict(item, previous_row_ordinal=previous and ORDER(previous),
                    difference=item["value"] - previous["value"] if previous else None)

    def cast(self, item):
        values = item["values"]
        key = (item["source_character_net_guid"], item["source_player_state_net_guid"], values["round"], values["slot"])
        self.casts[key].append(item)

    def _signature(self, history, row, number, body):
        def scores(at):
            if not body:
                return []
            key = body["player_state_net_guid"], KILLS, at
            return list(map(ORDER, self.stream.roster.counters.get(key, ())))

        def candidates(at):
            return [dict(event_row_ordinal=e["event_row_ordinal"], lag_ms=at - e["time1"],
                         owner_agrees=body and e["word0"] == body["character_net_guid"])
                    for e in self.events.get(number, ()) if 0 <= at - e["time1"] <= LAG]

        ms = TIME(row)
        return dict(amounts=history.at(row["actor_net_guid"], ms, row["object_net_guid"]),
                    score_rows=scores(ms), shifted_score_rows=scores(ms + SHIFT),
                    deaths=candidates(ms), shifted_deaths=candidates(ms + SHIFT))

    def comparisons(self, history, elapsed):
        numbers = {}
        for row in history.rows:
            name = row["field_name"]
            if row["status"] != "decoded" or name not in (AMOUNT, SIGNAL):
                continue
            item, i, ms = row["actor_net_guid"], ORDER(row), TIME(row)
            start = round_at(self.starts, ms)
            number = numbers[i] = start and start["round"]
            old = numbers.get(row["previous_row_ordinal"])
            owner = prior(self.owners.get(item, ()), row, i)
            actor = owner and owner["value"]
            body = self.stream.roster.body(actor, row, i) if actor else None
            slot = self.stream.slots.find(actor, item, row, i) if actor else None
            bound = bool(body and slot and start)
            key = (actor, body["player_state_net_guid"], number, slot["slot"]) if bound else None
            casts = self.casts.get(key, ())
            compare = dict(resource_row_ordinal=i, round=number, round_event_row_ordinal=start and start["event_row_ordinal"],
                           same_round_as_previous=old == number if None not in (old, number) else None,
                           owner_row_ordinal=owner and ORDER(owner), owner_net_guid=actor, body=body, inventory=slot,
                           casts=[r["cast_index"] for r in casts if r["first_seen_ms"] == ms],
                           shifted_casts=[r["cast_index"] for r in casts if r["first_seen_ms"] == ms + SHIFT],
                           signature=self._signature(history, row, number, body) if name == SIGNAL else None)
            spend = None
            if name == AMOUNT and row["difference"] is not None and row["difference"] < 0:
                items = [dict(cast_index=v["cast_index"], observation_lag_ms=v["first_seen_ms"] - ms,
                              reported_delta_ms=_offset(v, "reported_phase", ms), buy_end_delta_ms=_offset(v, "buy_end", ms),
                              game_elapsed=_sample(elapsed, ms, v["values"]["cast_time"])) for v in casts]
                spend = dict(resource_row_ordinal=i, decrease=-row["difference"], eligible=bound, observations=items)
                for prefix, shift in (("", 0), ("shifted_", SHIFT)):
                    for label, field in (("reported_phase", "reported_delta_ms"), ("buy_end", "buy_end_delta_ms")):
                        spend[prefix + label] = [v["cast_index"] for v in items
                                                 if v[field] is not None and abs(v[field] - shift) <= WINDOW]
            yield row, compare, spend
