"""Identify ground-cell windows and preserve both decoded items and rejected evidence."""
from __future__ import annotations

from collections import Counter, defaultdict

from ..parquet import Export, match_labels
from ..parquet.export_scan import SAMPLED_26, release_builds
from ..parquet.field_projection import check_json as check_patch
from ..parquet.ground_cells import COMPONENT, FIELDS, STATUS, Schema, decode
from ..parquet.table_delta import Float32, check_json as check_component
from ..wire import (OBJECT_COORDINATES, RAW_FIELDS, VALUE_COLUMNS, WireError, check_typed_column, raw_hex,
                    require_u32_keys, same_coordinates)
from ._model import Report

ROUTES = {"PatchVolume": "bare_patch_volume", COMPONENT: "declared_class"}
TAIL = "__vrfkit_unparsed_rep_layout_tail__"
UNRESOLVED = "__vrfkit_unresolved_class_net_cache_payload__"
KINDS = {TAIL: "rep_layout_tail", UNRESOLVED: "unresolved_cnc_payload"}
BUILDS = {"bare_patch_volume": SAMPLED_26 - release_builds("13.09"),
          "declared_class": release_builds("12.09 13.01 13.02 13.04 13.05 13.10 13.11 china-13.11")}
STATUSES = ("AllInside", "PartiallyOutside", "PartiallyBlocked", "Invalid")
METRICS = """rows rows_fields rows_checkpoint_fields rows_bare_patch_volume rows_declared_class
rows_unresolved_cnc_payload rows_rep_layout_tail windows_exact rejected entries deleted_items
changed_items items_complete items_partial array_elements hulls untyped_members untyped_nonzero_members
status_named status_unnamed_declaration status_unnamed_value owner_class_resolved owner_class_missing
owner_class_ambiguous object_outer_is_actor object_outer_not_actor object_guid_unresolved""".split()


_PROPERTIES = {"253": "id", "bIsActive": "active", "Status": "status", "X": "grid_x", "Y": "grid_y",
               "TravelDistance": "travel_distance", "Ceiling": "ceiling", "Floor": "floor",
               "ConvexHullPoints": "points", "ConvexHullCeilings": "ceilings",
               "ConvexHullTravelDistances": "distances"}


def _projection(entries, changes):
    windows = []
    for entry in entries:
        delta = dict(array_replication_key=entry["array_replication_key"],
                     base_replication_key=entry["base_replication_key"],
                     deleted_replication_ids=entry["deleted_item_ids"], changed_items=[])
        windows.append(dict(handle=entry["cnc_handle"], bit_offset=entry["bit_offset"],
                            bit_count=entry["bit_count"], delta=delta))
    for change in changes:
        item = dict(replication_id=change["item_id"])
        for name, value in change["fields"].items():
            if name == "ExteriorSegments":
                item["segments"] = [[pair["Begin"], pair["End"]] for pair in value]
            elif name == "TJunctions":
                if value != dict(untyped_bits=16, value_hex="0"):
                    raise WireError("route_identity")
                item["junctions_cleared"] = True
            else:
                item[_PROPERTIES[name]] = value
        windows[change["entry_index"]]["delta"]["changed_items"].append(item)
    return windows


def _fragment(change):
    fields = change["fields"]
    if "TJunctions" in fields and fields["TJunctions"] != dict(untyped_bits=16, value_hex="0"):
        raise WireError("route_identity")

    def number(key):
        return Float32(fields[key]) if key in fields else None

    def numbers(key):
        return list(map(Float32, fields[key])) if key in fields else None

    segments = fields.get("ExteriorSegments")
    if segments is not None:
        segments = [[part["Begin"], part["End"]] for part in segments]
    return dict(replication_id=change["item_id"], id=fields.get("253"), active=fields.get("bIsActive"),
                status=fields.get("Status"), segments=segments, points=fields.get("ConvexHullPoints"),
                ceilings=numbers("ConvexHullCeilings"), distances=numbers("ConvexHullTravelDistances"),
                junctions_cleared="TJunctions" in fields, grid_x=fields.get("X"), grid_y=fields.get("Y"),
                travel_distance=number("TravelDistance"), ceiling=number("Ceiling"), floor=number("Floor"))


def _companion(entries, changes):
    groups = [dict(array_replication_key=e["array_replication_key"], base_replication_key=e["base_replication_key"],
                   deleted=e["deleted_item_ids"], changes=[]) for e in entries]
    for item in changes:
        groups[item["entry_index"]]["changes"].append(_fragment(item))
    return groups


def _window(row, ordinal, population, schema, build):
    identity = {key: value for key, value in row.items() if key not in (*VALUE_COLUMNS, "raw_bits")}
    key = row["field_name"]
    route = ROUTES[row["group_path"]]
    at = dict(population=population, physical_row_ordinal=ordinal, route=route, window_kind=KINDS[key])
    base = dict(at, identity=identity, raw_bits_hex=raw_hex(row["raw_bits"]))
    try:
        if population != "fields":
            raise WireError("unvalidated_checkpoint_route")
        if build not in BUILDS[route]:
            raise WireError("unvalidated_build")
        if (row["handle"] != (0 if key == TAIL else 0xFFFFFFFF) or not same_coordinates(row, row)
                or row["compatible_checksum"] is not None):
            raise WireError("route_identity")
        patch = row["group_path"] == "PatchVolume"
        declared = row["group_path"] == COMPONENT and key == TAIL
        check_typed_column(row, "value_str" if patch or declared else None, "route_identity")
        entries, changes, counts = decode(row["raw_bits"], row["bit_count"], schema,
                                          canonical=row.get("value_str") is not None)
        if row.get("value_str") is not None:
            if patch:
                check_patch(row, _projection(entries, changes), "route_identity")
            elif declared:
                check_component(row, lambda: _companion(entries, changes), "route_identity")
    except WireError as exc:
        return dict(base, status=str(exc), entries=None), [], Counter()
    counts.update(windows_exact=1, entries=len(entries), changed_items=len(changes),
                  deleted_items=sum(len(entry["deleted_item_ids"]) for entry in entries))
    where = {k: identity[k] for k in OBJECT_COORDINATES}
    return (dict(base, status="decoded_exact", entries=entries),
            [dict(at, **where, **item) for item in changes], counts)


def _annotate(item, declarations, objects, owners, counts, build):
    actor = item["actor_net_guid"]
    labels = owners.get(actor, set())
    label = next(iter(labels)) if len(labels) == 1 else None
    state = "resolved" if label else "ambiguous" if len(labels) > 1 else "missing"
    counts["owner_class_" + state] += 1
    path, outer = objects.get(item["object_net_guid"], (None, None))
    if item["object_net_guid"] in objects:
        counts["object_outer_is_actor" if outer == actor else "object_outer_not_actor"] += 1
    else:
        counts["object_guid_unresolved"] += 1
    sent, data = item.pop("identities"), item["fields"]
    complete = sent == declarations
    counts["items_complete" if complete else "items_partial"] += 1
    name = hull = None
    if STATUS in sent:
        if build != "++Ares-Core+release-13.06":
            counts["status_unnamed_declaration"] += 1
        elif data["Status"] >= len(STATUSES):
            counts["status_unnamed_value"] += 1
        else:
            name = STATUSES[data["Status"]]
            counts["status_named"] += 1
    if "ConvexHullPoints" in data:
        counts["hulls"] += 1
        hull = dict(points_xy=[p[:2] for p in data["ConvexHullPoints"]],
                    floor=data.get("Floor"), ceiling=data.get("Ceiling"))
    return dict(item, object_path=path, object_outer_net_guid=outer, owner_class_path=label,
                owner_class_status=state, complete=complete, status_name=name, hull=hull)


def build(source: Export, *, prefixes=None) -> Report:
    import pyarrow.compute as pc

    schema = Schema.read(source)
    owners = defaultdict(set)
    for i, row in source.records("actors", ("actor_net_guid", "event", "class_path"), text=("event", "class_path"),
                                 select=match_labels("event", ("open",))):
        require_u32_keys(i, row, "actors", "actor_net_guid")
        owners[row["actor_net_guid"]].add(row["class_path"] or None)
    objects = source.registry()
    wanted = frozenset(schema.members.values()).intersection(FIELDS)
    counts, errors = Counter(dict.fromkeys(METRICS, 0)), Counter()
    windows, items = [], []
    route = match_labels("group_path", ROUTES)
    kind = match_labels("field_name", KINDS)

    def window_rows(batch):
        return pc.and_kleene(route(batch), kind(batch))

    for checkpoint, population in enumerate(("fields", "checkpoint_fields")):
        keys = (*RAW_FIELDS, "checkpoint_index", "checkpoint_id") if checkpoint else RAW_FIELDS
        rows = source.fields(mask=window_rows if prefixes is None else route,
                             checkpoint=bool(checkpoint), required=keys)
        for ordinal, row in rows:
            if row["field_name"] not in KINDS:
                if prefixes is not None:
                    prefixes.append((population, ordinal, row))
                continue
            window, changes, metrics = _window(row, ordinal, population, schema, source.build)
            windows.append(window)
            counts.update(metrics)
            counts["rows"] += 1
            counts.update("rows_" + word for word in (population, window["route"], window["window_kind"]))
            if window["status"] != "decoded_exact":
                counts["rejected"] += 1
                errors[window["status"]] += 1
            items.extend(_annotate(item, wanted, objects, owners, counts, source.build) for item in changes)
    metadata = dict(schema_version=2, declarations=schema.describe(), rejection_reasons=errors,
                    scope="GroundVolumeComponent FragmentInfo cells decoded with the replay's own declared names; "
                          "resolved_names by exact (name, checksum); Status enumerator names for the 13.06 "
                          "declaration only; no ability or player semantics.")
    return Report(dict(windows=windows, items=items), counts, metadata, problems=tuple(sorted(errors)))
