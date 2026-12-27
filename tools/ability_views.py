"""Attach prior player, phase and call evidence to sparse cast observations."""
from __future__ import annotations

from collections import Counter

from ability_history import History, changes
from ability_updates import Array, Decoder
from combat_stream import COORDS
from wire_bits import WireError

CHECK_COUNTS = ("round_event_agreement", "round_event_conflict", "missing_round_event", "missing_clock",
                "missing_transition", "ordinal_boundary", "projection_ahead", "projection_close_32",
                "zero_cast_time", "simultaneous_elapsed", "simultaneous_equal", "first_effect",
                "repeated_effect", "statistic_change", "effect_time_change", "effect_before_cast_value")


class Checks:
    """Compare independent observations without choosing a canonical cast time."""

    def __init__(self):
        self.counts = Counter(dict.fromkeys(CHECK_COUNTS, 0))
        self.phase_pairs = Counter({f"{a}/{b}": 0 for a in range(2, 6) for b in range(2, 7)})
        self.effects = {}

    def frame(self, frame):
        """Check the first observed statistic and time at each cast-relative effect index."""
        counts = self.counts
        changes = []
        for j, effect in enumerate(frame["values"]["effects"]):
            key = frame["cast_index"], j
            stat, time = effect["statistic"], effect["time"]
            if key not in self.effects:
                self.effects[key] = stat, time, frame["parent_row_ordinal"]
                counts["first_effect"] += 1
                counts["effect_before_cast_value"] += time < frame["values"]["cast_time"]
                continue
            first_stat, first_time, ordinal = self.effects[key]
            counts["repeated_effect"] += 1
            counts["statistic_change"] += first_stat != stat
            counts["effect_time_change"] += first_time != time
            if first_stat != stat or first_time != time:
                changes.append({"effect_index": j, "first_parent_row_ordinal": ordinal,
                                "first_statistic": first_stat, "first_time": first_time})
        return changes

    def cast(self, cast):
        counts = self.counts
        counts["zero_cast_time"] += cast["values"]["cast_time"] == 0
        clock = cast["clock"]
        if not clock:
            counts["missing_clock"] += 1
            return
        row = clock["observation"]
        self.phase_pairs[f'{cast["first_round_phase"]}/{row["through_ms_phase"]}'] += 1
        counts["round_event_agreement"] += row["round_event_agrees"] is True
        counts["round_event_conflict"] += row["round_event_agrees"] is False
        counts["missing_round_event"] += row["round_event_agrees"] is None
        through = row["through_ms_state_row_ordinal"]
        counts["ordinal_boundary"] += through is not None and through >= cast["first_row_ordinal"]
        if clock["reported_phase"]:
            lag = clock["reported_phase"]["observation_minus_projection_ms"]
            counts["projection_ahead"] += lag < 0
            counts["projection_close_32"] += abs(lag) <= 32
        else:
            counts["missing_transition"] += 1
        if row["in_reported_interval"]:
            equal = clock["sample"]["elapsed"]["equal"]
            counts["simultaneous_elapsed"] += equal is not None
            counts["simultaneous_equal"] += equal is True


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
        # Index account-bearing windows without copying their contents.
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
            result.append({**record, "changed": frame.changed, "values": values})
            self.first.setdefault(frame.index, (who, player, values["cast_time"], values["round_phase"],
                                                rows[0][0], parent["packet_id"]))
            for change in changes(frame):
                self.changes.append({**record, **change, "time_ms": parent["time_ms"],
                                     "first_seen_ms": self.history.observed[frame.index]["first_seen_ms"],
                                     "first_row_ordinal": rows[0][0], "packet_id": parent["packet_id"],
                                     "round": values["round"], "slot": values["slot"]})
        return item, result

    def summaries(self, timeline, game):
        for cast in self.history.casts():
            who, state, seconds, phase, ordinal, packet = self.first[cast["cast_index"]]
            ms, values = cast["first_seen_ms"], cast["values"]
            clock = None
            if timeline:
                clock = timeline.project(values["round"], phase, seconds, ms)
                clock["sample"] = self.stream.samples.compare(game, ms, seconds, None)
                clock["observation"] = timeline.observation(ordinal, ms, packet, values["round"], phase)
            yield {**cast, "source_character_net_guid": who, "source_player_state_net_guid": state,
                   "first_round_phase": phase, "first_row_ordinal": ordinal, "first_packet_id": packet,
                   "clock": clock}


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
