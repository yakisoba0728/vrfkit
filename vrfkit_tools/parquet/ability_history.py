"""Track casts across moving array indices without carrying stale target fields."""
from __future__ import annotations

from collections import Counter, defaultdict
from dataclasses import dataclass

from ..wire import OBJECT_COORDINATES, WireError
from .ability_updates import Array, Decoder

CAST = {3: "player", 4: "slot", 5: "round", 6: "round_phase", 7: "cast_time", 8: "cast_location", 12: "destroyed_count"}
EFFECT = {14: "statistic", 15: "localized_stat", 16: "value", 17: "time"}
TARGET = {19: "player_state_net_guid", 20: "value"}
REQUIRED = {2: CAST.keys(), 9: {10}, 13: EFFECT.keys(), 18: TARGET.keys()}


def advance(prior, edit, parent=2):
    result = {j: value for j, value in prior.items() if j < edit.size}
    for index, fields in edit.items.items():
        # A complete cast header starts a new generation, including its children.
        record = {} if parent == 2 and CAST.keys() <= fields.keys() else result.get(index, {}).copy()
        for slot, write in fields.items():
            record[slot] = advance(record.get(slot, {}), write, slot) if isinstance(write, Array) else write
        if not REQUIRED[parent] <= record.keys():
            raise WireError("cast_incomplete_item")
        result[index] = record
    if len(result) != edit.size:
        raise WireError("cast_missing_index")
    return result


def _values(node, names):
    result = {label: node[k].value for k, label in names.items()}
    result["source_rows"] = {label: node[k].ordinal for k, label in names.items()}
    return result


def values(node):
    out = _values(node, CAST)
    out["effect_locations"] = [dict(point=p[10].value, row_ordinal=p[10].ordinal) for p in node.get(9, {}).values()]
    effects = out["effects"] = []
    for item in node.get(13, {}).values():
        record = _values(item, EFFECT)
        record["string_table"], record["localized_stat"] = record["localized_stat"]
        record["affected_targets"] = [_values(t, TARGET) for t in item.get(18, {}).values()]
        effects.append(record)
    return out


def _identity(node):
    participant = node[3].value
    if participant:
        return (participant["player_state_net_guid"], *(node[h].value for h in (5, 4, 7, 8)))
    return None


def content(node, *, omit_empty=False):
    result = {}
    for h, value in node.items():
        if h in (9, 13, 18):
            if value or not omit_empty:
                result[h] = tuple(content(value[i], omit_empty=omit_empty) for i in range(len(value)))
        else:
            result[h] = value.value["player_state_net_guid"] if value.value and h == 3 else value.value
    return result


@dataclass(frozen=True, slots=True)
class Frame:
    index: int
    position: int
    rank: int
    current: dict
    previous: dict | None

    @property
    def changed(self):
        return self.previous is None or self.previous is not self.current and content(self.previous) != content(self.current)


class History:
    def __init__(self):
        self.active, self.observed = {}, []

    def reject(self, row):
        self.active.pop((row["actor_net_guid"], row["object_net_guid"]), None)

    def apply(self, row, tree):
        key = row["actor_net_guid"], row["object_net_guid"]
        clock = row["time_ms"], row["packet_id"], tree.ordinal
        base, earlier, last = self.active.pop(key, ({}, {}, None))
        if last and (last[2] >= clock[2] or last[0] > clock[0] or last[1] > clock[1]):
            raise WireError("cast_backwards")
        current = advance(base, tree)
        signatures = [_identity(current[i]) for i in range(tree.size)]
        remaining = Counter(signatures)
        frames, by_key = [], {}
        for j, sig in enumerate(signatures):
            remaining[sig] -= 1
            rank = remaining[sig]
            prior = earlier.get((sig, rank)) if sig is not None else None
            if prior:
                record = self.observed[prior.index]
            else:
                record = dict(cast_index=len(self.observed), actor_net_guid=key[0], object_net_guid=key[1],
                              rank_from_end=rank, first_seen_ms=clock[0], first_parent_row_ordinal=tree.ordinal)
                self.observed.append(record)
            frame = Frame(record["cast_index"], j, rank, current[j], prior.current if prior else None)
            record.update(last_seen_ms=clock[0], last_parent_row_ordinal=tree.ordinal, current=current[j])
            by_key[sig, rank] = frame
            frames.append(frame)
        self.active[key] = current, by_key, clock
        return frames


def _pairs(old, new, key):
    def group(items):
        index = defaultdict(list)
        for i, node in items.items():
            index[key(node)].append((i, node))
        return index

    earlier = group(old)
    for sig, nodes in group(new).items():
        previous = earlier.get(sig, ())
        conflict = len(nodes) != 1 or len(previous) > 1
        old_pos, old_node = previous[0] if previous and not conflict else (None, None)
        for i, node in nodes:
            yield i, node, old_pos, old_node, conflict


def _difference(node, old, key, conflict):
    current, prior = node[key], old and old[key]
    return dict(ambiguous=conflict, value=current.value, value_row_ordinal=current.ordinal,
                previous_value=prior and prior.value, previous_value_row_ordinal=prior and prior.ordinal,
                difference=current.value - prior.value if prior else None)


def _targets(node):
    return [(t[19].value, t[20].value) for t in node.get(18, {}).values()]


def changes(frame):
    previous = (frame.previous or {}).get(13, {})
    for j, node, k, old, unsure in _pairs(previous, frame.current.get(13, {}), lambda x: (x[14].value, x[15].value)):
        if (old and node[16].value == old[16].value and node[17].value == old[17].value
                and (18 in node) == (18 in old) and _targets(node) == _targets(old)):
            continue
        targets = []
        for n, target, pos, prior, many in _pairs((old or {}).get(18, {}), node.get(18, {}), lambda t: t[19].value):
            targets.append(dict(target_index=n, previous_target_index=pos, player_state_net_guid=target[19].value,
                                **_difference(target, prior, 20, unsure or many)))
        table, label = node[15].value
        yield dict(cast_index=frame.index, effect_index=j, previous_effect_index=k, statistic=node[14].value,
                   string_table=table, localized_stat=label, time=node[17].value, targets_present=18 in node,
                   previous_targets_present=18 in old if old else None, targets=targets, **_difference(node, old, 16, unsure))


class Casts:
    def __init__(self, stream):
        self.stream = stream
        self.decoder = Decoder(stream.roster)
        self.history = History()
        self.changes, self.first = [], {}

    def read(self, rows):
        i, parent = rows[-1]
        begin = rows[0][0]
        record = dict(first_row_ordinal=begin, last_row_ordinal=i, redacted=True,
                      widths=[r["bit_count"] for _, r in rows], handles=[r["handle"] for _, r in rows],
                      **{k: parent[k] for k in OBJECT_COORDINATES})
        try:
            tree = self.decoder.decode(rows)
            frames = self.history.apply(parent, tree)
        except WireError as error:
            for _, row in rows:
                self.history.reject(row)
            return dict(record, status=str(error), shapes=None), []
        body, possession = self.stream.owner(parent, i)
        record.update(status="decoded", shapes=list(tree.shapes()), body=body, possession=possession)
        out = []
        for frame in frames:
            data = values(frame.current)
            subject = data["player"]
            linked = body and subject and body["player_state_net_guid"] == subject["player_state_net_guid"]
            actor, player = (body["character_net_guid"], body["player_state_net_guid"]) if linked else (None, None)
            description = dict(cast_index=frame.index, position=frame.position, rank_from_end=frame.rank,
                               parent_row_ordinal=i, source_character_net_guid=actor, source_player_state_net_guid=player)
            out.append(dict(description, values=data, changed=frame.changed))
            self.first.setdefault(frame.index, (actor, player, data["cast_time"], data["round_phase"], begin, parent["packet_id"]))
            for change in changes(frame):
                self.changes.append(dict(description, **change, time_ms=parent["time_ms"],
                                         first_seen_ms=self.history.observed[frame.index]["first_seen_ms"],
                                         first_row_ordinal=begin, packet_id=parent["packet_id"],
                                         round=data["round"], slot=data["slot"]))
        return record, out

    def summaries(self, timeline, game):
        for record in self.history.observed:
            actor, player, seconds, phase, ordinal, packet = self.first[record["cast_index"]]
            ms, data = record["first_seen_ms"], values(record["current"])
            clock = None
            if timeline:
                clock = timeline.project(data["round"], phase, seconds, ms)
                clock["sample"] = self.stream.samples.compare(game, ms, seconds, None)
                clock["observation"] = timeline.observation(ordinal, ms, packet, data["round"], phase)
            yield dict({k: v for k, v in record.items() if k != "current"}, values=data,
                       source_character_net_guid=actor, source_player_state_net_guid=player, first_round_phase=phase,
                       first_row_ordinal=ordinal, first_packet_id=packet, clock=clock)
