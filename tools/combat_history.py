"""Sparse combat report state. Keep cumulative values separate from changes.

Each of the five array levels has its own current size. When a branch
shrinks or a participant changes, its previous counters cannot supply a
baseline. The report wall flag can remain set across further ordinary hits.
"""
from __future__ import annotations

from dataclasses import dataclass

from combat_reports import Patch


def _value(item, h):
    return item[h].value if h in item else None


def _ordinal(item, h):
    return item[h].ordinal if h in item else None


def _identity(item, h):
    """What tells items apart: a participant is its player state, not the row that last named it."""
    value = _value(item, h)
    return value["player_state_net_guid"] if h == 11 and value is not None else value


@dataclass
class Change:
    prior: dict
    current: dict
    patch: dict
    children: dict


_IDENTITY_HANDLES = (11, 35, 70, 45, 80)


def _apply(earlier, array, identities=_IDENTITY_HANDLES):
    # Copy only touched items. Older dictionaries are also the evidence for
    # this update, including a missing prior versus an explicit zero.
    saved = {index: fields for index, fields in earlier.items() if index < array.size}
    changes = {}
    for index, patch in array.items.items():
        old = saved.get(index, {})
        # Participants, damage types and regions identify the corresponding
        # items. The opt-in evidence view also checks the enclosing round.
        if old and any(h in patch and (patch[h].value is None or _identity(old, h) != _identity(patch, h))
                       for h in identities):
            old = {}
        current, children = old.copy(), {}
        for h, entry in patch.items():
            if isinstance(entry, Patch):
                current[h], children[h] = _apply(old.get(h, {}), entry, identities)
            else:
                current[h] = entry
        changes[index] = Change(old, current, patch, children)
        saved[index] = current
    return saved, changes


def _counter(change, amount, hits, kill, initial):
    old, now, patch = change.prior, change.current, change.patch
    delta, count = None, None
    prior = amount in old and hits in old
    if amount not in patch and hits not in patch:
        basis = "flag_only"
    elif prior:
        basis = "prior"
        delta = now[amount].value - old[amount].value
        count = now[hits].value - old[hits].value
        if delta < 0 or count < 0:
            basis = "decreased"
    elif initial in patch and amount in patch and hits in patch:
        basis = "first"
        delta, count = patch[amount].value, patch[hits].value
    else:
        basis = "unknown"
    return {"basis": basis, "hits": _value(now, hits), "damage": _value(now, amount),
            "previous_hits": _value(old, hits), "previous_damage": _value(old, amount),
            "hit_change": count, "damage_change": delta,
            "kill_change": kill in patch and patch[kill].value and not _value(old, kill),
            "kill_after": _value(now, kill), "kill_row_ordinal": _ordinal(now, kill),
            "hits_row_ordinal": _ordinal(now, hits), "damage_row_ordinal": _ordinal(now, amount),
            "previous_hits_row_ordinal": _ordinal(old, hits), "previous_damage_row_ordinal": _ordinal(old, amount)}


def _side(change, amount, hits, kill):
    if any(h in change.patch for h in (amount, hits, kill)):
        return _counter(change, amount, hits, kill, 11)
    return None


def _regions(change):
    for side, types, cls, slots in (("dealt", 26, 35, 44), ("received", 61, 70, 79)):
        region, hits, amount, wall, kill, armor = range(slots + 1, slots + 7)
        for t, damage in change.children.get(types, {}).items():
            for r, update in damage.children.get(slots, {}).items():
                now = update.current
                yield {"side": side, "damage_index": t, "region_index": r,
                       "damage_type_net_guid": _value(damage.current, cls),
                       "damage_type_row_ordinal": _ordinal(damage.current, cls),
                       "damage_icon_net_guid": _value(damage.current, cls + 1),
                       "damage_icon_row_ordinal": _ordinal(damage.current, cls + 1),
                       "region": _value(now, region), "region_row_ordinal": _ordinal(now, region),
                       "wall_before": _value(update.prior, wall), "wall_after": _value(now, wall),
                       "wall_row_ordinal": _ordinal(now, wall),
                       "destroyed_armor_net_guid": _value(now, armor),
                       "destroyed_armor_row_ordinal": _ordinal(now, armor),
                       **_counter(update, amount, hits, kill, region)}


def _assist(patch):
    if 23 not in patch and 24 not in patch:
        return None
    return {"type": _value(patch, 23), "killer_player_state_net_guid": _value(patch, 24),
            "type_row_ordinal": _ordinal(patch, 23), "killer_row_ordinal": _ordinal(patch, 24),
            "adjacent_writes": 23 in patch and 24 in patch and patch[23].ordinal + 1 == patch[24].ordinal}


def _interaction(index, change):
    return {"interaction_index": index, "participant": _value(change.current, 11),
            "participant_row_ordinal": _ordinal(change.current, 11),
            "combat_report_index": _value(change.current, 96),
            "dealt": _side(change, 18, 19, 22), "received": _side(change, 20, 21, 25),
            "assist": _assist(change.patch), "regions": list(_regions(change))}


class History:
    _identity_handles = _IDENTITY_HANDLES

    def __init__(self):
        self.reports = {}

    def reject(self, row):
        self.reports.pop((row["actor_net_guid"], row["object_net_guid"]), None)

    def apply(self, row, tree):
        key = row["actor_net_guid"], row["object_net_guid"]
        self.reports[key], updates = _apply(self.reports.get(key, {}), tree, self._identity_handles)
        views = []
        for r, group in updates.items():
            for j, change in group.children.get(4, {}).items():
                views.append({"round_index": r, "report_index": j,
                              "round_number": _value(change.current, 5), "round_num": _value(group.current, 3),
                              "resurrector_player_state_net_guid": _value(change.patch, 98),
                              "died": _value(change.patch, 103), "death_location": _value(change.patch, 104),
                              "interactions": [_interaction(k, member)
                                               for k, member in change.children.get(10, {}).items()]})
        return views
