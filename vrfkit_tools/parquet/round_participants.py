"""Verify full player lists inside sparse round updates and independent checkpoints."""
from __future__ import annotations

from collections import Counter

from ..wire import InputError, WireError, parse_array, require_u32_keys
from .export_scan import release_builds
from .inventory_slots import reference
from .player_identity import GAME, manifest_subjects
from .reader import group_slots
from .table_delta import check_delta, delta_value

MEMBERS = (("RoundParticipantsInfos", 200612341), ("RoundNumber", 2135048269),
           ("PenalizedPlayers", 2079537864), ("PenalizedPlayers", 955739231))
PARENT = MEMBERS[0]
HANDLES = {release: slot for slot, versions in (
    (127, "11.06"), (128, "11.07 11.08 11.09 11.10 11.11 12.00 12.01 12.02 12.03 12.04 12.05"),
    (131, "12.06 12.07 12.08 13.00 13.01"), (134, "12.09 12.10 12.11"), (119, "13.02"),
    (120, "13.04"), (124, "13.05 13.06"), (105, "13.08"), (112, "13.09 13.10 13.11 china-13.11"))
    for release in release_builds(versions)}
METRICS = ("updates", "round_events", "round_numbers", "missing_round_numbers", "penalty_lists",
           "penalty_references", "snapshots", "snapshot_round_numbers", "snapshot_references",
           "snapshot_before_main", "rejected")


def selection(build):
    import pyarrow.compute as pc
    from .reader import match_labels

    slot = HANDLES.get(build)
    name = match_labels("field_name", [PARENT[0]])
    by_slot = group_slots(GAME, [slot]) if slot is not None else None

    def mask(batch):
        by_parent = pc.or_kleene(name(batch), pc.equal(batch["compatible_checksum"], PARENT[1]))
        return pc.or_kleene(by_parent, by_slot(batch)) if by_slot else by_parent

    return mask


def _read(data, width, slots):
    try:
        return parse_array(data, width, slots, canonical=True)
    except InputError as exc:
        raise WireError("array_window") from exc


def _players(leaf, slot, population):
    delta = _read(leaf.payload, leaf.width, {slot})
    size, count, edits = delta
    if not size == count == len(edits):
        raise WireError("incomplete_penalties")
    result = [None] * size
    for entry in edits:
        player = reference(entry.payload, entry.width)
        if not player or player & 1 or player not in population:
            raise WireError("penalty_reference")
        result[entry.index] = player
    if len(set(result)) < size:
        raise WireError("repeated_player")
    return result, delta


class Participants:
    """Only a fully checked parent may add a main-stream round or penalty."""

    def __init__(self, manifest, starts, declared, actors):
        self.handle = HANDLES.get(manifest["replay_build"])
        self.starts = starts
        self.states = set(manifest_subjects(manifest))
        self.declared, self.actors = declared, actors
        self.rounds, self.game = {}, None
        self.reasons = Counter()
        self.counts = Counter(dict.fromkeys(METRICS, 0))
        self.counts["round_events"] = len(starts)

    def candidate(self, row):
        return (row["field_name"] == PARENT[0] or row["compatible_checksum"] == PARENT[1]
                or row["group_path"] in GAME and row["handle"] == self.handle)

    def _validate(self, item, now, saved):
        n = item["round"]
        time = self.starts[n]["time_ms"]
        known = self.rounds.get(n)
        written = item["round_number_written"]
        if saved:
            if not written or known is None or time > now + 1:
                raise WireError("snapshot_round")
            if any(p not in known for p in item["penalized_players"] or ()):
                raise WireError("snapshot_penalty")
        elif written:
            if known is not None or abs(now - time) > 1:
                raise WireError("round_event")
        elif known is None or time > now + 1:
            raise WireError("no_round_number")

    def _decode(self, row, scope):
        group, slot, actor = row["group_path"], self.handle, row["actor_net_guid"]
        if (slot is None or group not in GAME or row["handle"] != slot or row["object_net_guid"] is not None
                or (row["field_name"], row["compatible_checksum"]) != PARENT):
            raise WireError("parent")
        actors = self.actors.get(scope)
        witness = actors and actors.at(actor, row)
        if (not witness or actor & 1 or self.game not in (None, actor) or witness["class_path"] != group
                or witness["channel_index"] != row["channel_index"]):
            raise WireError("game_actor")
        schema = self.declared.get(scope, {}).get(group, {})

        def check(index):
            if schema.get(slot + index) != MEMBERS[index]:
                raise WireError("declaration")

        check(0)
        delta = _read(row["raw_bits"], row["bit_count"], {slot + 1, slot + 2})
        size, count, leaves = delta
        if not count or size > len(self.starts) or scope is not None and count != size:
            raise WireError("round_array")
        edits, penalties = {}, {}
        for leaf in leaves:
            n = leaf.index
            change = edits.setdefault(n, dict(round=n, event_row_ordinal=self.starts[n]["event_row_ordinal"],
                                              round_number_written=False, penalized_players=None))
            check(leaf.handle - slot)
            if leaf.handle == slot + 1:
                if leaf.width != 32 or int.from_bytes(leaf.payload, "little", signed=True) != n:
                    raise WireError("round_number")
                change["round_number_written"] = True
            else:
                check(3)
                change["penalized_players"], penalties[n] = _players(leaf, slot + 3, self.states)
        if len(edits) != count:
            raise WireError("empty_member")

        def member(leaf):
            if leaf.handle == slot + 1:
                return MEMBERS[1][0], leaf.index
            players = edits[leaf.index]["penalized_players"]
            return MEMBERS[2][0], delta_value(penalties[leaf.index], lambda part: (MEMBERS[3][0], players[part.index]))

        check_delta(row, delta, member, "typed_parent")
        for item in edits.values():
            self._validate(item, row["time_ms"], scope is not None)
        return size, list(edits.values())

    def observe(self, i, row, *, snapshot=False):
        require_u32_keys(i, row, "fields", "time_ms", "packet_id", "actor_net_guid", "channel_index",
                         "handle", "compatible_checksum")
        if snapshot:
            require_u32_keys(i, row, "checkpoint_fields", "checkpoint_index")
        scope = row["checkpoint_index"] if snapshot else None
        record = dict(physical_row_ordinal=i, checkpoint_index=scope, time_ms=row["time_ms"], packet_id=row["packet_id"],
                      actor_net_guid=row["actor_net_guid"], capacity=None, changes=None)
        totals = self.counts
        totals["updates"] += 1
        totals["snapshots"] += snapshot
        try:
            size, changes = self._decode(row, scope)
        except WireError as error:
            totals["rejected"] += 1
            self.reasons[str(error)] += 1
            return dict(record, status=str(error))
        for change in changes:
            members = change["penalized_players"]
            n = change["round"]
            if snapshot:
                totals["snapshot_round_numbers"] += 1
                totals["snapshot_references"] += len(members or ())
                totals["snapshot_before_main"] += sum(self.rounds[n][k] > row["time_ms"] for k in members or ())
            else:
                self.game = row["actor_net_guid"]
                history = self.rounds.setdefault(n, {})
                totals["round_numbers"] += change["round_number_written"]
                totals["penalty_lists"] += members is not None
                for player in members or ():
                    history.setdefault(player, row["time_ms"])
                    totals["penalty_references"] += 1
        return dict(record, status="decoded", capacity=size, changes=changes)

    def finish(self):
        missing = len(self.starts) - len(self.rounds)
        if missing:
            self.reasons["missing_round_number"] = missing
        self.counts["missing_round_numbers"] = missing
        self.counts["rejected"] = self.reasons.total()
        return dict(self.counts)
