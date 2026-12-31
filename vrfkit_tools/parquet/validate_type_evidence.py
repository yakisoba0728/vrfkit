"""Compare complete field windows with typed columns and retain independent scope counts."""
from __future__ import annotations

import hashlib
import math
import os
import struct
from collections import Counter, defaultdict
from dataclasses import dataclass, field
from pathlib import Path

from ..wire import VALUE_COLUMNS, InputError, is_u32
from ..wire.decode import FIXED, TYPED_COLUMNS, Bits, decode_exact, fname, movement_layouts
from ._io import check_path, exists, loads, require_file
from .export_scan import generated_ancestor, skipped_report
from .parameters import CACHE
from .reader import Export, match_labels, rows
from .reflection_schema import parameter_group
from .replication_schema import checkpoint_groups, declaration_index, main_declarations, snapshot_index

LOCATION_SCALES = (100, 1)
COLUMNS = ("group_path", "field_name", "handle", "compatible_checksum", "bit_count", "raw_bits")
REPORT_NAME = "validate_type_evidence"
__all__ = ("FIXED", "TYPED_COLUMNS", "Bits", "decode_exact", "fname", "movement_layouts", "exported_matches",
           "exported_value", "values_match", "rep_movement_location_scale", "validate", "check_specifications",
           "load_specifications", "parquet_files")


def _f32(value):
    return struct.unpack("<f", struct.pack("<f", value))[0]


def _triple(record, axes=("x", "y", "z")):
    if not isinstance(record, dict) or set(axes) != record.keys() or any(type(v) not in (int, float) for v in record.values()):
        raise InputError("invalid movement vector")
    return tuple(record[key] for key in axes)


def _movement(text):
    data = loads(text)
    vectors = ("location", "linear_velocity", "angular_velocity")
    flags = ("rep_physics", "simulated_physics_sleep")
    numbers = ("server_frame", "server_physics_handle")
    if (not isinstance(data, dict) or data.keys() != {*vectors, *flags, *numbers, "rotation"}
            or any(type(data[key]) is not bool for key in flags)
            or any(data[key] is not None and type(data[key]) is not int for key in numbers)):
        raise InputError("invalid movement members")
    for key in vectors:
        if key != "angular_velocity" or data[key] is not None:
            data[key] = _triple(data[key])
    data["rotation"] = tuple(map(_f32, _triple(data["rotation"], ("pitch", "yaw", "roll"))))
    return data


def exported_value(row, type_name):
    cell = row[TYPED_COLUMNS[type_name]]
    if type_name.startswith("RepMovement") and cell is not None:
        try:
            return _movement(cell)
        except (ValueError, TypeError, OverflowError, KeyError):
            return {"unparseable value_str": cell}
    return cell


def rep_movement_location_scale(decoded, exported, *, scales=LOCATION_SCALES):
    if (not isinstance(exported, dict) or decoded.keys() != exported.keys()
            or any(decoded[key] != exported[key] for key in decoded if key != "location")):
        return None
    expected, observed = decoded["location"], exported["location"]
    if "floats" in expected:
        return "raw floats" if observed == expected["floats"] else None
    if not expected["scaled"]:
        return "unscaled" if observed == tuple(map(float, expected["packed"])) else None
    return next((f"/{n}" for n in scales if observed == tuple(v / n for v in expected["packed"])), None)


def _equals(a, b):
    if isinstance(a, dict):
        return isinstance(b, dict) and a.keys() == b.keys() and all(_equals(v, b[k]) for k, v in a.items())
    if isinstance(a, list):
        return isinstance(b, list) and len(a) == len(b) and all(_equals(x, y) for x, y in zip(a, b, strict=True))
    return a == b and (type(a) is type(b) or type(a) is float and type(b) is int)


def exported_matches(type_name, exported, decoded):
    if type_name in {"FTextTree", "UniqueNetIdRepl"}:
        try:
            return isinstance(exported, str) and _equals(decoded, loads(exported))
        except (ValueError, TypeError):
            return False
    if type_name in {"RotationShort", "VectorNetQuantize100", "VectorDouble"}:
        prefix = "rot(" if type_name == "RotationShort" else "("
        if not isinstance(exported, str) or not exported.startswith(prefix) or not exported.endswith(")"):
            return False
        try:
            vector = tuple(float(x) for x in exported[len(prefix):-1].split(","))
            if type_name == "RotationShort":
                return len(vector) == 3 and tuple(map(_f32, vector)) == tuple(map(_f32, decoded))
            return decoded == vector
        except (ValueError, OverflowError):
            return False
    return type(decoded) is type(exported) and exported == decoded


def values_match(type_name, decoded, exported):
    if type_name.startswith("RepMovement"):
        factor = rep_movement_location_scale(decoded, exported)
        return factor is not None, factor
    return exported_matches(type_name, exported, decoded), None


def _label(key):
    group, name, scope = key
    return f"{group}::{name}" + ("" if scope is None else f"::checksum={scope}")


def check_specifications(specifications):
    if not isinstance(specifications, list) or not specifications:
        raise InputError("expected a nonempty evidence specification list")
    accepted, labels = {}, set()
    for spec in specifications:
        if (not isinstance(spec, dict) or spec.keys() - {"checksum"} != {"group", "field", "type"}
                or any(not isinstance(spec[k], str) or not spec[k] for k in ("group", "field", "type"))
                or spec["type"] not in TYPED_COLUMNS):
            raise InputError("invalid evidence specification")
        crc = spec.get("checksum")
        if "checksum" in spec and (not is_u32(crc) or not crc):
            raise InputError("checksum scope must be a nonzero u32")
        key = (spec["group"], spec["field"], crc)
        if key in accepted or _label(key) in labels:
            raise InputError("duplicate group/field specification")
        labels.add(_label(key))
        accepted[key] = spec["type"]
    if any(crc is not None and (g, k, None) in accepted for g, k, crc in accepted):
        raise InputError("overlapping scoped and unscoped specification")
    return accepted


def _load_with_digest(path):
    raw = Path(path).read_bytes()
    doc = loads(raw.decode("utf-8"))
    if isinstance(doc, dict):
        if not isinstance(doc.get("entries"), list):
            raise InputError("expected an entries list")
        specs = []
        for entry in doc["entries"]:
            if not isinstance(entry, dict) or not {"type", "group", "field", "checksum"} <= entry.keys():
                raise InputError("invalid scoped evidence entry")
            if any(not isinstance(entry[k], str) or not entry[k] for k in ("group", "field")):
                raise InputError("empty or invalid scoped evidence name")
            owner, sep, function = entry["group"].partition(":")
            if sep and (not owner or not function):
                raise InputError("invalid scoped RPC name")
            specs.append({key: entry[key] for key in ("group", "field", "type", "checksum")})
        doc = specs
    return doc, hashlib.sha256(raw).hexdigest()


def load_specifications(path):
    """Keep Owner:Function parameter scopes distinct from literal receiver rows."""
    return _load_with_digest(path)[0]


def parquet_files(root, export_ids=None, skipped=None):
    base = check_path(Path(root))
    names = ("fields.parquet", "checkpoint_fields.parquet")
    if base.is_file():
        yield base
        return
    if export_ids:
        for key in dict.fromkeys(export_ids):
            location = check_path(base / key)
            if not location.is_relative_to(base):
                raise InputError("export id outside root")
            tables = [location / name for name in names if exists(location / name)]
            if not tables:
                raise InputError("missing requested field table")
            yield from tables
        return
    found = defaultdict(list)

    def fail(exc):
        raise InputError("unable to enumerate field inputs") from exc

    for directory, children, files in os.walk(base, onerror=fail):
        children.sort()
        here = Path(directory)
        for name in names:
            if name not in files:
                continue
            table = here / name
            partial = generated_ancestor(table, base)
            if partial:
                if skipped is not None:
                    skipped.add(partial)
                continue
            require_file(here / "manifest.json")
            require_file(table)
            found[name].append(table)
    for name in names:
        yield from found[name]


@dataclass(slots=True)
class _Field:
    widths: Counter = field(default_factory=Counter)
    keys: Counter = field(default_factory=Counter)
    scales: Counter = field(default_factory=Counter)
    low: object = None
    high: object = None

    def include(self, value):
        if type(value) not in (int, float, tuple):
            return
        if self.low is None:
            self.low = self.high = value
        elif isinstance(value, tuple):
            self.low = tuple(map(min, self.low, value))
            self.high = tuple(map(max, self.high, value))
        else:
            self.low = min(self.low, value)
            self.high = max(self.high, value)

    def summary(self):
        record = dict(rows=self.widths.total(), widths=dict(sorted(self.widths.items())),
                      wire_keys=dict(sorted(self.keys.items())))
        if self.scales:
            record["location_scales"] = dict(sorted(self.scales.items()))
        if self.low is not None:
            record.update(min=self.low, max=self.high)
        return record


def _example(value):
    if isinstance(value, float) and not math.isfinite(value):
        return "NaN" if math.isnan(value) else "Infinity" if value > 0 else "-Infinity"
    return value


def _receiver_map(table, functions, labels):
    """Join method slots to argument declarations independently in each population."""
    if not functions:
        return {}
    if table.name == "checkpoint_fields.parquet":
        populations = defaultdict(dict)
        suffixes = (CACHE, *(":" + name for name in functions))
        for scope, path, _, fields in checkpoint_groups(Export(table.parent, {}), labels=labels):
            if path.endswith(suffixes):
                if path in populations[scope]:
                    raise InputError("repeated checkpoint declaration")
                populations[scope][path] = declaration_index(fields)
    else:
        info = Export.open(table.parent, optional=True).info
        if "net_field_export_groups" not in info:
            return {}
        populations = {None: main_declarations(info)}

    matches = defaultdict(dict)
    for scope, members in populations.items():
        for receiver, methods in members.items():
            if not receiver.endswith(CACHE):
                continue
            for handle, (function, _) in methods.items():
                if function not in functions:
                    continue
                # Resolve against all owners before checking the requested name
                # or CRC. An override can shadow an otherwise exact match.
                owner = parameter_group(members, receiver, function)
                if owner is None:
                    continue
                parameters = Counter(members[owner].values())
                for identity in functions[function]:
                    path, name, crc = identity
                    if path == owner and parameters[name, crc] == 1:
                        matches[receiver, function + "." + name][scope, handle, crc] = identity
    return matches


def _selected(table, columns, expected, literals, functions):
    import pyarrow.compute as pc

    labels = {}
    receivers = _receiver_map(table, functions, labels)
    pairs = literals.union(receivers)
    groups = match_labels("group_path", (group for group, _ in pairs))
    fields = match_labels("field_name", (name for _, name in pairs))
    saved = bool(receivers) and table.name == "checkpoint_fields.parquet"
    projection = (*columns, "checkpoint_index", "checkpoint_id") if saved else columns
    selected = rows(table, projection, required=columns, text=("group_path", "field_name", "checkpoint_id"),
                    select=lambda batch: pc.and_kleene(groups(batch), fields(batch)))
    for _, row in selected:
        key = row["group_path"], row["field_name"]
        if key not in pairs:
            continue
        crc = row["compatible_checksum"]
        if crc is not None and not is_u32(crc):
            raise InputError("invalid compatible_checksum")
        if key in literals:
            identity = (*key, crc) if (*key, crc) in expected else (*key, None)
            if identity in expected:
                yield identity, row
        if key in receivers:
            scope = None
            if saved:
                scope = snapshot_index(row, labels) if "checkpoint_id" in row else row.get("checkpoint_index")
                if not is_u32(scope):
                    raise InputError("invalid checkpoint_index")
            if not is_u32(row["handle"]):
                raise InputError("invalid field layout")
            identity = receivers[key].get((scope, row["handle"], crc))
            if identity is not None:
                yield identity, row


def validate(export_root, specifications, export_ids=None, compare_typed=False):
    """Compare specifications only after a group and field match. Limit diagnostics to 32."""
    expected = check_specifications(specifications)
    skipped, samples = set(), defaultdict(_Field)
    inputs = list(parquet_files(export_root, export_ids, skipped))
    if not inputs:
        raise InputError("no field parquet files")
    literals, functions = set(), defaultdict(list)
    for identity in expected:
        group, name, crc = identity
        if ":" in group and not group.endswith(CACHE) and crc is not None:
            functions[group.partition(":")[2]].append(identity)
        else:
            literals.add((group, name))
    columns = (*COLUMNS, *VALUE_COLUMNS) if compare_typed else COLUMNS
    failures, failed, mismatches, count = [], Counter(), [], 0
    for table in inputs:
        for identity, row in _selected(table, columns, expected, literals, functions):
            crc = row["compatible_checksum"]
            label, kind = _label(identity), expected[identity]
            raw, width, slot = row["raw_bits"], row["bit_count"], row["handle"]
            if not is_u32(slot) or not is_u32(width) or raw is not None and not isinstance(raw, bytes):
                raise InputError("invalid field layout")
            projection = TYPED_COLUMNS[kind]
            if compare_typed and row[projection] is not None and type(row[projection]) not in (float, int, str, bool):
                raise InputError("invalid typed field")
            sample = samples[label]
            sample.keys[f"handle={slot},checksum={crc},bits={width}"] += 1
            sample.widths[width] += 1
            try:
                value = decode_exact(raw, width, kind)
            except ValueError as failure:
                failed[label] += 1
                if len(failures) < 32:
                    failures.append(dict(file=str(table), field=label, error=str(failure)))
                continue
            sample.include(value)
            if compare_typed:
                ok, detail = values_match(kind, value, exported_value(row, kind))
                extra = [name for name in VALUE_COLUMNS if name != projection and row[name] is not None]
                if detail and not extra:
                    sample.scales[detail] += 1
                if not ok or extra:
                    count += 1
                    if len(mismatches) < 32:
                        private = kind in {"FString", "FName", "FTextTree", "UniqueNetIdRepl"}
                        mismatches.append(dict(file=str(table), field=label, unexpected_columns=extra,
                                               decoded=None if private else value,
                                               exported=None if private else _example(row[projection])))
    return dict(fields={k: samples[k].summary() for k in sorted(samples)},
                missing=[_label(k) for k in expected if _label(k) not in samples],
                failure_count=failed.total(), failure_counts=dict(sorted(failed.items())), failure_examples=failures,
                typed_mismatch_count=count if compare_typed else None, typed_mismatch_examples=mismatches,
                skipped_generated_dirs=skipped_report(skipped), parquet_files=len(inputs))
