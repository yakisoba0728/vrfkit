#!/usr/bin/env python3
"""Extract blind updates and continuous-effect observations by target identity.

The player-body distinction: only a SpawnedCharacter value proves a player
target (player_identity.py). Every
observation is kept, blinds on non-player actors included. These are
replicated updates and RPC observations, not hit counts, cast attribution or
effect intervals; checkpoint snapshots are excluded. blind_coverage_counts
checks each ActiveBlinds parent against its emitted children. On 11.06-12.09
use extract_blinds.py for the raw arrays. On supported builds re-export if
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
from export_scan import is_u32
from player_identity import FINAL_PROVENANCE, load_player_bodies
import validate_ability_array_evidence as arrays
from wire_bits import (indexed_member, iter_selected, load_net_guids, optional_scalar,
                       require_text_columns, text_mask)


BLIND_GROUP, BLIND_PARENT, BLIND_CHECKSUM = arrays.BLINDS
# These declared branches carry raw parents, but the measured Rust route
# does not expand them. Other builds must still pass the actual row checks.
PARENT_ONLY_BUILDS = frozenset(f"++Ares-Core+release-{v}" for v in (
    "11.06", "11.07", "11.08", "11.09", "11.10", "11.11", "12.00", "12.01",
    "12.02", "12.03", "12.04", "12.05", "12.06", "12.07", "12.08", "12.09"))
EFFECT_GROUP = "/Script/ShooterGame.EffectManagerComponent_ClassNetCache"
RPC_KINDS = {
    "MulticastPlayContinuousEffect": "continuous_start",
    "MulticastStopContinuousEffect": "continuous_stop",
}
CONTEXT = ["time_ms", "packet_id", "channel_index", "actor_net_guid",
           "object_net_guid", "group_path"]
COLUMNS = [*CONTEXT, "field_name", "value_i64", "value_f64", "value_bool", "value_str"]
EVIDENCE_COLUMNS = ["handle", "compatible_checksum", "bit_count", "raw_bits"]
#: Totals printed with their zeros, in published order.
COUNTERS = ("blind_update", "continuous_start", "continuous_stop",
            "player_blind_update", "player_continuous_start", "player_continuous_stop",
            "player_body_via_non_final_spawned_character",
            "unconfirmed_target_observations", "blind_parent_rows", "other_effect_rows",
            "same_packet_parameter_restarts", "untyped_members", "blind_orphan_child_rows")
_CONTEXT_OF = itemgetter(*CONTEXT)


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


@lru_cache(maxsize=256)
def _effect_name(name: str) -> tuple:
    """(kind or None, invocation, member) of an effect RPC field name."""
    source, separator, member = name.partition(".")
    return RPC_KINDS.get(source) if separator else None, source, member


class _Observations:
    """Assemble invocation records from rows in wire order, judging each
    ActiveBlinds parent against the children that preceded it."""

    def __init__(self, records, columns: list, bodies, paths: dict, *, parent_only=False):
        self.records = records
        self.tally = Counter()
        self.parent_only = parent_only
        self.coverage = dict.fromkeys(("verified", "empty_delta", "missing_or_partial", "unknown",
                                       "unsupported_build"), 0)
        self._columns, self._bodies, self._paths = columns, bodies, paths
        self._pending = self._pending_key = None
        self._children = []

    def add(self, values: tuple) -> None:
        # Repeated parameter names delimit consecutive invocations in one
        # packet; a parent ActiveBlinds row ends its already-emitted leaves.
        context = values[:len(CONTEXT)]
        group, name = context[-1], values[len(CONTEXT)] or ""
        if not all(map(is_u32, context[:4])) or (context[4] is not None and not is_u32(context[4])):
            raise ValueError("invalid effect coordinates")
        blind_child = group == BLIND_GROUP and name.startswith("ActiveBlinds[")
        # Orphan rows remain observations for their original target. Never
        # borrow them to satisfy a parent in another packet or on another actor.
        if self._children and (_CONTEXT_OF(self._children[0]) != context
                               or (name != BLIND_PARENT and not blind_child)):
            self.tally["blind_orphan_child_rows"] += len(self._children)
            self._children.clear()
        if group == BLIND_GROUP:
            row = dict(zip(self._columns, values, strict=True))
            if not blind_child:
                self._finish()
                if name == BLIND_PARENT:
                    self.tally["blind_parent_rows"] += 1
                    status = "unsupported_build" if self.parent_only else blind_coverage(row, self._children)
                    self.coverage[status] += 1
                    self._children.clear()
                return
            self._children.append(row)
            index, member = indexed_member(name, BLIND_PARENT)
            kind, source = "blind_update", f"{BLIND_PARENT}[{index}]"
        else:
            kind, source, member = _effect_name(name)
            if kind is None:
                self._finish()
                self.tally["other_effect_rows"] += 1
                return
        key = (context, kind, source)
        if self._pending is not None and (self._pending_key != key or member in self._pending["values"]):
            if self._pending_key == key:
                self.tally["same_packet_parameter_restarts"] += 1
            self._finish()
        if self._pending is None:
            self._pending_key = key
            self._pending = dict(zip(CONTEXT, context, strict=True))
            self._pending.update(kind=kind, source=source, values={}, untyped_members=[])
        typed = [v for v in values[len(CONTEXT) + 1:len(COLUMNS)] if v is not None]
        if len(typed) > 1:
            raise ValueError(f"multiple typed values for {values[len(CONTEXT)]}")
        if member == "EffectContainer":
            row = dict(zip(self._columns, values, strict=True))
            row.setdefault("raw_bits", None)
            row.setdefault("bit_count", None)
            optional_scalar(row, "ref")
        self._pending["values"][member] = typed[0] if typed else None
        if not typed:
            self._pending["untyped_members"].append(member)
            self.tally["untyped_members"] += 1

    def _finish(self) -> None:
        record, self._pending = self._pending, None
        if record is None:
            return
        players, provenance = self._bodies.subjects, self._bodies.provenance
        actor = record["actor_net_guid"]
        record["target_identity"] = ("player_body" if actor in players else
                                     "conflicting_manifest_identity" if actor in self._bodies.conflicts
                                     else "unconfirmed_actor")
        record["target_subject"] = players.get(actor)
        record["identity_provenance"] = provenance.get(actor)
        record["effect_container_path"] = self._paths.get(record["values"].get("EffectContainer"))
        record["observation_index"] = len(self.records)
        self.records.append(record)
        self.tally[record["kind"]] += 1
        if actor in players:
            self.tally["player_" + record["kind"]] += 1
            if provenance[actor] != FINAL_PROVENANCE:
                self.tally["player_body_via_non_final_spawned_character"] += 1
        else:
            self.tally["unconfirmed_target_observations"] += 1

    def close(self) -> None:
        """Publish the pending invocation and count the children left over."""
        self._finish()
        self.tally["blind_orphan_child_rows"] += len(self._children)


def _totals(found: _Observations, bodies) -> dict:
    tally = found.tally
    return {**{key: tally[key] for key in COUNTERS},
            "blind_coverage": ("unsupported_build" if found.parent_only else
                               "children_observed" if tally["blind_update"] else
                               "parents_without_children" if tally["blind_parent_rows"] else
                               "no_rows"),
            "blind_coverage_counts": found.coverage,
            "conflicting_manifest_character_guids": len(bodies.conflicts),
            "player_identity": bodies.counts}


def build(export_dir: Path, *, array=list) -> dict:
    manifest = load_manifest(export_dir)
    bodies = load_player_bodies(export_dir, manifest)
    paths = load_net_guids(export_dir, "path")
    path = export_dir / "fields.parquet"
    # Older exports may have only the typed columns.
    with pq.ParquetFile(path, pre_buffer=False) as source:
        require_text_columns(source.schema_arrow, "field_name", "group_path")
        available = source.schema_arrow.names
    columns = COLUMNS + EVIDENCE_COLUMNS if set(EVIDENCE_COLUMNS) <= set(available) else COLUMNS
    # The continuous-effect rows only need a dict per invocation. Blinds
    # still need each complete row for wire evidence and coverage checks.
    groups = pa.array([BLIND_GROUP, EFFECT_GROUP])

    def selected(batch):
        return text_mask(batch, "group_path", pc.is_in, groups)

    found = _Observations(array(), columns, bodies, paths,
                          parent_only=manifest.get("replay_build") in PARENT_ONLY_BUILDS)
    with closing(iter_selected(path, columns, selected, batch_size=16384, as_tuple=True)) as fields:
        for _, values in fields:
            found.add(values)
    found.close()
    return {
        "schema_version": 1,
        "source": str(export_dir.resolve()),
        "semantics": "main-stream observations, not unique hits or inferred intervals",
        "records": found.records,
        "totals": _totals(found, bodies),
    }


def main(argv: list[str] | None = None) -> int:
    def summary(doc, out):
        totals = doc["totals"]
        if totals["blind_coverage"] == "unsupported_build":
            print("WARNING: this build exports only ActiveBlinds parent arrays. "
                  "Use extract_blinds.py to read them.", file=sys.stderr)
        elif totals["blind_coverage_counts"]["missing_or_partial"] or totals["blind_orphan_child_rows"]:
            print("WARNING: incomplete or inconsistent ActiveBlinds evidence. "
                  "Re-export before interpreting blind counts.", file=sys.stderr)
        return [json.dumps(totals, sort_keys=True)]

    return run_json_cli(__doc__, build, summary,
                        argv, sources=[Path(__file__)], spool_arrays=True,
                        indent=2, allow_nan=False)


if __name__ == "__main__":
    raise SystemExit(main())
