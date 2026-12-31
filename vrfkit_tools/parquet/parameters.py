"""Parameter runs anchored in file order, declaration slots and scoped receivers."""
from __future__ import annotations

import math
import struct
from collections.abc import Iterable, Iterator
from dataclasses import dataclass

from ..wire import (
    FIELD_IDENTITY, ExactBits, WireError, check_typed_column, raw_hex, require_vector_double, same_coordinates,
    same_number, valid_window, vector_text_matches,
)
from .inventory_slots import row_reference

TAGS = "NetworkGameplayTagNodeIndex"
CACHE = "_ClassNetCache"
Run = list[tuple[int, dict]]
_SCALARS = {key: struct.Struct("<" + key) for key in "fdIiQq"}


def split_calls(fields: Iterable[tuple[int, dict]], heads: set[str]) -> Iterator[Run]:
    group: Run = []
    function = None
    for i, row in fields:
        name = row.get("field_name") or ""
        prefix = name.partition(".")[0]
        if group and (i != group[-1][0] + 1 or prefix != function or name in heads):
            yield group
            group = []
        group.append((i, row))
        function = prefix
    if group:
        yield group


def parameters(run: Run, fn: str, slots: dict, declared: dict, required, *, columns=None):
    start, first = run[0]
    lookup = {fn + "." + name: (i, name, crc) for i, (name, crc) in slots.items() if declared.get(i) == (name, crc)}
    args, previous = {}, -1
    for offset, (ordinal, row) in enumerate(run):
        slot = lookup.get(row["field_name"])
        if (ordinal != start + offset or not same_coordinates(row, first) or not slot
                or slot[0] <= previous or slot[2] != row["compatible_checksum"]):
            raise WireError("effect_parameter")
        previous, member, _ = slot
        if columns is not None:
            check_typed_column(row, columns[member], "effect_projection")
        args[member] = row
    if not set(required) <= args.keys():
        raise WireError("effect_missing_parameter")
    return args


def class_package(registry, guid):
    name, outer = registry.get(guid, (None, None))
    package, owner = registry.get(outer, (None, None))
    if (not guid & 1 or not outer or not outer & 1 or not name or not name.endswith("_C")
            or not package or owner is not None or not package.startswith("/Game/")
            or package.rsplit("/", 1)[-1].lower() != name[:-2].lower()):
        raise WireError("effect_container")
    return name, package


def fname(row, *, numbered=False):
    check_typed_column(row, "value_str", "effect_name")
    reader = ExactBits(row["raw_bits"], row["bit_count"])
    reader.check_padding("effect_padding")
    if reader.read(1):
        result = str(reader.packed())
    else:
        count = reader.i32()
        if not 2 <= count <= 256 or reader.remaining() != 8 * count + 32:
            raise WireError("effect_name_length")
        data = reader.take_bytes(count * 8)
        suffix = reader.i32()
        if data[-1] or any(c < 32 or c > 126 for c in data[:-1]) or suffix < 0 or (suffix and not numbered):
            raise WireError("effect_name")
        result = data[:-1].decode("ascii") + (f"_{suffix - 1}" if suffix else "")
    reader.finish()
    if row.get("value_str") not in (None, result):
        raise WireError("effect_name_disagreement")
    return result


def scalar(row, layout, *, reason="effect_scalar_value", require_typed=False):
    fmt = _SCALARS.get(layout) or struct.Struct("<" + layout.lstrip("<"))
    column = "value_f64" if layout[-1:] in ("f", "d") else "value_i64"
    if require_typed and row.get(column) is None:
        raise WireError("report_columns")
    check_typed_column(row, column, "report_columns" if require_typed else reason)
    if not valid_window(row["raw_bits"], row["bit_count"], 8 * fmt.size):
        raise WireError("effect_scalar_width")
    value, = fmt.unpack(row["raw_bits"])
    if not math.isfinite(value) or (row.get(column) is not None and not same_number(row[column], value)):
        raise WireError(reason)
    return value


def small(row, width, *, boolean=False):
    column = "value_bool" if boolean else "value_i64"
    check_typed_column(row, column, "effect_small_value")
    raw, count = row["raw_bits"], row["bit_count"]
    if type(width) is int and 1 <= width <= 8 and valid_window(raw, count, width):
        value = raw[0]
        if value >> width:
            raise WireError("effect_padding")
    else:
        bits = ExactBits(raw, count)
        bits.check_padding("effect_padding")
        value = bits.read(width)
        bits.finish()
    if row.get(column) is not None and row[column] != value:
        raise WireError("effect_small_value")
    return bool(value) if boolean else value


def checked_vector(row, value):
    check_typed_column(row, "value_str", "effect_transform_text")
    if row.get("value_str") is not None and not vector_text_matches(row["value_str"], value):
        raise WireError("effect_transform_text")
    return value


def transform(row):
    xyz = require_vector_double(row["raw_bits"], row["bit_count"], "effect_vector_width", "effect_vector_value")
    return checked_vector(row, xyz)


def ref(row):
    check_typed_column(row, "value_i64", "reference_projection")
    return row_reference(row)


def witness(i, row, value):
    """Never attach private payload bytes to a diagnostic, even under a corrupt label."""
    group, name, h = row.get("group_path") or "", row.get("field_name"), row.get("handle")
    try:
        result = {k: row[k] for k in FIELD_IDENTITY}
    except KeyError:
        result = {k: row.get(k) for k in FIELD_IDENTITY}
    result["physical_row_ordinal"] = i
    if (name in {"Subject", "UniqueId", "Rounds", "AbilityCastsThisRound", "BloomlineFlourishID"}
            or row.get("compatible_checksum") == 4121379640
            or (group.endswith("PlayerState_C") and h == 27 and row.get("bit_count") == 328)
            or (group.endswith("PlayerState_C") and h in (20, 23))
            or (group.endswith(".Comp_AbilityStatisticsReplicator_C") and h in (2, 3))
            or (group.endswith(".Bomb_CombatReportComponent_C") and h in (2, 4, 10, 11))):
        result.update(value=None, raw_bits_hex=None, redacted=True)
    else:
        result["value"] = value
        result["raw_bits_hex"] = raw_hex(row.get("raw_bits"))
    return result


def value_probe(names, crc, numbers, encode):
    """Use both the wire and its projection as independent evidence selectors."""
    import pyarrow as pa
    import pyarrow.compute as pc

    from .reader import match_labels

    named = match_labels("field_name", names)
    codes = pa.array(sorted(numbers), type=pa.int64())
    blobs = pa.array([encode(n) for n in numbers], type=pa.binary())

    def probe(batch):
        label = pc.or_kleene(named(batch), pc.equal(batch["compatible_checksum"], crc))
        typed = pc.is_in(batch["value_i64"], value_set=codes)
        wire = pc.is_in(batch["raw_bits"], value_set=blobs)
        return pc.and_kleene(label, pc.or_kleene(wire, typed))

    return probe


_MARKERS = ("packet_id", "field_name", "compatible_checksum", "value_i64", "raw_bits")


def markers(scan, names, checksums):
    """Keep conflicting names and checksums until both sets of wire values are known."""
    import pyarrow as pa
    import pyarrow.compute as pc

    codes = pa.array(checksums, pa.uint32())
    return scan.defer(names, mask=lambda b: pc.is_in(b["compatible_checksum"], value_set=codes), columns=_MARKERS)


@dataclass(slots=True)
class MarkedCalls:
    hits: dict[int, int]
    heads: set[str]
    reason: str

    def select(self, fields):
        import pyarrow as pa
        import pyarrow.compute as pc

        packets = pa.array(sorted(set(self.hits.values())), type=pa.uint32())
        # Materialize the entire packet. Neighbouring parameters can invalidate a hit.
        return fields(mask=lambda batch: pc.is_in(batch["packet_id"], value_set=packets))

    def runs(self, rows):
        remaining = set(self.hits)
        for run in split_calls(rows, self.heads):
            indices = remaining.intersection(i for i, _ in run)
            if indices:
                remaining.difference_update(indices)
                yield run
        if remaining:
            raise WireError(self.reason)


def marked_calls(source, probe, heads, *, reason, selected=None):
    candidates = source.fields(columns=_MARKERS, mask=probe) if selected is None else selected.where(probe)
    hits = {i: r["packet_id"] for i, r in candidates}
    return MarkedCalls(hits, heads, reason) if hits else None


def call_streams(source, *plans):
    """Read independent packet selections in order, deferring only later streams."""
    from .reader import FieldScan

    scan = FieldScan(source)
    select = scan.fields
    streams = []
    for plan in plans:
        if plan is None:
            streams.append(())
        else:
            streams.append(plan.runs(plan.select(select)))
            select = scan.defer
    return streams


def rotation(row):
    """Compressed rotator preserving present-axis ordering and float32 projection."""
    data = ExactBits(row["raw_bits"], row["bit_count"])
    if row["bit_count"] not in (3, 19, 35, 51):
        raise WireError("location_rotation_width")
    data.check_padding("location_rotation_width")
    axes = []
    for _ in range(3):
        present = data.read(1)
        angle = data.read(16) if present else 0
        if present and angle == 0:
            raise WireError("location_rotation_zero")
        axes.append(angle * (360 / 65536))
    data.finish()
    label = row.get("value_str")
    if label is not None:
        try:
            if (not label.startswith("rot(") or not label.endswith(")") or
                    struct.pack("<fff", *map(float, label[4:-1].split(","))) != struct.pack("<fff", *axes)):
                raise ValueError
        except (ValueError, OverflowError, struct.error) as exc:
            raise WireError("location_rotation_text") from exc
    return tuple(axes)
