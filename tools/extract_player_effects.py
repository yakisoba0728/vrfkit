#!/usr/bin/env python3
"""Extract blind updates and continuous-effect observations by target identity.

Keep non-player targets and sparse updates. A record describes one observed
change and cannot establish a hit or an interval. On indexed-source builds,
read a parent-only blind delta when its declaration, actor and component are
verified. Never manufacture missing leaves for a partially expanded parent.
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

from atomic_io import is_file, load_manifest, run_json_cli
import blind_manager
from domain_lifetimes import LIFETIME_COLUMNS
from export_scan import SAMPLED_THROUGH_12_09
from movement_evidence import Actors
from player_identity import FINAL_PROVENANCE, load_player_bodies
from replication_schema import main_declarations
import validate_ability_array_evidence as arrays
from wire_bits import (GROUP_COORDINATES, VALUE_COLUMNS, WireError, indexed_member, iter_selected, load_net_guids,
                       optional_scalar, require_selected_keys, require_text_columns, text_mask)


BLIND_GROUP, BLIND_PARENT, BLIND_CHECKSUM = arrays.BLINDS
PARENT_ONLY_BUILDS = SAMPLED_THROUGH_12_09
EFFECT_GROUP = "/Script/ShooterGame.EffectManagerComponent_ClassNetCache"
RPC_KINDS = {
    "MulticastPlayContinuousEffect": "continuous_start",
    "MulticastStopContinuousEffect": "continuous_stop",
}
CONTEXT = list(GROUP_COORDINATES)
COLUMNS = [*CONTEXT, "field_name", *VALUE_COLUMNS]
EVIDENCE_COLUMNS = ["handle", "compatible_checksum", "bit_count", "raw_bits"]
#: Totals printed with their zeros, in published order.
COUNTERS = ("blind_update", "continuous_start", "continuous_stop",
            "player_blind_update", "player_continuous_start", "player_continuous_stop",
            "player_body_via_non_final_spawned_character",
            "unconfirmed_target_observations", "blind_parent_rows", "other_effect_rows",
            "same_packet_parameter_restarts", "untyped_members", "blind_orphan_child_rows",
            "blind_updates_from_parent", "blind_parent_decode_rejections", "verified_blind_updates",
            "unverified_blind_updates")
_CONTEXT_OF = itemgetter(*CONTEXT)


def blind_coverage(parent: dict, children: list[dict], *, build=None) -> str:
    """Classify one delta without inferring missing records or their targets."""
    if (parent.get("compatible_checksum") != BLIND_CHECKSUM
            or parent.get("handle") != 2 or parent.get("bit_count") is None
            or parent.get("raw_bits") is None):
        return "unknown"
    try:
        (_, _, expected), issue = arrays.inspect_blind(parent, arrays.ROUTES[arrays.BLINDS], build=build)
    except ValueError:
        return "unknown"
    if len(expected) != len(children):
        return "missing_or_partial"
    if issue:
        return issue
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

    def __init__(self, records, columns, bodies, paths, *, parent_only=False, decoder=None, build=None):
        self.records = records
        self.tally = Counter()
        self.parent_only = parent_only
        self.build = build
        self.decoder = decoder
        self.coverage = dict.fromkeys(("verified", "empty_delta", "missing_or_partial", "unknown",
                                       "unsupported_build"), 0)
        self._columns, self._bodies, self._paths = columns, bodies, paths
        self._pending = self._pending_key = None
        self._children = []
        self._blind_updates = []
        self._orphan_contexts = set()

    def _indexed(self, i, parent, context):
        if not self.decoder:
            return "unsupported_build"
        try:
            frame = self.decoder.array([*self._children, (i, parent)])
        except WireError:
            self.tally["blind_parent_decode_rejections"] += 1
            return "missing_or_partial" if self._children else "unknown"
        if issue := blind_manager.shape_issue(frame["size"], frame["writes"], frame["extra_zero"], build=self.build):
            return issue
        if not frame["writes"]:
            return "empty_delta"
        if self._children:
            return "verified"
        for slot, leaves in frame["writes"].items():
            self._pending = dict(zip(CONTEXT, context, strict=True))
            self._pending.update(kind="blind_update", source=f"{BLIND_PARENT}[{slot}]",
                                 values={name: leaf["value"] for name, leaf in leaves.items()},
                                 untyped_members=[])
            self.tally["blind_updates_from_parent"] += 1
            self._finish()
        return "raw_parent"

    def _coverage(self, i, row, context):
        if context in self._orphan_contexts:
            self._orphan_contexts.remove(context)
            return "missing_or_partial"
        if self.parent_only:
            return self._indexed(i, row, context)
        if self._children and self._children[0][0] != i - len(self._children):
            return "missing_or_partial"
        return blind_coverage(row, [child for _, child in self._children], build=self.build)

    def add(self, i, values):
        context = values[:len(CONTEXT)]
        group, name = context[-1], values[len(CONTEXT)] or ""
        blind_child = group == BLIND_GROUP and name.startswith("ActiveBlinds[")
        if self._children and (_CONTEXT_OF(self._children[0][1]) != context
                               or (name != BLIND_PARENT and not blind_child)):
            self._finish()
            self._flush_blinds("orphan", None)
            self._orphan_contexts.add(_CONTEXT_OF(self._children[0][1]))
            self.tally["blind_orphan_child_rows"] += len(self._children)
            self._children.clear()
        if group == BLIND_GROUP:
            row = dict(zip(self._columns, values, strict=True))
            if not blind_child:
                self._finish()
                if name == BLIND_PARENT:
                    self.tally["blind_parent_rows"] += 1
                    status = self._coverage(i, row, context)
                    self.coverage[status] = self.coverage.get(status, 0) + 1
                    self._flush_blinds(status, i)
                    self._children.clear()
                return
            self._children.append((i, row))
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
        if record["kind"] == "blind_update":
            self._blind_updates.append(record)
        else:
            self._publish(record)

    def _flush_blinds(self, evidence, ordinal):
        # A spooled record cannot be amended when its parent arrives.
        verified = evidence in ("verified", "raw_parent")
        for record in self._blind_updates:
            record.update(blind_evidence=evidence, blind_parent_row_ordinal=ordinal)
            self.tally["verified_blind_updates" if verified else "unverified_blind_updates"] += 1
            self._publish(record)
        self._blind_updates.clear()

    def _publish(self, record):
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
        self._flush_blinds("orphan", None)
        self.tally["blind_orphan_child_rows"] += len(self._children)


def _totals(found: _Observations, bodies) -> dict:
    tally = found.tally
    return {**{key: tally[key] for key in COUNTERS},
            "blind_coverage": ("unsupported_build" if found.parent_only and not found.decoder else
                               "indexed_parent" if tally["blind_updates_from_parent"] else
                               "children_observed" if tally["blind_update"] else
                               "parents_without_children" if tally["blind_parent_rows"] else
                               "no_rows"),
            "blind_coverage_counts": found.coverage,
            "conflicting_manifest_character_guids": len(bodies.conflicts),
            "player_identity": bodies.counts}


def _indexed_context(export):
    """Older typed-only exports have no verified channel or component outer."""
    for table, names in (("actors", LIFETIME_COLUMNS), ("net_guids", ["outer_net_guid"])):
        path = export / f"{table}.parquet"
        if not is_file(path):
            return False
        with pq.ParquetFile(path, pre_buffer=False) as source:
            if not set(names) <= set(source.schema_arrow.names):
                return False
    return True


def build(export_dir: Path, *, array=list) -> dict:
    manifest = load_manifest(export_dir)
    bodies = load_player_bodies(export_dir, manifest)
    build = manifest.get("replay_build")
    parent_only = build in PARENT_ONLY_BUILDS
    path = export_dir / "fields.parquet"
    # Older exports may have only the typed columns.
    with pq.ParquetFile(path, pre_buffer=False) as source:
        require_text_columns(source.schema_arrow, "field_name", "group_path")
        available = source.schema_arrow.names
    columns = COLUMNS + EVIDENCE_COLUMNS if set(EVIDENCE_COLUMNS) <= set(available) else COLUMNS
    decoder = None
    if (parent_only and columns != COLUMNS and manifest.get("net_field_export_groups")
            and _indexed_context(export_dir)):
        registry = load_net_guids(export_dir, "path", "outer_net_guid")
        declared = main_declarations(manifest, paths={BLIND_GROUP})
        decoder = blind_manager.Decoder(build, declared, registry, Actors.read(export_dir))
        paths = {guid: name for guid, (name, _) in registry.items()}
    else:
        paths = load_net_guids(export_dir, "path")
    # The continuous-effect rows only need a dict per invocation. Blinds
    # still need each complete row for wire evidence and coverage checks.
    groups = pa.array([BLIND_GROUP, EFFECT_GROUP])

    def selected(batch):
        mask = text_mask(batch, "group_path", pc.is_in, groups)
        require_selected_keys(batch, mask, CONTEXT[:4], ("object_net_guid",))
        return mask

    found = _Observations(array(), columns, bodies, paths, parent_only=parent_only, decoder=decoder, build=build)
    with closing(iter_selected(path, columns, selected, batch_size=16384, as_tuple=True)) as fields:
        for i, values in fields:
            found.add(i, values)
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
            print("WARNING: the export lacks indexed ActiveBlinds evidence. "
                  "Use extract_blinds.py with the full export.", file=sys.stderr)
        elif totals["blind_parent_decode_rejections"]:
            print("WARNING: indexed ActiveBlinds evidence was rejected. Check extract_blinds.py.", file=sys.stderr)
        elif totals["blind_coverage_counts"]["missing_or_partial"] or totals["blind_orphan_child_rows"]:
            print("WARNING: incomplete or inconsistent ActiveBlinds evidence. "
                  "Re-export before interpreting blind counts.", file=sys.stderr)
        elif any(key.startswith("blind_profile_") for key in totals["blind_coverage_counts"]):
            print("WARNING: unmeasured ActiveBlinds layout. Check blind_coverage_counts.", file=sys.stderr)
        return [json.dumps(totals, sort_keys=True)]

    return run_json_cli(__doc__, build, summary, argv, sources=[Path(__file__)], spool_arrays=True, indent=2)


if __name__ == "__main__":
    raise SystemExit(main())
