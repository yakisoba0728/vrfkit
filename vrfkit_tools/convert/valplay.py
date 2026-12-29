"""Valplay schema 2 conversion and explicit reconciliation of upstream counts."""
from __future__ import annotations

import json
from pathlib import Path
from typing import TypedDict

from ..parquet import Export, _catalog
from ..parquet._io import PathArg, check_path, generation
from ..wire import InputError, is_u32
from . import _bundle_io, valplay_events, valplay_movement

LOSSES = (
    "unnamed_property_rows", "empty_property_rows", "empty_rpc_parameters", "untyped_shot_booleans",
    "effect_framing_deviations", "unnamed_rpc_rows", "unnamed_rpc_invocations", "rpc_param_collisions",
    "property_key_collisions", "unparsable_path_segments", "payload_shape_conflicts", "multi_typed_rows",
    "fabricated_shot_locations", "fabricated_shot_rotations", "effect_half_read_pairs", "effect_array_residual_bits",
    "empty_gameplay_tag_table", "events_time_ms_regressions", "upstream_row_count_disagreement",
    "unknown_actor_lifecycle_events", "non_finite_movement_rows", "raw_blobs_unavailable",
    "damaged_bone_undecoded", "non_finite_event_values", "effect_duplicate_tags", "shot_attack_vectors_unpublished")


class Tally(dict):
    def __init__(self):
        super().__init__(dict.fromkeys(LOSSES, 0))

    def bump(self, name, n=1):
        self[name] += int(n)

    @property
    def total(self):
        return sum(self.values())


class BundleResult(TypedDict):
    events_written: int
    movement_written: int
    tally: Tally


def _levels(rows):
    if isinstance(rows, list):
        return [dict(name=r["name"], time_ms=r["time_ms"]) for r in rows
                if isinstance(r, dict) and isinstance(r.get("name"), str) and r["name"] and is_u32(r.get("time_ms"))]
    return None


def _upstream(quality, measured, tally):
    result = {}
    for key, observed in measured.items():
        declared = quality.get(key)
        agrees = None if declared is None else type(declared) is int and declared == observed
        if agrees is False:
            tally.bump("upstream_row_count_disagreement")
        result[key] = dict(declared=declared, observed=observed, agrees=agrees)
    return result


def _manifest(info, adapter):
    public = dict(replay_version=info.get("replay_version", "unknown"), duration_ms=info.get("duration_ms"),
                  replay_build=info.get("replay_build", ""), replay_changelist=info.get("replay_changelist", 0),
                  source_file=info.get("source_file", ""), source_size_bytes=info.get("source_size_bytes"),
                  converter=_bundle_io.CONVERTER, bundle_schema_version=_bundle_io.VERSION)
    for key, kind in (("quality", dict), ("net_field_export_groups", list)):
        public[key] = info[key] if isinstance(info.get(key), kind) else None
    public.update(level_names_and_times=_levels(info.get("level_names_and_times")), adapter=adapter)
    return public


def _convert(source, folder, key, verbose):
    tally = Tally()
    counts = valplay_events.write(source, folder, tally)
    if verbose:
        print(f"Read {counts.field_rows:,} field rows, wrote {counts.events_written:,} events "
              f"including {counts.shots:,} shots ({counts.resolved_weapons:,} resolved weapons).")
    movement, published, invalid = valplay_movement.write(source, folder)
    tally.bump("non_finite_movement_rows", invalid)
    quality = source.info.get("quality")
    measured = dict(movement_rows=movement, net_guid_rows=counts.net_guid_rows_read, event_rows=counts.timeline_rows_read)
    upstream = _upstream(quality if isinstance(quality, dict) else {}, measured, tally)
    adapter = dict(schema_version=_bundle_io.VERSION, source_key=key, events_written=counts.events_written,
                   events_time_ms_regressions=counts.time_ms_regressions, movement_rows_read=movement,
                   movement_rows_written=published, net_guid_rows_read=counts.net_guid_rows_read,
                   server_timeline_rows_read=counts.timeline_rows_read, server_timeline_events_written=counts.timeline_written,
                   field_rows_read=counts.field_rows, field_rows_unresolved_class_net_cache=counts.unresolved_cnc_rows,
                   upstream_row_counts=upstream, losses=dict(tally))
    (folder / "manifest.json").write_bytes(json.dumps(_manifest(source.info, adapter), indent=2, allow_nan=False).encode())
    if verbose:
        print(f"Kept {published:,} of {movement:,} movement rows.")
    return dict(events_written=counts.events_written, movement_written=published, tally=tally)


def valplay_bundle(root: PathArg, *, out: PathArg | None = None, output_dir: PathArg | None = None,
                   verbose: bool = False) -> BundleResult:
    """Create the three-file v2 bundle, replacing only a bundle for the same source."""
    if type(verbose) is not bool:
        raise InputError("expected a boolean verbose option")
    # A standalone table conversion can run without a reflection catalog.
    # When packaged together, require agreement with the Rust event vectors.
    try:
        contract = _catalog.load()
    except FileNotFoundError:
        contract = None
    if contract is not None and contract.valplay["schema_version"] != _bundle_io.VERSION:
        raise InputError("unsupported valplay contract")
    if out is not None and output_dir is not None:
        raise InputError("specify one bundle destination")
    base = check_path(Path(root))
    before = generation(base, _bundle_io.INPUTS)
    if None in before.values():
        raise InputError("bundle conversion needs the manifest and all five main tables")
    source = Export.open(base)
    key = _bundle_io.source_key(base, source.info)
    target = out if out is not None else output_dir
    if target is None:
        target = _bundle_io.default_output(base, source.info)
    with _bundle_io.transaction(base, target, key, before) as folder:
        return _convert(source, folder, key, verbose)
