"""Compare sparse slot updates to independent owners and checkpoint snapshots.

This module computes evidence counts. Values carried across a change of
subject are predictions. Keep the original omission in a decoded delta.
"""
from __future__ import annotations

from bisect import bisect_right
from collections import Counter, defaultdict
from operator import itemgetter

import connection_children
from connection_predictions import compare, prediction_keys
from connection_scope import ARRAY, BASE, JANUS, MEMBERS, OBSERVER, OWNER, PLAYER_STATE_GROUPS
from connection_votes import Timeline
from wire_bits import WireError

SHIFT_MS = 2000
ROSTER_LOOKAHEAD_MS = 600
EMPTY = (None, None, None)
COMMON = (
    "scopes", "players", "observers", "parents", "changes", "bits", "leaves", "expanded", "subjects",
    "parent_26", "parent_29", "parent_47", "parent_50", "afk_writes", "afk_true", "status_1", "status_2",
    "status_3", "status_4", "replacements", "base_parents", "owner_parents", "owner_complete",
    "owner_prior", "with_owner", "without_owner", "null_owner",
)
SNAPSHOTS = (
    "unbound", "base_checked", "base_exact", "base_earlier", "base_later", "base_reset",
    "base_future_roster", "base_aligned", "owner_checked", "owner_exact", "owner_earlier", "owner_later",
    "owner_players", "owner_consensus", "absent_players", "absent_consensus", "base_owner_checked",
    "base_owner_agree", "base_owner_rotated", "base_absent_agree", "nondefault_checked", "nondefault_agree",
    "nondefault_rotated", *prediction_keys(),
)


def counters(saved):
    keys = COMMON + (SNAPSHOTS if saved else ("replaced_at_first_full",))
    return Counter(dict.fromkeys(keys, 0))


def _merge(old, edit, reset):
    player = edit["player"] if edit["player"] is not None else old[0]
    if reset and player != old[0]:
        old = EMPTY
    return (player, edit["afk"] if edit["afk"] is not None else old[1],
            edit["status"] if edit["status"] is not None else old[2])


def _roster(slots):
    return tuple(slot[0] for slot in slots)


class Track:
    """History of one array on one actor. Apply simultaneous edits together."""
    def __init__(self):
        self.samples = []

    def write(self, time_ms, capacity, changes):
        last, slots, reset = self.samples[-1] if self.samples else (0, (), ())
        if time_ms < last or capacity < len(slots):
            raise WireError("connection_history")
        current = list(slots) + [EMPTY] * (capacity - len(slots))
        control = list(reset) + [EMPTY] * (capacity - len(reset))
        replaced = 0
        for edit in changes:
            idx = edit["index"]
            old = current[idx]
            current[idx] = _merge(old, edit, False)
            control[idx] = _merge(control[idx], edit, True)
            replaced += old[0] is not None and old[0] != current[idx][0]
        if any(None in slot for slot in current) or len(set(_roster(current))) != capacity:
            raise WireError("connection_slot")
        result = tuple(current)
        self.samples.append((time_ms, result, tuple(control)))
        return result, replaced

    def at(self, time_ms, *, reset=False):
        i = bisect_right(self.samples, time_ms, key=itemgetter(0))
        return self.samples[i - 1][2 if reset else 1] if i else ()

    def align(self, time_ms, roster):
        """Use only the ordered subjects to select the first matching roster."""
        current = self.at(time_ms)
        if _roster(current) == roster:
            return current, False
        i = bisect_right(self.samples, time_ms, key=itemgetter(0))
        for j in range(i, len(self.samples)):
            when, candidate, _ = self.samples[j]
            if when > time_ms + ROSTER_LOOKAHEAD_MS:
                break
            if _roster(candidate) == roster:
                return candidate, True
        return (), False


def _matches(truth, guess):
    return sum(x == y for x, y in zip(truth, guess))


def _snapshot(counts, track, kind, time_ms, slots):
    counts[kind + "_checked"] += len(slots)
    counts[kind + "_exact"] += _matches(slots, track.at(time_ms))
    counts[kind + "_earlier"] += _matches(slots, track.at(time_ms - SHIFT_MS))
    counts[kind + "_later"] += _matches(slots, track.at(time_ms + SHIFT_MS))
    if kind == "base":
        counts["base_reset"] += _matches(slots, track.at(time_ms, reset=True))
        aligned, future = track.align(time_ms, _roster(slots))
        counts["base_future_roster"] += future
        counts["base_aligned"] += _matches(slots, aligned)
        return aligned
    return ()


class Views:
    """Compare explicit checkpoint writes by player, independent of array index."""
    def __init__(self, players):
        order = tuple(players)
        self.rotated = dict(zip(order, order[1:] + order[:1])) if len(order) > 1 else {}
        self.base = {}
        self.active = defaultdict(set)
        self.absent = defaultdict(set)
        self.owner_time = None

    def add(self, kind, role, slots, players, time_ms):
        if role == "with_owner":
            if self.owner_time is not None and self.owner_time != time_ms:
                raise WireError("connection_owner_clock")
            self.owner_time = time_ms
        for player, afk, status in slots:
            if player not in players:
                continue
            if kind == "base":
                if player in self.base:
                    raise WireError("connection_repeated_base")
                self.base[player] = afk, status
            elif role == "with_owner":
                self.active[player].add((afk, status))
            elif role == "without_owner":
                self.absent[player].add((afk, status))

    def count(self, counts, timeline):
        for label, views in (("owner", self.active), ("absent", self.absent)):
            counts[label + "_players"] += len(views)
            counts[label + "_consensus"] += sum(len(states) == 1 for states in views.values())
        if self.active:
            unanimous = {p: next(iter(states)) for p, states in self.active.items() if len(states) == 1}
            compare(counts, "owner", timeline, self.owner_time, unanimous, self.rotated, SHIFT_MS)
        for player, truth in self.base.items():
            other = self.rotated.get(player)
            agrees = self.active.get(player) == {truth}
            rotated = self.active.get(other) == {truth}
            counts["base_owner_checked"] += 1
            counts["base_owner_agree"] += agrees
            counts["base_owner_rotated"] += rotated
            counts["base_absent_agree"] += self.absent.get(player) == {truth}
            if truth != (False, 4):
                counts["nondefault_checked"] += 1
                counts["nondefault_agree"] += agrees
                counts["nondefault_rotated"] += rotated


def _tally(counts, row, changes):
    counts["parents"] += 1
    counts["bits"] += row["bit_count"]
    counts["changes"] += len(changes)
    counts["parent_" + str(row["handle"])] += 1
    for edit in changes:
        counts["subjects"] += edit["player"] is not None
        counts["afk_writes"] += edit["afk"] is not None
        counts["afk_true"] += edit["afk"] is True
        if edit["status"] is not None:
            counts["status_" + str(edit["status"])] += 1
        counts["leaves"] += sum(edit[k] is not None for k in ("player", "afk", "status"))


class History:
    """Keep one replay's main history and isolate every checkpoint population."""
    def __init__(self, teams):
        self.teams = teams
        self.tracks = defaultdict(Track)
        self.timeline = Timeline()
        self.origins = {}
        self.player_owners = []
        self.flags = {"base": [], "owner": []}
        self.first_full_ms = None

    def _owner(self, scope, counts, slots, controller, prior):
        members = {p for p, _, _ in slots if p in scope.players}
        sides = {self.teams[p] for p in members}
        if len(sides) != 1:
            raise WireError("connection_team")
        counts["owner_complete"] += len(members) == sum(t in sides for t in self.teams.values())
        if not controller:
            return "without_owner" if controller is None else "null_owner"
        viewer = scope.controllers.get(controller)
        if viewer not in members:
            raise WireError("connection_viewer")
        counts["owner_prior"] += prior.get(viewer) == controller
        return "with_owner"

    def read(self, scope, rows):
        """Read selected (physical ordinal, field) rows from one population."""
        if self.teams.keys() != scope.players.keys():
            raise WireError("connection_teams")
        saved = scope.index is not None
        tracks = defaultdict(Track) if saved else self.tracks
        views = Views(scope.players)
        counts = counters(saved)
        counts.update(scopes=1, players=len(scope.players), observers=int(scope.observer is not None))
        owners, prior, pending = {}, {}, []
        sources = defaultdict(dict)
        for ordinal, field in rows:
            group, name = field["group_path"], field["field_name"]
            actor, time_ms = field["actor_net_guid"], field["time_ms"]
            if name == "Owner" and group in (OWNER, *PLAYER_STATE_GROUPS):
                target = owners if group == OWNER else prior
                target[actor] = scope.reference(field)
                if group in PLAYER_STATE_GROUPS and not saved:
                    self.player_owners.append({
                        "physical_row_ordinal": ordinal, "time_ms": time_ms, "packet_id": field["packet_id"],
                        "player_state_net_guid": actor, "controller_net_guid": prior[actor],
                        "bit_count": field["bit_count"], "raw_bits_hex": field["raw_bits"].hex(),
                    })
                if group == OWNER and not saved:
                    controller = owners[actor]
                    existing = tracks.get((group, actor))
                    if controller:
                        viewer = scope.controllers.get(controller)
                        if viewer not in scope.players or (existing and viewer not in _roster(existing.at(time_ms))):
                            raise WireError("connection_owner_change")
                    self.timeline.owner(time_ms, ordinal, actor, controller)
            if name and name.startswith(ARRAY + "["):
                pending.append((ordinal, field))
                continue
            if (name != ARRAY and field["compatible_checksum"] != MEMBERS[0][1]
                    and field["handle"] != scope.routes.get(group) and not (name and name.startswith(ARRAY))):
                continue
            capacity, changes = scope.decode(field)
            counts["expanded"] += connection_children.verify(ordinal, field, pending)
            pending.clear()
            _tally(counts, field, changes)
            if group == OBSERVER:
                counts["unbound"] += len(changes)
                continue
            key = (group, actor)
            if saved and key in tracks:
                raise WireError("connection_repeated_snapshot")
            slots, replaced = tracks[key].write(time_ms, capacity, changes)
            counts["replacements"] += replaced
            kind = "base" if group in (BASE, JANUS) else "owner"
            counts[kind + "_parents"] += 1
            role = None
            if kind == "owner":
                role = self._owner(scope, counts, slots, owners.get(actor), prior)
                counts[role] += 1
                if not saved:
                    self.timeline.array(time_ms, ordinal, actor, slots)
                    # A parent may have changed just one member of one
                    # slot. Keep the last explicit origin for each leaf.
                    written = sources[actor]
                    for edit in changes:
                        for member in ("player", "afk", "status"):
                            if edit[member] is not None:
                                written[edit["index"], member] = ordinal
                    self.origins[ordinal] = tuple(
                        (written[i, "player"], written[i, "afk"], written[i, "status"])
                        for i in range(capacity))
            elif not saved and self.first_full_ms is None and scope.players.keys() <= set(_roster(slots)):
                self.first_full_ms = time_ms
                counts["replaced_at_first_full"] += replaced
            if saved:
                aligned = _snapshot(counts, self.tracks[key], kind, time_ms, slots)
                views.add(kind, role, slots, scope.players, time_ms)
                if kind == "base":
                    baseline = {p: (f, s) for p, f, s in aligned}
                    misses = {p for p, f, s in slots if baseline.get(p) != (f, s)}
                    expected = {p: (f, s) for p, f, s in slots if p in scope.players}
                    compare(counts, "base", self.timeline, time_ms, expected, views.rotated, SHIFT_MS, misses)
            elif kind == "base" or role == "with_owner":
                for edit in changes:
                    if edit["afk"] is True:
                        self.flags[kind].append((time_ms, slots[edit["index"]][0]))
        if pending:
            raise WireError("connection_orphan")
        if saved:
            views.count(counts, self.timeline)
        return counts

    def member_origins(self, votes):
        """Resolve the three explicit parent writes for each folded observation."""
        for vote in votes:
            origins = self.origins[vote["array_row_ordinal"]][vote["index"]]
            vote["subject_row_ordinal"], vote["afk_row_ordinal"], vote["status_row_ordinal"] = origins
