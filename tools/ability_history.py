"""Replay ability writes and compare successive observations of one cast.

Array indices are storage positions. Preserve their sparse writes, including
an explicit zero, but compare counters by the observed cast, statistic and
target. A missing or non-unique identity cannot provide a prior value.
"""
from __future__ import annotations

from collections import defaultdict
from dataclasses import dataclass

from ability_updates import Array
from extract_ability_stats import INITIAL_WIDTHS
from wire_bits import WireError

CAST = {3: "player", 4: "slot", 5: "round", 6: "round_phase", 7: "cast_time", 8: "cast_location", 12: "destroyed_count"}
EFFECT = {14: "statistic", 15: "localized_stat", 16: "value", 17: "time"}
TARGET = {19: "player_state_net_guid", 20: "value"}
REQUIRED = {2: CAST.keys(), 9: {10}, 13: EFFECT.keys(), 18: TARGET.keys()}


def _advance(prior, array, parent=2):
    saved = {j: node for j, node in prior.items() if j < array.size}
    for j, patch in array.items.items():
        old = saved.get(j, {})
        if parent == 2 and INITIAL_WIDTHS.keys() <= patch.keys():
            # This slot can now hold a different cast. Rebuild even the
            # supplied arrays from empty so an omitted grandchild cannot
            # inherit the previous effect's targets.
            old = {}
        updated = old.copy()
        for h, write in patch.items():
            updated[h] = _advance(old.get(h, {}), write, h) if isinstance(write, Array) else write
        if not REQUIRED[parent] <= updated.keys():
            raise WireError("cast_incomplete_item")
        saved[j] = updated
    if len(saved) != array.size:
        raise WireError("cast_missing_index")
    return saved


def _fields(node, keys):
    return {**{k: node[h].value for h, k in keys.items()},
            "source_rows": {k: node[h].ordinal for h, k in keys.items()}}


def _effect(node):
    info = _fields(node, EFFECT)
    info["string_table"], info["localized_stat"] = info["localized_stat"]
    info["affected_targets"] = [_fields(t, TARGET) for t in node.get(18, {}).values()]
    return info


def _values(node):
    return {**_fields(node, CAST), "effects": [_effect(z) for z in node.get(13, {}).values()],
            "effect_locations": [{"point": row[10].value, "row_ordinal": row[10].ordinal}
                                 for row in node.get(9, {}).values()]}


def _identity(cast):
    who = cast[3].value
    if who:
        return who["player_state_net_guid"], *(cast[h].value for h in (5, 4, 7, 8))
    return None


def content(node, *, omit_empty=False):
    """Compare reconstructed values independently of their physical source rows."""
    result = {}
    for h, write in node.items():
        if h in (9, 13, 18):
            if write or not omit_empty:
                result[h] = tuple(content(write[j], omit_empty=omit_empty) for j in range(len(write)))
        elif h == 3:
            result[h] = write.value and write.value["player_state_net_guid"]
        else:
            result[h] = write.value
    return result


@dataclass(frozen=True)
class Frame:
    index: int
    position: int
    rank: int
    current: dict
    previous: dict | None

    @property
    def values(self):
        return _values(self.current)

    @property
    def changed(self):
        return self.previous is None or (self.current is not self.previous and content(self.current) != content(self.previous))


class History:
    def __init__(self):
        self.active = {}
        self.observed = []

    def reject(self, row):
        self.active.pop((row["actor_net_guid"], row["object_net_guid"]), None)

    def snapshot(self, actor, obj):
        """Freeze the current ordered slots. Later patches copy each modified node."""
        state = self.active.get((actor, obj))
        if state is not None:
            return tuple(state[1].values())
        return None

    def apply(self, row, tree):
        key = row["actor_net_guid"], row["object_net_guid"]
        at = row["time_ms"], row["packet_id"], tree.ordinal
        # Remove the baseline before validation. Rejection cannot leave an
        # earlier cast in place for the next sparse update.
        old, previous, last = self.active.pop(key, ({}, {}, None))
        if last and (at[0] < last[0] or at[1] < last[1] or at[2] <= last[2]):
            raise WireError("cast_backwards")
        state = _advance(old, tree)
        totals = defaultdict(int)
        ids = [_identity(state[j]) for j in range(tree.size)]
        for entry in ids:
            totals[entry] += 1
        active, frames = {}, []
        for j, entry in enumerate(ids):
            totals[entry] -= 1
            rank = totals[entry]
            prior = previous.get((entry, rank)) if entry is not None else None
            if prior is None:
                index = len(self.observed)
                record = {"cast_index": index, "actor_net_guid": key[0], "object_net_guid": key[1],
                          "rank_from_end": rank, "first_seen_ms": at[0], "first_parent_row_ordinal": tree.ordinal}
                self.observed.append(record)
            else:
                index = prior.index
                record = self.observed[index]
            frame = Frame(index, j, rank, state[j], prior.current if prior else None)
            record.update(last_seen_ms=at[0], last_parent_row_ordinal=tree.ordinal, current=state[j])
            active[entry, rank] = frame
            frames.append(frame)
        self.active[key] = state, active, at
        return frames

    def casts(self):
        for record in self.observed:
            yield {**{k: v for k, v in record.items() if k != "current"}, "values": _values(record["current"])}


def _indexed(rows, key):
    groups = defaultdict(list)
    for i, row in rows.items():
        groups[key(row)].append((i, row))
    return groups


def _pairs(previous, current, key):
    earlier, now = _indexed(previous, key), _indexed(current, key)
    for k, items in now.items():
        old = earlier.get(k, ())
        ambiguous = len(items) > 1 or len(old) > 1
        prior_index, prior = old[0] if old and not ambiguous else (None, None)
        for index, node in items:
            yield index, node, prior_index, prior, ambiguous


def _delta(prior, node, h, ambiguous):
    before = prior[h] if prior else None
    return {"ambiguous": ambiguous, "previous_value": before.value if before else None, "value": node[h].value,
            "difference": node[h].value - before.value if before else None,
            "previous_value_row_ordinal": before.ordinal if before else None, "value_row_ordinal": node[h].ordinal}


def _targets(effect):
    return tuple((t[19].value, t[20].value) for t in effect.get(18, {}).values())


def changes(frame):
    """Emit a new or changed statistic, including all its currently observed targets.

    No implied zero for a new value, no negative delta for a disappearing row.
    """
    previous = (frame.previous or {}).get(13, {})
    current = frame.current.get(13, {})

    def key(node):
        return node[14].value, node[15].value

    for j, node, k, prior, ambiguous in _pairs(previous, current, key):
        if (prior and prior[16].value == node[16].value and prior[17].value == node[17].value
                and (18 in prior) == (18 in node)
                and _targets(prior) == _targets(node)):
            continue
        earlier = prior.get(18, {}) if prior else {}
        targets = [{"target_index": i, "previous_target_index": pos, "player_state_net_guid": target[19].value,
                    **_delta(old, target, 20, ambiguous or multiple)}
                   for i, target, pos, old, multiple in _pairs(earlier, node.get(18, {}), lambda t: t[19].value)]
        table, name = node[15].value
        yield {"cast_index": frame.index, "effect_index": j, "previous_effect_index": k,
               "statistic": node[14].value, "string_table": table, "localized_stat": name,
               "time": node[17].value, "targets_present": 18 in node,
               "previous_targets_present": 18 in prior if prior else None, "targets": targets,
               **_delta(prior, node, 16, ambiguous)}
