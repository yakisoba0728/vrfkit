"""Join component declarations, prefix writes, and complete fragment histories."""
from __future__ import annotations

from collections import Counter, defaultdict

from ..parquet import Export
from ..parquet.ground_cells import COMPONENT
from ..parquet.parameters import witness
from ..parquet.patch_components import prefix, read_patches
from ..parquet.patch_history import describe
from ..parquet.replication_schema import main_declarations
from ..wire import WireError
from . import ground_volumes
from ._model import Report

HISTORY = ("windows", "cell_writes", "network_items", "pairs", "first_seen_status_3", "resends", "flag_true")
METRICS = """components unobserved prefix_rows prefix_decoded components_with_cells final_counts final_matches
status_01 status_01_agree point_means point_means_match corner_distances step_counts origin_paths
off_grid_distances one_matching_ray multiple_matching_rays no_matching_ray rejected actor_wakes""".split()


def _summarize(summary, writes, counts):
    counts["components"] += 1
    counts["components_with_cells"] += bool(writes)
    counts.update({key: summary["history"][key] for key in HISTORY})
    if summary["final"] is not None:
        counts["final_counts"] += 1
        counts["final_matches"] += summary["final"]["matches_network_items"]
    for record in writes:
        if record["matches_point_mean_f32"] is not None:
            counts["point_means"] += 1
            counts["point_means_match"] += record["matches_point_mean_f32"]
        if record["circle"] is not None and record["status"] in (0, 1):
            counts["status_01"] += 1
            counts["status_01_agree"] += record["status"] == record["circle"]["outer_evidence"]
        for vertex in record["vertices"]:
            if vertex["path"] is not None:
                counts["corner_distances"] += 1
                counts["step_counts"] += vertex["path"]["step_counts"] is not None
                counts["origin_paths"] += vertex["path"]["origin_path"]
            elif vertex["rays"] is not None:
                counts["off_grid_distances"] += 1
                matches = min(vertex["matching_rays"], 2)
                counts[("no_matching_ray", "one_matching_ray", "multiple_matching_rays")[matches]] += 1


def _group(ground, patches, reasons):
    groups, missing = defaultdict(list), []
    cells = ground.streams["items"]
    start = 0
    for window in ground.streams["windows"]:
        count = sum(delta["changed_items"] for delta in window["entries"] or ())
        changes = cells[start:start + count]
        start += count
        if len(changes) != count:
            raise WireError("ground_report_short")
        if window["population"] != "fields":
            continue
        actor = window["identity"]["actor_net_guid"]
        if actor in patches:
            groups[actor].append((window, changes))
        elif window["status"] == "decoded_exact":
            missing.append(window["physical_row_ordinal"])
            reasons["unassigned_window"] += 1
    if start != len(cells):
        raise WireError("ground_report_long")
    return groups, missing


def build(source: Export) -> Report:
    pending, prefixes = [], []
    ground = ground_volumes.build(source, prefixes=pending)
    conflict = ground.metadata["declarations"]["schema_error"] == "declaration_conflict"
    declared = main_declarations(source.info).get(COMPONENT, {})
    registry = source.registry()
    patches = read_patches(source)
    counts = Counter(dict.fromkeys((*METRICS, *HISTORY), 0))
    counts["actor_wakes"] = sum(len(patch.wakes) for patch in patches.values())
    reasons, rejected = Counter(), set()
    for stream, ordinal, row in pending:
        actor = row["actor_net_guid"]
        counts["prefix_rows"] += 1
        try:
            if stream != "fields":
                raise WireError("unvalidated_checkpoint_route")
            if conflict:
                raise WireError("declaration_conflict")
            item = prefix(patches.get(actor), ordinal, row, source.build, registry, declared)
            counts["prefix_decoded"] += 1
        except WireError as exc:
            reasons[str(exc)] += 1
            item = dict(witness(ordinal, row, None), status=str(exc))
            if stream == "fields":
                rejected.add(actor)
        prefixes.append(dict(item, population=stream, checkpoint_index=row.get("checkpoint_index")))
    groups, unassigned = _group(ground, patches, reasons)
    components, fragments = [], []
    for actor, patch in patches.items():
        record = dict(patch_net_guid=actor, patch_class=patch.path, component_net_guid=patch.component,
                      open=patch.opening, close_ms=patch.close["time_ms"] if patch.close else None,
                      prefix=patch.prefix, history=None, frame=None, final=None, child_matches_shape=None)
        if actor in rejected:
            record["status"] = "prefix_rejected"
        elif not patch.prefix and actor not in groups:
            record["status"] = "unobserved"
            counts["unobserved"] += 1
        else:
            try:
                summary, writes = describe(patch, source.build, registry, groups[actor])
            except WireError as exc:
                record["status"] = str(exc)
                if str(exc) != "component_ground_window":
                    reasons[str(exc)] += 1
            else:
                record.update(summary, status="decoded")
                _summarize(summary, writes, counts)
                fragments.extend(writes)
        components.append(record)
    counts["rejected"] = reasons.total() + ground.counts["rejected"]
    metadata = dict(rejection_reasons=reasons, ground_rejection_reasons=ground.metadata["rejection_reasons"],
                    unassigned_window_ordinals=unassigned,
                    scope="Main-stream retrospective comparisons. Paths and fitted grids can use later rows "
                          "and different heights. No inferred time of application or player contact.")
    return Report(dict(components=components, prefix=prefixes, fragments=fragments), counts, metadata,
                  nested={"ground": ground}, problems=tuple(sorted(set(reasons).union(ground.problems))),
                  stream_sizes=dict(components=len(patches), prefix=counts["prefix_rows"], fragments=counts["cell_writes"]))
