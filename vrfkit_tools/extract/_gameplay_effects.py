"""Materialized gameplay-effect windows and continuous main histories for patch joins."""
from __future__ import annotations

from collections import Counter, defaultdict

from ..parquet import gameplay_effects as gas
from ..parquet.property_ids import chain_checksum
from ..parquet.export_scan import SAMPLED_29, release_builds
from ..parquet.movement_evidence import Position
from ..parquet.replication_schema import read_declarations, registries, snapshot_index
from ..wire import (ACTOR_COORDINATES, RAW_FIELDS, VALUE_COLUMNS, WireError, is_u32,
                    raw_hex)
from ._model import Report

ATTRIBUTE_SET = "/Script/ShooterGame.AresAttributeSet"
LABELS = {(gas.BARE, "_cnc_h1"): "cnc_h1",
          (gas.COMPONENT, "__vrfkit_chained_cnc_h1__"): "chained_cnc_h1",
          (gas.COMPONENT, gas.TAIL): "rep_layout_tail", (gas.CACHE, gas.ACTIVE[0]): "named",
          (gas.TRAP, "__vrfkit_unresolved_class_net_cache_payload__"): "trap_cnc", (gas.TRAP, gas.TAIL): "trap_tail"}
SAVED = {"chained_cnc_h1": SAMPLED_29,
         "rep_layout_tail": release_builds("12.05 13.01 13.02 13.04 13.05 13.10 13.11 china-13.11")}
METRICS = ("windows", "decoded", "rejected", "changed_items", "deleted_items")
ROLES = ("source", "causer", "associated")
TOTALS = """modified_attributes evaluated_magnitudes unresolved_definitions unresolved_attribute_owners
key_gaps definition_conflicts orphan_deletions first_observations repeated_updates start_time_changes
deleted_histories interrupted_histories open_at_stream_end attribute_declaration_pairs""".split()


def _schemas(source, labels):
    paths = (gas.COMPONENT, gas.CACHE, ATTRIBUTE_SET)
    declarations = read_declarations(source.root, source.info, paths, labels=labels)
    widths = {d.slots[gas.CACHE] for scope, d in declarations.items() if scope is not None and gas.CACHE in d.slots}
    scopes, attributes = {}, {}
    for scope, group in declarations.items():
        attributes[scope] = group.members.get(ATTRIBUTE_SET, {})
        if gas.COMPONENT not in group.members or scope is not None and group.slots.get(gas.COMPONENT) != 63:
            continue
        slots = (37 if widths == {37} else None) if scope is None else group.slots.get(gas.CACHE)
        scopes[scope] = gas.Schema(group.members[gas.COMPONENT], group.members.get(gas.CACHE, {}).get(1), slots)
    return scopes, attributes


def _bindings(attributes, names):
    for scope, values in names.items():
        by_key, matched = defaultdict(list), defaultdict(list)
        for handle, identity in attributes.get(scope, {}).items():
            by_key[identity].append(handle)
        for name in sorted(values):
            if not name.isascii():
                continue
            pair = {}
            for field in ("BaseValue", "CurrentValue"):
                crc = chain_checksum(((name, "FGameplayAttributeData"), (field, "float")))
                hits = by_key[field, crc]
                if len(hits) == 1:
                    pair[field] = dict(handle=hits[0], compatible_checksum=crc)
            if len(pair) == 2 and pair["CurrentValue"]["handle"] == 1 + pair["BaseValue"]["handle"]:
                matched[pair["BaseValue"]["handle"]].append((name, pair))
        for options in matched.values():
            if len(options) == 1:
                name, pair = options[0]
                yield dict(population="fields" if scope is None else "checkpoint_fields", checkpoint_index=scope,
                           group_path=ATTRIBUTE_SET, attribute_name=name, leaves=pair)


def _observe(source, i, row, stream, scope, schema, registry, classes):
    pair = row["group_path"], row["field_name"]
    label = LABELS[pair]
    obj, expected, versions = gas.ROUTES[pair]
    record = dict(population=stream, physical_row_ordinal=i, route=label,
                  identity={k: v for k, v in row.items() if k not in (*VALUE_COLUMNS, "raw_bits")},
                  raw_bits_hex=raw_hex(row["raw_bits"]), target_class=None, delta=None)
    actor, component = row["actor_net_guid"], row["object_net_guid"]
    try:
        if any(row.get(k) is not None for k in VALUE_COLUMNS):
            raise WireError("effect_projection")
        if not all(is_u32(row[k]) for k in ACTOR_COORDINATES) or component is not None and not is_u32(component):
            raise WireError("window_coordinates")
        if not is_u32(row["handle"]):
            raise WireError("route_identity")
        record["target_class"] = classes.get(actor)
        accepted = versions if scope is None else SAVED.get(label)
        if not accepted:
            raise WireError("unvalidated_stream")
        if source.build not in accepted:
            raise WireError("unvalidated_build")
        if row["handle"] != expected or row["compatible_checksum"] is not None:
            raise WireError("route_identity")
        if obj == gas.TRAP and record["target_class"] != gas.TRAP_CLASS:
            raise WireError("trap_actor")
        if not actor or not component or registry.get(component) != (obj, actor):
            raise WireError("component_identity")
        delta = gas.payload(row, schema, wrapped=expected != 1)
    except WireError as exc:
        return dict(record, status=str(exc)), None
    current, prior, deleted, updates = delta
    record.update(status="decoded", delta=dict(array_replication_key=current, base_replication_key=prior,
                  deleted_replication_ids=deleted, changed_items=[item.document(registry, classes) for item in updates]))
    return record, delta


def _measure(item, scope, names, counts):
    counts["unresolved_definitions"] += item["definition_path"] is None
    counts["evaluated_magnitudes"] += len(item["evaluated_magnitudes"])
    counts["modified_attributes"] += len(item["modified_attributes"])
    for attr in item["modified_attributes"]:
        counts["unresolved_attribute_owners"] += attr["owner_path"] is None
        if attr["owner_path"] == "AresAttributeSet":
            names[scope].add(attr["name"])
    for role in ROLES:
        context = item["context"]
        if context[role + "_net_guid"] is not None:
            counts[role + "_references"] += 1
            counts[role + "_unresolved"] += not (context[role + "_class"] or context.get(role + "_path"))


def build(source, *, main_fields=None, main_registry=None):
    labels, windows, names = {}, [], defaultdict(set)
    schemas, attributes = _schemas(source, labels)
    counters = [role + "_" + which for role in ROLES for which in ("references", "unresolved")]
    counts = Counter(dict.fromkeys((*METRICS, *TOTALS, *counters), 0))
    streams = ("fields", "checkpoint_fields")
    routes = {stream: {label: Counter(dict.fromkeys(METRICS, 0)) for label in LABELS.values()} for stream in streams}
    errors = Counter()
    for stream in streams:
        saved = stream != "fields"
        guids, classes = registries(source, saved, labels=labels, main_registry=main_registry)
        if not saved:
            history = gas.History(guids[None], report=True)
        keys = (*RAW_FIELDS, "checkpoint_index", "checkpoint_id") if saved else RAW_FIELDS
        rows = main_fields
        if saved or rows is None:
            rows = source.fields({name for _, name in LABELS}, checkpoint=saved, required=keys)
        for ordinal, row in rows:
            if (row["group_path"], row["field_name"]) not in LABELS:
                continue
            scope = snapshot_index(row, labels) if saved else None
            record, delta = _observe(source, ordinal, row, stream, scope, schemas.get(scope), guids[scope], classes[scope])
            windows.append(record)
            totals = dict(windows=1)
            if delta is None:
                totals.update(rejected=1)
                errors[record["status"]] += 1
            else:
                totals.update(decoded=1, deleted_items=len(delta[2]), changed_items=len(delta[3]))
                for item in record["delta"]["changed_items"]:
                    _measure(item, scope, names, counts)
            counts.update(totals)
            routes[stream][record["route"]].update(totals)
            if not saved:
                at = Position.read(ordinal, row)
                if delta is None:
                    history.reject(at, record["status"])
                else:
                    history.observe(at, delta)
    histories = history.finish()
    counts.update(history.counts)
    pairs = list(_bindings(attributes, names))
    counts["attribute_declaration_pairs"] = len(pairs)
    return Report(dict(windows=windows, histories=histories), counts,
                  dict(routes=routes, rejection_reasons=errors, attribute_bindings=pairs,
                       scope="FastArray observations and main-stream item histories. Only an explicit deletion "
                             "closes an observed item. No cast counts, player credit or inferred expiry."),
                  problems=tuple(sorted(errors)))
