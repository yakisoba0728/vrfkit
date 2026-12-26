"""Serialize raw DamageableComponent section observations without state inference.

This deliberately records malformed, parentless and checkpoint rows.  A
validated relation only says that this RPC's serialized scalar agrees with its
serialized section deltas; it does not establish gameplay ordering, health
pools, death, or player credit.
"""
from __future__ import annotations

import collections, itertools, math, struct
from contextlib import closing, nullcontext
from operator import itemgetter
from pathlib import Path

import numpy as np
import pyarrow.compute as pc
import pyarrow.parquet as pq

from atomic_io import load_manifest, path_exists, run_json_cli, sha256_file as sha
from domain_report import source_files
from export_scan import declaration_members, grouped_declarations, is_u32
from wire_bits import (InputError, declaration_index, exact_ref, indexed_member, iter_selected, load_net_guids, parse_array,
                       raw_hex, require_text_columns, text_mask, valid_window)

SCHEMA_VERSION = 1
OUTER_GROUP = "/Script/ShooterGame.DamageableComponent_ClassNetCache"
_MEMBERS = ("ChangedComponent", "LifeResult", "DeltaLife", "bAliveAfterChange")
ROUTES = {
    "MulticastNotifyDamage_Point": (1, 457657198, "LifeChangeEvents", 9, "DamageTaken", 0, dict(enumerate(_MEMBERS, 10)), "damage"),
    "MulticastNotifyDamage_Base": (0, 3601293819, "LifeChangeEvents", 9, "DamageTaken", 0, dict(enumerate(_MEMBERS, 10)), "damage"),
    "MulticastNotifyHeal": (6, 791426194, "LifeChangeBySection", 1, "HealTaken", 0, dict(enumerate(_MEMBERS, 2)), "positive"),
    "MulticastNotifyOverhealDecay": (7, 1072798296, "LifeChangeBySection", 1, "DecayApplied", 0, dict(enumerate(_MEMBERS, 2)), "positive"),
    "MulticastSectionLifeChange": (8, 1280092974, "LifeChangeEvents", 0, None, None, dict(enumerate(_MEMBERS, 1)), "reset"),
}
# Measured main declaration identities (13.01-13.05): a matching name in a
# changed schema does not authorize reading a member as f32/ref, and parameters
# outside this map stay raw.
VALUE_CHECKSUMS = {
    "MulticastNotifyDamage_Point": {0: 373546733, 9: 314962236, 10: 1435614478, 11: 3234979, 12: 3709621854, 13: 3155865075},
    "MulticastNotifyDamage_Base": {0: 2316259323, 9: 771135212, 10: 1477578271, 11: 1537455328, 12: 4098809706, 13: 3883502598},
    "MulticastNotifyHeal": {0: 1894010429, 1: 163390906, 2: 432306714, 3: 1180204994, 4: 3211876783, 5: 2136162893},
    "MulticastNotifyOverhealDecay": {0: 1863096949, 1: 163390906, 2: 432306714, 3: 1180204994, 4: 3211876783, 5: 2136162893},
    "MulticastSectionLifeChange": {0: 785272984, 1: 1916404200, 2: 2548634715, 3: 1295195562, 4: 68895389},
}
# Matches the exact branches selected by ExportSink::enable_measured_array_routes.
# The damage array moved one slot. Its checksums, scalar and outer RPC did not.
SHIFTED_DAMAGE_BUILDS = (
    "++Ares-Core+release-13.10",
    "++Ares-Core+release-13.11",
    "++Ares-Core+release-china-13.11",
)
COORDINATE_COLUMNS = ("time_ms", "packet_id", "channel_index", "actor_net_guid", "object_net_guid", "group_path", "handle")
coordinate_key = itemgetter(*COORDINATE_COLUMNS)
_VALUES = ("bit_count", "raw_bits", "value_i64", "value_f64", "value_bool", "value_str")
FIELDS = [*COORDINATE_COLUMNS, "field_name", "compatible_checksum", *_VALUES]
CP_FIELDS = ["checkpoint_index", "checkpoint_id", *FIELDS]
# Tuple projections keep coordinates together and the typed window at the end.
_NAME = FIELDS.index("field_name")
_CHECKSUM = FIELDS.index("compatible_checksum")
_PACKET = FIELDS.index("packet_id")
HEALTH_SECTION_PATH = "HealthDamageSection"
INPUT_NAMES = ("manifest.json", "fields.parquet", "checkpoint_fields.parquet", "net_guids.parquet")
SOURCES = [Path(__file__).with_name(name) for name in source_files(__file__)]


class IntegrityError(InputError):
    pass


def raw(r, ordinal, population):
    record = {"population": population, "physical_row_ordinal": ordinal}
    if isinstance(r, tuple):
        record.update(zip(FIELDS, r, strict=True))
    else:
        record.update((k, r.get(k)) for k in FIELDS)
    record["raw_bits_hex"] = raw_hex(record.pop("raw_bits"))
    if not isinstance(r, tuple):
        for name in ("checkpoint_index", "checkpoint_id"):
            if name in r:
                record[name] = r[name]
    return record


def _values(r):
    """Read the same window from a projected tuple or a mapping supplied by a caller."""
    if isinstance(r, tuple):
        return r[-len(_VALUES):]
    return (r.get("bit_count"), r.get("raw_bits"), r.get("value_i64"),
            r.get("value_f64"), r.get("value_bool"), r.get("value_str"))


def f32(r):
    bits, payload, integer, typed, flag, text = _values(r)
    if (bits != 32 or not valid_window(payload, bits)
            or not isinstance(typed, float) or not math.isfinite(typed)):
        raise InputError("invalid f32 row")
    wire = struct.unpack("<f", payload)[0]
    if struct.pack("<d", wire) != struct.pack("<d", typed):
        raise IntegrityError("f32 typed/raw mismatch")
    if integer is not None or flag is not None or text is not None:
        raise InputError("f32 conflicting typed columns")
    return wire


def boolean(r):
    bits, payload, integer, number, value, text = _values(r)
    if (bits != 1 or not valid_window(payload, bits) or payload not in (b"\0", b"\1")
            or type(value) is not bool or value != (payload == b"\1")):
        raise InputError("bool typed/raw mismatch")
    if integer is not None or number is not None or text is not None:
        raise InputError("bool conflicting typed columns")
    return value


def reference(r):
    bits, payload, typed, number, flag, text = _values(r)
    if not valid_window(payload, bits):
        raise InputError("invalid packed reference window")
    value = exact_ref(payload, bits)
    if type(typed) is not int or typed != value:
        raise IntegrityError("packed reference typed/raw mismatch")
    if number is not None or flag is not None or text is not None:
        raise InputError("packed reference conflicting typed columns")
    return value


def route_name(field):
    return (field or "").split(".", 1)[0]


def input_hashes(export, names, digest):
    """Cover exactly the tables present before and after each section read."""
    hashes = {}
    for name in names:
        try:
            hashes[name] = digest(export / name)
        except FileNotFoundError:
            # checkpoint_rows requires the file unless the manifest opts out.
            if name != "checkpoint_fields.parquet":
                raise
    return hashes


def checkpoint_rows(export, manifest, select, *args):
    """Default Rust exports explicitly disable checkpoint tables."""
    path = export / "checkpoint_fields.parquet"
    quality = manifest.get("quality")
    if isinstance(quality, dict) and quality.get("checkpoints_enabled") is False and not path_exists(path):
        return nullcontext(())
    return closing(select(path, *args))


def selected_rows(path, columns, *, as_tuple=False):
    """Rows whose field name is `<route>.` for any route."""
    pattern = "^(?:" + "|".join(ROUTES) + r")\."

    def wanted(batch):
        require_text_columns(batch.schema, "field_name")
        return text_mask(batch, "field_name", pc.match_substring_regex, pattern)

    # These are wide projections. Checkpoint groups rarely contain a match.
    probe = ["field_name"] if "checkpoint_index" in columns else None
    return iter_selected(path, columns, wanted, probe_columns=probe,
                         batch_size=16384, as_tuple=as_tuple)


def array_layout(route, replay_build):
    _, _, _, parent, _, scalar, members, relation = ROUTES[route]
    checksums = VALUE_CHECKSUMS[route]
    if relation == "damage" and replay_build in SHIFTED_DAMAGE_BUILDS:
        parent += 1
        members = {h + 1: name for h, name in members.items()}
        checksums = {h if h == scalar else h + 1: crc for h, crc in checksums.items()}
    return parent, members, checksums


def top_parameters(route):
    """The scalar and parent identities stay fixed even where handles move."""
    _, _, parent, h, scalar, k, _, _ = ROUTES[route]
    checksums = VALUE_CHECKSUMS[route]
    values = {h: (parent, checksums[h])}
    if scalar is not None:
        values[k] = (scalar, checksums[k])
    return values


def declarations(manifest, routes=ROUTES):
    groups = grouped_declarations(manifest)
    if len(groups[OUTER_GROUP]) != 1: raise InputError("outer declaration missing or duplicate")
    outer = declaration_index(declaration_members(groups[OUTER_GROUP][0], partial=True),
                              "duplicate outer declaration handle")
    result = {}
    for route in routes:
        # A route, or its parameter group, can be absent from an export: an
        # error only if a selected row claims it or a different outer entry.
        # The outer handle moved between builds (heal 3->6, overheal 4->7,
        # reset 5->8 at 12.01); exact name and checksum identify it.
        crc = ROUTES[route][1]
        matches = [(h, entry) for h, entry in outer.items() if entry == (route, crc)]
        if matches and sum(n == route or c == crc for n, c in outer.values()) != 1:
            raise InputError("duplicate outer declaration for route: " + route)
        handle, outer_entry = matches[0] if matches else (None, None)
        path = "/Script/ShooterGame.DamageableComponent:" + route
        if len(groups[path]) > 1: raise InputError("duplicate route declaration group: " + route)
        fields = None
        if groups[path]:
            fields = declaration_index(declaration_members(groups[path][0], partial=True),
                                       "duplicate route declaration handle: " + route,
                                       unique=top_parameters(route).values())
            if len(fields) > 1 and None in fields:
                raise InputError("cannot order route parameters without handles: " + route)
        result[route] = {
            "outer": None if outer_entry is None else {
                "handle": handle, "name": outer_entry[0], "compatible_checksum": outer_entry[1]},
            "parameters": None if fields is None else [
                {"handle": h, "name": n, "compatible_checksum": c}
                for h, (n, c) in sorted(fields.items())],
            "_fields": fields,
            "_layout": array_layout(route, manifest.get("replay_build")),
        }
    return result


def section_child(name, parent):
    """A canonical flattened index and member, or None for any other name."""
    if name.startswith(parent + "["):
        try:
            return indexed_member(name, parent)
        except InputError:
            pass
    return None


def valid_coordinates(key, checksum):
    time, packet, channel, actor, obj, _, handle = key
    return (is_u32(time) and is_u32(packet) and is_u32(channel) and is_u32(actor)
            and (obj is None or is_u32(obj) and (obj == 0 or obj != actor)) and is_u32(handle)
            and (checksum is None or is_u32(checksum)))


def parse_group(route, key, rows, paths, segments, declared, *, timeline_only=False):
    route_handle, crc, parent_name, _, scalar_name, scalar_handle, _, relation = ROUTES[route]
    declared_outer = declared[route].get("outer")
    handle = declared_outer.get("handle", route_handle) if declared_outer is not None else route_handle
    parent_handle, members, checksums = declared[route].get("_layout") or array_layout(route, None)
    prefix = route + "."
    expected_parent = prefix + parent_name
    expected_scalar = prefix + (scalar_name or "")
    fields = declared[route]["_fields"]
    exact_outer = (declared_outer is not None
                   and (declared_outer["name"], declared_outer["compatible_checksum"]) == (route, crc))
    name_to_handle = {v: h for h, v in members.items()}
    by = collections.defaultdict(list)
    children = {}
    errors = []
    previous = -1
    ordered_ordinals = True
    valid_key = valid_coordinates(key, None)
    for item in rows:
        ordinal, r = item
        ordered_ordinals = ordered_ordinals and type(ordinal) is int and ordinal > previous
        previous = ordinal
        if isinstance(r, tuple):
            name = r[_NAME] or ""
            checksum = r[_CHECKSUM]
            coordinate = r[:_NAME]
        else:
            name = r.get("field_name") or ""
            checksum = r.get("compatible_checksum")
            try:
                coordinate = coordinate_key(r)
            except KeyError:
                coordinate = tuple(r.get(k) for k in COORDINATE_COLUMNS)
        if not isinstance(name, str):
            name = ""
        if not valid_key or not valid_coordinates(coordinate, checksum):
            errors.append({"source_row": ordinal, "error": "invalid section coordinate or checksum"})
        if coordinate != key:
            errors.append({"source_row": ordinal, "error": "row coordinate differs from group"})
        if coordinate[-2] != OUTER_GROUP or coordinate[-1] != handle:
            errors.append({"source_row": ordinal, "error": "foreign route scope"})
        if not exact_outer:
            errors.append({"source_row": ordinal, "error": "observed route has no exact outer declaration"})
        child = section_child(name, expected_parent)
        if child:
            children[name] = child
        elif name.startswith(expected_parent + "["):
            errors.append({"source_row": ordinal, "error": "invalid section child name"})
        if fields is None:
            errors.append({"source_row": ordinal, "error": "observed route has no scoped parameter declaration"})
        else:
            top_name = name[len(prefix):] if name.startswith(prefix) else None
            if child:
                child_name = child[1]
                member_handle = name_to_handle.get(child_name)
                if member_handle is None:
                    errors.append({"source_row": ordinal, "error": "unknown section child name"})
                elif fields.get(member_handle) != (child_name, checksums[member_handle]):
                    errors.append({"source_row": ordinal, "error": "section child declaration/handle differs"})
            elif top_name is not None and top_name in (parent_name, scalar_name):
                expected_handle = parent_handle if top_name == parent_name else scalar_handle
                expected = (top_name, checksums[expected_handle])
                if (relation == "damage" and top_name == parent_name
                        and fields.get(parent_handle) != expected and expected in fields.values()):
                    errors.append({"source_row": ordinal, "error": "unsupported damage array layout for replay build"})
                elif fields.get(expected_handle) != expected or checksum != expected[1]:
                    errors.append({"source_row": ordinal, "error": "interpreted parameter declaration differs"})
            elif top_name is None or (top_name, checksum) not in fields.values():
                errors.append({"source_row": ordinal, "error": "top-level declaration/checksum differs"})
        if name == expected_parent or name == expected_scalar:
            if checksum is None: errors.append({"source_row": ordinal, "error": "top-level checksum absent"})
        elif child:
            if checksum is not None: errors.append({"source_row": ordinal, "error": "flattened child has checksum"})
        # Other declared parameters and nested arrays are kept raw, not errors.
        by[name].append(item)
    reasons = []
    if segments > 1: reasons.append("disjoint_physical_segments")
    if not ordered_ordinals:
        reasons.append("invalid_physical_row_order")
    if any(len(v) > 1 for v in by.values()): reasons.append("duplicate_same_coordinate_member")
    if errors: reasons.append("foreign_or_invalid_schema")
    report = {"status": "uninterpreted", "relation": "reset has no expected delta relation" if relation == "reset" else None, "sections": [], "scalar": None}
    try:
        if scalar_name is not None:
            scalar_rows = by.get(expected_scalar, ())
            if len(scalar_rows) == 1:
                report["scalar"] = f32(scalar_rows[0][1])
            elif len(scalar_rows) > 1:
                raise InputError("duplicate scalar")
        parent = by.get(expected_parent, [])
        if len(parent) == 0:
            if children:
                report.update(status="invalid", error="orphan section children without parent")
                reasons.append("array_validation_failed")
            else:
                report.update(status="parentless_rpc", relation="no array parent; state uninterpreted")
            return _result(route, key, rows, by, errors, reasons, report, timeline_only)
        if len(parent) != 1: raise InputError("missing or duplicate array parent")
        bits, payload, *typed = _values(parent[0][1])
        if any(value is not None for value in typed):
            raise IntegrityError("array parent has typed value")
        capacity, elements, leaves = parse_array(payload, bits, set(members), canonical=True)
        emitted = {}
        order = []
        for name, (index, member) in children.items():
            if len(by[name]) != 1:
                raise InputError("duplicate emitted child")
            if member not in name_to_handle:
                raise InputError("unknown section child name")
            identity = index, name_to_handle[member]
            emitted[identity] = by[name][0]
            order.append(identity)
        parsed = {(i,h):(w,b) for i,h,w,b in leaves}
        if len(parsed) != len(leaves) or parsed.keys() != emitted.keys():
            raise InputError("parent/child leaf set mismatch")
        if not ordered_ordinals and any(type(ordinal) is not int for ordinal, _ in rows):
            raise InputError("invalid physical row order")
        child_ordinals = sorted(x[0] for x in emitted.values())
        if child_ordinals and (child_ordinals != list(range(child_ordinals[0], child_ordinals[0]+len(child_ordinals))) or parent[0][0] != child_ordinals[-1]+1): raise InputError("children are not contiguous immediately before parent")
        # Children keep first-seen order. Sort only the exceptions by ordinal,
        # with stable ties so the comparison never depends on payloads.
        if not ordered_ordinals:
            order.sort(key=lambda identity: emitted[identity][0])
        if order != list(parsed):
            raise InputError("child physical order differs from parent wire order")
        grouped = collections.defaultdict(dict)
        for (index, h), (width, payload) in parsed.items():
            ordinal, child = emitted[(index,h)]
            child_width, child_payload = _values(child)[:2]
            if child_width != width or child_payload != payload:
                raise InputError("parent/child raw mismatch")
            value = reference(child) if members[h] == "ChangedComponent" else f32(child) if members[h] in ("LifeResult", "DeltaLife") else boolean(child)
            grouped[index][members[h]] = value
        names = set(members.values())
        if elements != len(grouped) or capacity < elements or any(v.keys() != names for v in grouped.values()):
            raise InputError("section cardinality differs")
        sections = [{"index": i, "changed_component_ref": x["ChangedComponent"], "changed_component_path": paths.get(x["ChangedComponent"]), "life_result": x["LifeResult"], "delta_life": x["DeltaLife"], "alive_after_change": x["bAliveAfterChange"]} for i,x in sorted(grouped.items())]
        report.update(status="validated_array", sections=sections, array_capacity=capacity)
        health = [s for s in sections if s["changed_component_path"] == HEALTH_SECTION_PATH]
        unknown = [s for s in sections if s["changed_component_path"] is None]
        # An unresolved component is not evidence that the array lacks Health.
        report["health_section_status"] = ("multiple_exact_health_sections" if len(health) > 1 else "present" if health else "unknown_section_identity" if unknown else "array_without_health_section")
        if scalar_name is not None:
            if len(scalar_rows) != 1: raise InputError("missing or duplicate scalar")
            scalar = report["scalar"]
            # Both methods reported: f64 accumulated then rounded once, and
            # iterative f32, never silently chosen as the wire rule.
            values = [s["delta_life"] for s in sections]
            f64_sum = values[0] if values else 0.0
            for value in values[1:]: f64_sum += value
            try:
                rounded_once = struct.unpack("<f", struct.pack("<f", f64_sum))[0]
                iterative = values[0] if values else 0.0
                for value in values[1:]: iterative = struct.unpack("<f", struct.pack("<f", iterative + value))[0]
            except OverflowError:
                raise InputError("delta sum overflows f32")
            expected = -rounded_once if relation == "damage" else rounded_once
            report["relation"] = {"kind": "damage scalar equals negative rounded-once f64 delta sum" if relation == "damage" else "scalar equals rounded-once f64 delta sum", "f64_delta_sum": f64_sum, "f32_rounded_once_delta_sum": rounded_once, "iterative_f32_delta_sum": iterative, "expected_scalar": expected, "matches": struct.pack("<f", scalar) == struct.pack("<f", expected)}
            iterative_expected = -iterative if relation == "damage" else iterative
            report["relation"]["matches_iterative_f32"] = (
                struct.pack("<f", scalar) == struct.pack("<f", iterative_expected))
            if not report["relation"]["matches"]: reasons.append("scalar_delta_relation_mismatch")
    except IntegrityError: raise
    except InputError as e:
        report.update(status="invalid", error=str(e))
        reasons.append("array_validation_failed")
    report["eligible_for_state_comparison"] = report["status"] == "validated_array" and not reasons
    return _result(route, key, rows, by, errors, reasons, report, timeline_only)


def _result(route, key, rows, by, errors, reasons, report, timeline_only):
    report.setdefault("eligible_for_state_comparison", report["status"] == "validated_array" and not reasons)
    tokens = {}
    for suffix in ("RespawnNumber", "LifeChangeEventIndex", "VictimRespawnNumber"):
        found = by.get(route + "." + suffix)
        if found:
            tokens[suffix] = [raw(r, o, "main") for o, r in found]
    # The timeline publishes physical ordinals and the full lifecycle tokens.
    # Keep the full source evidence for the standalone observation document.
    if timeline_only:
        source = {"physical_row_ordinals": [ordinal for ordinal, _ in rows]}
    else:
        source = {"source_rows": [raw(row, ordinal, "main") for ordinal, row in rows]}
    identity = dict(zip((*COORDINATE_COLUMNS[:-1], "outer_handle"), key))
    return {
        "population": "main", "route": route, "identity": identity,
        "identity_semantics": "coordinate-grouped serialized observation; physical row order retained; not a proven gameplay event",
        **source, "raw_lifecycle_tokens": tokens, "schema_errors": errors,
        "ambiguity_reasons": sorted(set(reasons)), "section_state": report,
    }


def _packets_in_order(path):
    """Only drop a packet if none of its coordinates can recur later."""
    previous = None
    with pq.ParquetFile(path, pre_buffer=False) as source:
        for batch in source.iter_batches(columns=["packet_id"], use_threads=False):
            if not batch.num_rows:
                continue
            ids = batch.column("packet_id")
            if ids.null_count:
                return False
            numbers = ids.to_numpy()
            if ((previous is not None and numbers[0] < previous)
                    or np.any(numbers[1:] < numbers[:-1])):
                return False
            previous = numbers[-1]
    return True


def _grouped_rows(rows, ordered):
    """Group even physically disjoint rows of a coordinate, in first-seen order."""
    if ordered:
        windows = (items for _, items in itertools.groupby(rows, lambda item: item[1][_PACKET]))
    else:
        windows = [rows]
    for window in windows:
        groups = {}
        segments = {}
        for item in window:
            ordinal, row = item
            identity = route_name(row[_NAME]), row[:_NAME]
            group = groups.get(identity)
            if group is None:
                group = groups[identity] = []
                segments[identity] = 1
            elif (type(ordinal) is not int or type(group[-1][0]) is not int
                  or group[-1][0] + 1 != ordinal):
                segments[identity] += 1
            group.append(item)
        for identity in list(groups):
            route, key = identity
            yield route, key, groups.pop(identity), segments.pop(identity)


def _counters(ambiguity):
    return {"validated_arrays": 0, "invalid_arrays": 0, "parentless_rpcs": 0,
            "schema_invalid": 0, ambiguity: 0, "relation_mismatch": 0}


def _count(observation, counts, ambiguity):
    state = observation["section_state"]
    reasons = observation["ambiguity_reasons"]
    counts["validated_arrays"] += state["status"] == "validated_array"
    counts["invalid_arrays"] += state["status"] == "invalid"
    counts["parentless_rpcs"] += state["status"] == "parentless_rpc"
    counts["schema_invalid"] += bool(observation["schema_errors"])
    counts[ambiguity] += bool(reasons)
    counts["relation_mismatch"] += "scalar_delta_relation_mismatch" in reasons


def extract(export, *, hash_inputs=True, timeline_only=False, array=list):
    """`hash_inputs=False` skips the before/after input hashing (and the
    changed-input check) for a caller that already brackets the call with its
    own. The provenance fields are then None. The internal timeline projection
    keeps ordinals, lifecycle evidence and counts after the same validation.
    It has no document kind or schema version and is never published as raw
    observations. Library callers get lists. The CLI encodes them in batches
    as their counts become known.
    """
    before = input_hashes(export, INPUT_NAMES, sha) if hash_inputs else None
    manifest = load_manifest(export)
    decl = declarations(manifest)
    paths = load_net_guids(export, "path")
    by_route = {name: {"coordinate_groups": 0, "selected_rows": 0, **_counters("ambiguous")}
                for name in ROUTES}
    totals = _counters("ambiguous_groups")
    iterative_only_matches = 0
    invalid_reasons = collections.Counter()
    observations = array()
    main = export / "fields.parquet"
    ordered = _packets_in_order(main)
    with pq.ParquetFile(main, pre_buffer=False) as source:
        tuple_rows = set(FIELDS).issubset(source.schema_arrow.names)
    with closing(selected_rows(main, FIELDS, as_tuple=tuple_rows)) as main_rows:
        # A reduced export may omit nullable typed columns.
        rows_iter = main_rows if tuple_rows else (
            (i, tuple(row.get(k) for k in FIELDS)) for i, row in main_rows)
        for route, key, rows, segments in _grouped_rows(rows_iter, ordered):
            obs = parse_group(route, key, rows, paths, segments, decl, timeline_only=timeline_only)
            local = by_route[route]
            local["coordinate_groups"] += 1
            local["selected_rows"] += len(rows)
            _count(obs, local, "ambiguous")
            _count(obs, totals, "ambiguous_groups")
            state = obs["section_state"]
            if "scalar_delta_relation_mismatch" in obs["ambiguity_reasons"]:
                iterative_only_matches += state["relation"]["matches_iterative_f32"]
            reasons = {e["error"] for e in obs["schema_errors"]}
            if state["status"] == "invalid":
                reasons.add(state["error"])
            invalid_reasons.update(reasons)
            observations.append(obs)
    checkpoint = array()
    checkpoint_count = 0
    with checkpoint_rows(export, manifest, selected_rows, CP_FIELDS) as snapshots:
        for ordinal, record in snapshots:
            checkpoint_count += 1
            if not timeline_only:
                row = raw(record, ordinal, "checkpoint")
                row["state_interpretation"] = "checkpoint state-only row; not a main event"
                checkpoint.append(row)
    after = input_hashes(export, INPUT_NAMES, sha) if hash_inputs else None
    if before != after: raise IntegrityError("input changed during extraction")

    counts = {"main_coordinate_groups": len(observations),
              "main_selected_rows": sum(route["selected_rows"] for route in by_route.values()),
              "checkpoint_selected_rows": checkpoint_count, **totals, "by_route": by_route,
              "iterative_only_matches": iterative_only_matches, "invalid_reasons": dict(invalid_reasons)}
    if timeline_only:
        return {"observations": observations, "counts": counts,
                "provenance": {"replay_build": manifest.get("replay_build")}}
    public_decl={k:{n:v for n,v in x.items() if not n.startswith("_")} for k,x in decl.items()}
    return {"schema_version":SCHEMA_VERSION,"kind":"vrfkit_section_observations","export_id":export.name,"source":str(export.resolve()),"route_declarations":public_decl,"provenance":{"replay_build":manifest.get("replay_build"),"input_sha256_before":before,"input_sha256_after":after,"implementation_sha256":{p.name:sha(p) for p in SOURCES}},"observations":observations,"checkpoint_observations":checkpoint,"counts":counts}


def diagnostics(counts):
    yield (f"observations={counts['main_coordinate_groups']}, invalid arrays={counts['invalid_arrays']}, "
           f"groups with schema errors={counts['schema_invalid']}")
    for reason, count in sorted(counts["invalid_reasons"].items()):
        yield f"  {reason} (groups={count})"


def main(argv=None):
    return run_json_cli(__doc__, extract, lambda d, out: [f"wrote {out}", *diagnostics(d["counts"])],
                        argv, sources=SOURCES, spool_arrays=True, indent=2, sort_keys=True, allow_nan=False)


if __name__ == "__main__": raise SystemExit(main())
