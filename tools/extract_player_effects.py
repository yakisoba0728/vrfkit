#!/usr/bin/env python3
"""Extract blind updates and continuous-effect observations by target identity.

The player-body distinction: only a SpawnedCharacter value proves a player
target (player_identity.py). Every
observation is kept, blinds on non-player actors included. These are
replicated updates and RPC observations, not hit counts, cast attribution or
effect intervals; checkpoint snapshots are excluded. blind_coverage_counts
checks each ActiveBlinds parent against its emitted children. Re-export if
missing_or_partial is nonzero. Unknown means the evidence was insufficient.
"""

from __future__ import annotations

import json
import sys
from collections import Counter
from contextlib import closing
from functools import lru_cache
from operator import itemgetter
from pathlib import Path

import pyarrow as pa
import pyarrow.compute as pc
import pyarrow.parquet as pq

from atomic_io import load_manifest, run_json_cli
from player_identity import FINAL_PROVENANCE, load_player_bodies
import validate_ability_array_evidence as arrays
from wire_bits import iter_selected, load_net_guids, text_mask


BLIND_GROUP, BLIND_PARENT, BLIND_CHECKSUM = arrays.BLINDS
EFFECT_GROUP = "/Script/ShooterGame.EffectManagerComponent_ClassNetCache"
RPC_KINDS = {
    "MulticastPlayContinuousEffect": "continuous_start",
    "MulticastStopContinuousEffect": "continuous_stop",
}
CONTEXT = ["time_ms", "packet_id", "channel_index", "actor_net_guid",
           "object_net_guid", "group_path"]
COLUMNS = [*CONTEXT, "field_name", "value_i64", "value_f64", "value_bool", "value_str"]
EVIDENCE_COLUMNS = ["handle", "compatible_checksum", "bit_count", "raw_bits"]


def blind_coverage(parent: dict, children: list[dict]) -> str:
    """Classify one delta without inferring missing records or their targets."""
    if (parent.get("compatible_checksum") != BLIND_CHECKSUM
            or parent.get("handle") != 2 or parent.get("bit_count") is None
            or parent.get("raw_bits") is None):
        return "unknown"
    try:
        _, _, expected = arrays.inspect(parent, arrays.ROUTES[arrays.BLINDS])
    except ValueError:
        return "unknown"
    if len(expected) != len(children):
        return "missing_or_partial"
    if not expected:
        return "empty_delta"
    if any(child["raw_bits"] is None or child["bit_count"] is None
           or child["handle"] is None for child in children):
        return "unknown"
    try:
        arrays.compare_children(parent, expected, children)
    except ValueError:
        return "missing_or_partial"
    return "verified"


def build(export_dir: Path, *, array=list) -> dict:
    manifest = load_manifest(export_dir)
    bodies = load_player_bodies(export_dir, manifest)
    players = bodies.subjects
    conflicts = bodies.conflicts
    paths = load_net_guids(export_dir, "path")
    path = export_dir / "fields.parquet"
    # Older exports may have only the typed columns.
    with pq.ParquetFile(path, pre_buffer=False) as source:
        available = source.schema_arrow.names
    columns = COLUMNS + EVIDENCE_COLUMNS if set(EVIDENCE_COLUMNS) <= set(available) else COLUMNS
    # The continuous-effect rows only need a dict per invocation. Blinds
    # still need each complete row for wire evidence and coverage checks.
    groups = pa.array([BLIND_GROUP, EFFECT_GROUP])

    def selected(batch):
        return text_mask(batch, "group_path", pc.is_in, groups)

    fields = iter_selected(path, columns, selected, batch_size=16384, as_tuple=True)
    context_of = itemgetter(*CONTEXT)

    @lru_cache(maxsize=256)
    def effect(name):
        source, separator, member = name.partition(".")
        return RPC_KINDS.get(source) if separator else None, source, member

    records = array()
    pending = pending_key = None
    tally = Counter()
    coverage = dict.fromkeys(("verified", "empty_delta", "missing_or_partial", "unknown"), 0)
    children = []

    def finish() -> None:
        nonlocal pending, pending_key
        if pending is None:
            return
        record = pending
        pending = pending_key = None
        actor = record["actor_net_guid"]
        record["target_identity"] = ("player_body" if actor in players else
                                     "conflicting_manifest_identity" if actor in conflicts
                                     else "unconfirmed_actor")
        record["target_subject"] = players.get(actor)
        record["identity_provenance"] = bodies.provenance.get(actor)
        container = record["values"].get("EffectContainer")
        record["effect_container_path"] = paths.get(container)
        record["observation_index"] = len(records)
        records.append(record)
        tally[record["kind"]] += 1
        if actor in players:
            tally["player_" + record["kind"]] += 1
            if bodies.provenance[actor] != FINAL_PROVENANCE:
                tally["player_body_via_non_final_spawned_character"] += 1
        else:
            tally["unconfirmed_target_observations"] += 1

    # Keep wire order. Repeated parameter names delimit consecutive invocations
    # in one packet; a parent ActiveBlinds row ends its already-emitted leaves.
    with closing(fields):
        for _, values in fields:
            context = values[:len(CONTEXT)]
            group, name = context[-1], values[len(CONTEXT)] or ""
            blind_child = group == BLIND_GROUP and name.startswith("ActiveBlinds[") and "]." in name
            # Orphan rows remain observations for their original target. Never
            # borrow them to satisfy a parent in another packet or on another actor.
            if children and (context_of(children[0]) != context
                             or (name != BLIND_PARENT and not blind_child)):
                tally["blind_orphan_child_rows"] += len(children)
                children.clear()
            if group == BLIND_GROUP:
                row = dict(zip(columns, values, strict=True))
                if not blind_child:
                    finish()
                    if name == BLIND_PARENT:
                        tally["blind_parent_rows"] += 1
                        coverage[blind_coverage(row, children)] += 1
                        children.clear()
                    continue
                children.append(row)
                prefix, member = name.split("].", 1)
                kind, source = "blind_update", prefix + "]"
            else:
                kind, source, member = effect(name)
                if kind is None:
                    finish()
                    tally["other_effect_rows"] += 1
                    continue
            key = (context, kind, source)
            if pending is not None and (pending_key != key or member in pending["values"]):
                if pending_key == key:
                    tally["same_packet_parameter_restarts"] += 1
                finish()
            if pending is None:
                pending_key = key
                pending = dict(zip(CONTEXT, context, strict=True))
                pending.update(kind=kind, source=source, values={}, untyped_members=[])
            typed = [v for v in values[len(CONTEXT) + 1:len(COLUMNS)] if v is not None]
            if len(typed) > 1:
                raise ValueError(f"multiple typed values for {name}")
            pending["values"][member] = typed[0] if typed else None
            if not typed:
                pending["untyped_members"].append(member)
                tally["untyped_members"] += 1
    finish()
    tally["blind_orphan_child_rows"] += len(children)
    counters = ["blind_update", "continuous_start", "continuous_stop",
                "player_blind_update", "player_continuous_start", "player_continuous_stop",
                "player_body_via_non_final_spawned_character",
                "unconfirmed_target_observations", "blind_parent_rows", "other_effect_rows",
                "same_packet_parameter_restarts", "untyped_members", "blind_orphan_child_rows"]
    return {
        "schema_version": 1,
        "source": str(export_dir.resolve()),
        "semantics": "main-stream observations, not unique hits or inferred intervals",
        "records": records,
        "totals": {**{key: tally[key] for key in counters},
                   "blind_coverage": ("children_observed" if tally["blind_update"] else
                                      "parents_without_children" if tally["blind_parent_rows"] else
                                      "no_rows"),
                   "blind_coverage_counts": coverage,
                   "conflicting_manifest_character_guids": len(conflicts),
                   "player_identity": bodies.counts},
    }


def main(argv: list[str] | None = None) -> int:
    def summary(doc, out):
        totals = doc["totals"]
        if totals["blind_coverage_counts"]["missing_or_partial"] or totals["blind_orphan_child_rows"]:
            print("WARNING: incomplete or inconsistent ActiveBlinds evidence. "
                  "Re-export before interpreting blind counts.", file=sys.stderr)
        return [json.dumps(totals, sort_keys=True)]

    return run_json_cli(__doc__, build, summary,
                        argv, sources=[Path(__file__)], spool_arrays=True,
                        indent=2, allow_nan=False)


if __name__ == "__main__":
    raise SystemExit(main())
