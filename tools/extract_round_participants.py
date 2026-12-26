"""Read RoundParticipantsInfos writes and check the independent round-start payloads.

PenalizedPlayers is the literal replicated list. No reason for a penalty,
presence in the server or participation in a particular fight is inferred.
Checkpoints corroborate main writes and never extend the main history.
"""
from __future__ import annotations

from collections import Counter
from contextlib import closing

import pyarrow as pa
import pyarrow.compute as pc

from ability_bindings import Rounds, event_rows
from atomic_io import load_manifest, ndjson_files, report_hashes, run_report_cli, staged_output, write_line
from domain_report import CHECKPOINTS, closed_counts, source_files
from extract_section_observations import CP_FIELDS, FIELDS
from inventory_slots import reference
from movement_evidence import Actors, checkpoint_registries
from player_identity import manifest_subjects
from replication_schema import main_declarations, read_declarations, snapshot_index
from team_state import GAME
from wire_bits import (InputError, WireError, check_typed_column, iter_selected, parse_array,
                       require_field_clock, require_u32_keys, text_mask)

INPUTS = ("manifest.json", "fields.parquet", "actors.parquet", "events.parquet")
COUNTS = ("updates", "round_events", "round_numbers", "missing_round_numbers", "penalty_lists",
          "penalty_references", "snapshots", "snapshot_round_numbers", "snapshot_references",
          "snapshot_before_main", "rejected")
PARENT = "RoundParticipantsInfos", 200612341
MEMBERS = (PARENT, ("RoundNumber", 2135048269), ("PenalizedPlayers", 2079537864),
           ("PenalizedPlayers", 955739231))
HANDLES = {
    "++Ares-Core+release-" + branch: h for h, branches in (
        (127, "11.06"), (128, "11.07 11.08 11.09 11.10 11.11 12.00 12.01 12.02 12.03 12.04 12.05"),
        (131, "12.06 12.07 12.08 13.00 13.01"), (134, "12.09 12.10 12.11"), (119, "13.02"),
        (120, "13.04"), (124, "13.05 13.06"), (105, "13.08"), (112, "13.09 13.10 13.11 china-13.11"),
    ) for branch in branches.split()
}


def selection(build):
    """Keep malformed candidates identified by just one of name, checksum or slot."""
    h = HANDLES.get(build)
    games = pa.array(GAME)

    def mask(batch):
        found = pc.or_kleene(text_mask(batch, "field_name", pc.equal, PARENT[0]),
                             pc.equal(batch["compatible_checksum"], PARENT[1]))
        if h is None:
            return found
        slot = pc.and_(text_mask(batch, "group_path", pc.is_in, games), pc.equal(batch["handle"], h))
        return pc.or_kleene(found, slot)

    return mask


def _array(raw, width, allowed):
    try:
        return parse_array(raw, width, allowed, canonical=True)
    except InputError as exc:
        raise WireError("array_window") from exc


def _players(raw, width, handle, states):
    size, entries, leaves = _array(raw, width, {handle})
    if size != entries or entries != len(leaves):
        raise WireError("incomplete_penalties")
    players = [None] * size
    for index, _, bits, data in leaves:
        state = reference(data, bits)
        if not state or state & 1 or state not in states:
            raise WireError("penalty_reference")
        players[index] = state
    if len(set(players)) != size:
        raise WireError("repeated_player")
    return players


class Participants:
    """One stream of sparse writes followed by any independent snapshots."""

    def __init__(self, manifest, starts, declared, actors):
        self.handle = HANDLES.get(manifest["replay_build"])
        self.states = set(manifest_subjects(manifest))
        self.starts, self.declared, self.actors = starts, declared, actors
        self.counts = Counter(round_events=len(starts))
        self.reasons = Counter()
        self.rounds = {}
        self.game = None

    def _decode(self, row, scope):
        actor, group, h = row["actor_net_guid"], row["group_path"], self.handle
        if (h is None or group not in GAME or row["handle"] != h or row["object_net_guid"] is not None
                or (row["field_name"], row["compatible_checksum"]) != PARENT):
            raise WireError("parent")
        population = self.actors.get(scope)
        opened = population.at(actor, row) if population else None
        if (not opened or actor & 1 or (self.game is not None and actor != self.game)
                or opened["class_path"] != group or opened["channel_index"] != row["channel_index"]):
            raise WireError("game_actor")
        check_typed_column(row, None, "typed_parent")
        declared = self.declared.get(scope, {}).get(group, {})

        def check(offset):
            if declared.get(h + offset) != MEMBERS[offset]:
                raise WireError("declaration")

        check(0)
        size, total, leaves = _array(row["raw_bits"], row["bit_count"], {h + 1, h + 2})
        if not total or size > len(self.starts) or scope is not None and size != total:
            raise WireError("round_array")
        changes = {}
        for n, handle, width, raw in leaves:
            change = changes.setdefault(n, {"round": n, "event_row_ordinal": self.starts[n]["event_row_ordinal"],
                                            "round_number_written": False, "penalized_players": None})
            check(handle - h)
            if handle == h + 1:
                if width != 32 or int.from_bytes(raw, "little", signed=True) != n:
                    raise WireError("round_number")
                change["round_number_written"] = True
            else:
                check(3)
                change["penalized_players"] = _players(raw, width, h + 3, self.states)
        if len(changes) != total:
            raise WireError("empty_member")
        for n, item in changes.items():
            start = self.starts[n]["time_ms"]
            prior = self.rounds.get(n)
            if scope is not None:
                if not item["round_number_written"] or prior is None or start > row["time_ms"] + 1:
                    raise WireError("snapshot_round")
                for state in item["penalized_players"] or ():
                    if state not in prior:
                        raise WireError("snapshot_penalty")
            elif item["round_number_written"]:
                if prior is not None or abs(start - row["time_ms"]) > 1:
                    raise WireError("round_event")
            elif prior is None or start > row["time_ms"] + 1:
                raise WireError("no_round_number")
        return size, list(changes.values())

    def observe(self, ordinal, row, *, snapshot=False):
        require_field_clock(ordinal, row)
        require_u32_keys(ordinal, row, "fields", "actor_net_guid", "channel_index", "handle", "compatible_checksum")
        if snapshot:
            require_u32_keys(ordinal, row, "checkpoint_fields", "checkpoint_index")
        scope = row["checkpoint_index"] if snapshot else None
        record = {"physical_row_ordinal": ordinal, "checkpoint_index": scope, "time_ms": row["time_ms"],
                  "packet_id": row["packet_id"], "actor_net_guid": row["actor_net_guid"],
                  "capacity": None, "changes": None}
        counts = self.counts
        counts["updates"] += 1
        counts["snapshots"] += snapshot
        try:
            size, changes = self._decode(row, scope)
        except WireError as exc:
            self.reasons[str(exc)] += 1
            counts["rejected"] += 1
            return dict(record, status=str(exc))
        # Commit only after the entire parent and all its child lists passed.
        for item in changes:
            players = item["penalized_players"]
            if snapshot:
                counts["snapshot_round_numbers"] += 1
                counts["snapshot_references"] += len(players or ())
                # A checkpoint can contain a list before the main channel
                # transmits it. Compare identities, keeping the clocks separate.
                counts["snapshot_before_main"] += sum(
                    self.rounds[item["round"]][state] > row["time_ms"] for state in players or ())
                continue
            self.game = row["actor_net_guid"]
            seen = self.rounds.setdefault(item["round"], {})
            counts["round_numbers"] += item["round_number_written"]
            counts["penalty_lists"] += players is not None
            for state in players or ():
                seen.setdefault(state, row["time_ms"])
                counts["penalty_references"] += 1
        return dict(record, status="decoded", capacity=size, changes=changes)

    def finish(self):
        if missing := len(self.starts) - len(self.rounds):
            self.counts["missing_round_numbers"] = missing
            self.counts["rejected"] += missing
            self.reasons["missing_round_number"] += missing
        return closed_counts(self.counts, COUNTS)


def write(export, stage, saved):
    manifest = load_manifest(export)
    build, starts = manifest["replay_build"], Rounds(event_rows(export)).starts
    actors = {None: Actors.read(export)}
    labels = {}
    if saved:
        scopes = read_declarations(export, manifest, GAME, labels=labels)
        declared = {i: scope.members for i, scope in scopes.items()}
        _, snapshots = checkpoint_registries(export, set(declared) - {None}, labels=labels)
        actors.update(snapshots)
    else:
        declared = {None: main_declarations(manifest, paths=GAME)}
    data = Participants(manifest, starts, declared, actors)
    probe = ["field_name", "compatible_checksum", "group_path", "handle"]
    with ndjson_files(stage, ("updates",)) as files:
        for snapshot in ((False, True) if saved else (False,)):
            name, columns = ("checkpoint_fields", CP_FIELDS) if snapshot else ("fields", FIELDS)
            rows = iter_selected(export / f"{name}.parquet", columns, selection(build),
                                 probe_columns=probe, require_columns=True)
            with closing(rows):
                for i, row in rows:
                    if snapshot:
                        snapshot_index(row, labels)
                    write_line(files["updates"], data.observe(i, row, snapshot=snapshot))
    return {"schema_version": 1, "replay_build": build, "with_checkpoints": saved,
            "counts": data.finish(), "rejection_reasons": data.reasons,
            **report_hashes(stage, source_files(__file__))}


def extract(export, out, *, with_checkpoints=False):
    inputs = INPUTS + (CHECKPOINTS if with_checkpoints else ())
    return staged_output(export, out, inputs, lambda stage: write(export, stage, with_checkpoints),
                         prefix=".participants-")


def main(argv=None):
    return run_report_cli(__doc__, extract, "round participants", argv, checkpoints=True)


if __name__ == "__main__":
    raise SystemExit(main())
