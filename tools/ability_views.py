"""Attach prior player, phase and call evidence to sparse cast observations."""
from __future__ import annotations

from ability_history import History, changes
from ability_updates import Array, Decoder
from combat_stream import COORDS
from wire_bits import WireError


def _shapes(node, path=()):
    yield {"path": path, "size": node.size, "writes": list(node.items), "extra_zero": node.extra_zero,
           "array_row_ordinal": node.ordinal}
    for j, fields in node.items.items():
        for h, child in fields.items():
            if isinstance(child, Array):
                yield from _shapes(child, (*path, j, h))


class Casts:
    def __init__(self, stream):
        self.stream = stream
        self.decoder = Decoder(stream.roster)
        self.history = History()
        self.changes = []
        self.first = {}

    def read(self, rows):
        i, parent = rows[-1]
        # The ordinal range and widths locate every original window,
        # including those on rejected or incomplete updates. Do not copy
        # a subject, its encoded bytes or the enclosing array.
        item = {k: parent[k] for k in COORDS}
        item.update(first_row_ordinal=rows[0][0], last_row_ordinal=i, redacted=True,
                    widths=[r["bit_count"] for _, r in rows], handles=[r["handle"] for _, r in rows])
        try:
            tree = self.decoder.decode(rows)
            frames = self.history.apply(parent, tree)
        except WireError as error:
            for _, row in rows:
                self.history.reject(row)
            return {**item, "status": str(error), "shapes": None}, []

        body, possession = self.stream.owner(parent, i)
        item.update(status="decoded", shapes=list(_shapes(tree)), body=body, possession=possession)
        result = []
        for frame in frames:
            values = frame.values
            subject = values["player"]
            confirmed = bool(body and subject and body["player_state_net_guid"] == subject["player_state_net_guid"])
            who = body["character_net_guid"] if confirmed else None
            player = body["player_state_net_guid"] if confirmed else None
            record = {"cast_index": frame.index, "position": frame.position, "rank_from_end": frame.rank,
                      "parent_row_ordinal": i, "source_character_net_guid": who, "source_player_state_net_guid": player}
            result.append({**record, "values": values})
            self.first.setdefault(frame.index, (who, player, values["cast_time"], values["round_phase"]))
            for change in changes(frame):
                self.changes.append({**record, **change, "time_ms": parent["time_ms"],
                                     "first_seen_ms": self.history.observed[frame.index]["first_seen_ms"],
                                     "first_row_ordinal": rows[0][0], "packet_id": parent["packet_id"],
                                     "round": values["round"], "slot": values["slot"]})
        return item, result

    def summaries(self, timeline, game):
        for cast in self.history.casts():
            who, state, seconds, phase = self.first[cast["cast_index"]]
            ms, values = cast["first_seen_ms"], cast["values"]
            clock = None
            if timeline:
                clock = timeline.project(values["round"], phase, seconds, ms)
                clock["sample"] = self.stream.samples.compare(game, ms, seconds, None)
            yield {**cast, "source_character_net_guid": who, "source_player_state_net_guid": state,
                   "first_round_phase": phase, "clock": clock}


def first_heal(change, accepted, timeline, samples, game):
    """Use the first target values, only when each has one exact prefix.

    The time field belongs to an effect, not an individual affected player.
    For a multi-target effect compare the earliest contributing call across
    its initial targets. Later target additions cannot reset this reference.
    """
    if (not timeline or change["previous_value"] is not None or change["ambiguous"] or not change["targets"]):
        return None
    proofs = [t.get("heal_prefix") for t in change["targets"]]
    if any(not proof or proof["result"] != "unique_sum" for proof in proofs):
        return None
    ordinal = min(p["first_call_ordinal"] for p in proofs)
    heal, transform = accepted[ordinal]
    ms = heal["time_ms"]
    phase = timeline.at(ordinal, ms, heal["packet_id"])
    if not phase or phase["round"] != change["round"]:
        return None
    elapsed = change["time"]
    return {"first_call_ordinal": ordinal, "time_ms": ms, "phase": phase["phase"],
            "state_row_ordinal": phase["state_row_ordinal"], "transform_time": transform,
            "difference_ms": ms - phase["time_ms"] - 1000 * elapsed,
            "sample": samples.compare(game, ms, elapsed, transform)}
