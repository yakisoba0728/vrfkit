"""Node grids, pulse calls, and asset-scoped footsteps with their independent witnesses."""
from __future__ import annotations

from collections import Counter

from ..parquet import Export, cellular_grid, cellular_neighbors, cellular_stream
from ..parquet.cellular_activity import Activity
from ..parquet.inventory_slots import BUILDS
from ..parquet.movement_evidence import Actors
from ..parquet.parameters import witness
from ..parquet.patch_components import ACTOR_COLUMNS
from ..parquet.reader import FieldScan
from ..parquet.replication_schema import main_declarations
from ..wire import COORDINATE_COLUMNS, WireError
from . import _gameplay_effects
from ._model import Report

METRICS = """grids pulses footsteps causers selected_rows rejected rejected_rows effect_rejections
valid_grids nodes plane_checks plane_matches edge_points true_pulses true_with_steps empty_with_steps
pawn_footsteps with_prior_grid with_prior_debuff with_true_pulse bracketed next_tick_equal
landing_transition with_geometry near_state_3""".split()


def _record(kind, run, checkpoint, build, declared, actors, registry):
    i, first = run[0]
    record = {k: first[k] for k in COORDINATE_COLUMNS}
    record.update(population="checkpoint_fields" if checkpoint else "fields", first_row_ordinal=i,
                  last_row_ordinal=run[-1][0], checkpoint_index=first.get("checkpoint_index"),
                  checkpoint_id=first.get("checkpoint_id"), windows=[witness(n, row, None) for n, row in run])
    try:
        if checkpoint:
            raise WireError("unvalidated_checkpoint_route")
        if kind == "grids":
            event = cellular_neighbors.compare(cellular_grid.grid(run, build, declared, actors))
        elif kind == "pulses":
            event = cellular_stream.pulse(first, build, declared, actors)
        else:
            event = cellular_stream.footstep(run, build, declared, actors, registry)
    except WireError as exc:
        return dict(record, event=None, status=str(exc))
    return dict(record, event=event, status="decoded")


def _tally(kind, record, counts, states, errors):
    counts[kind] += 1
    counts["selected_rows"] += len(record["windows"])
    event = record["event"]
    if event is None:
        counts["rejected"] += 1
        counts["rejected_rows"] += len(record["windows"])
        errors[record["status"]] += 1
    elif kind == "grids":
        counts["valid_grids"] += event["patch_is_valid"]
        for node in event["nodes"] or ():
            counts["nodes"] += 1
            states[str(node["status"])] += 1
            counts["edge_points"] += node["edge_point"]
        for comparison in event["plane_checks"] or ():
            counts["plane_checks"] += 1
            counts["plane_matches"] += comparison["within_tolerance"]
    elif kind == "pulses":
        flag = event["flag"] is True
        counts["true_pulses"] += flag
        counts["true_with_steps" if flag else "empty_with_steps"] += bool(record["footstep_row_ordinals"])
    else:
        counts["pawn_footsteps"] += not event["is_character"]
        counts["with_prior_grid"] += record["grid_row_ordinal"] is not None
        counts["with_prior_debuff"] += bool(record["prior_debuffs"])
        counts["with_true_pulse"] += any(p["flag"] is True for p in record["same_time_pulses"])
        movement = record["movement"]
        if movement:
            counts["bracketed"] += 1
            counts["next_tick_equal"] += movement["next"]["clock_difference"] == 0
            counts["landing_transition"] += movement["landing_transition"]
            if square := movement["previous"]["square"]:
                counts["with_geometry"] += 1
                counts["near_state_3"] += square["has_state_3"]


def build(source: Export) -> Report:
    if source.build not in BUILDS:
        raise WireError("unvalidated_build")
    registry, declared = source.registry(), main_declarations(source.info)
    actors = Actors(row for _, row in source.records("actors", ACTOR_COLUMNS, text=("event", "class_path")))
    reports = {key: [] for key in ("grids", "pulses", "footsteps")}
    scan = FieldScan(source)
    effects = None
    if any(row["class_path"] in cellular_grid.SLOTS for row in actors.opens.values()):
        effects = scan.defer({name for _, name in _gameplay_effects.LABELS})
    for saved in (False, True):
        for kind, run in cellular_stream.groups(source, registry, saved, scan=scan):
            reports[kind].append(_record(kind, run, saved, source.build, declared, actors, registry))
    activity = Activity(reports)
    nested, causes, effect_errors = {}, [], {}
    if activity.patches:
        report = nested["effects"] = _gameplay_effects.build(source, main_fields=effects, main_registry=registry)
        effect_errors = report.metadata["rejection_reasons"]
        causes = list(activity.causers(report.streams["windows"], actors))
    # A class opening alone need not produce any patches. Drop an unused
    # deferred projection before reading the movement population.
    del effects
    activity.compare(source)
    counts, errors, states = Counter(dict.fromkeys(METRICS, 0)), Counter(), Counter()
    for kind, records in reports.items():
        for item in records:
            _tally(kind, item, counts, states, errors)
    counts.update(causers=len(causes), effect_rejections=sum(effect_errors.values()))
    metadata = dict(node_states=states, rejection_reasons=errors, effect_rejection_reasons=effect_errors,
                    effect_receipt_sha256=None,
                    scope="Explicit main-stream patch references. A pulse may correspond to multiple footsteps. "
                          "A prior effect write and nearby grid nodes alone do not establish active slow or player credit.")
    return Report(dict(reports, causers=causes), counts, metadata, nested,
                  problems=tuple(sorted(set(errors).union(effect_errors))))
