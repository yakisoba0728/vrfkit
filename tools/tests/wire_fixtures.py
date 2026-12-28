"""Wire fixtures constructed independently of the extractors."""
from __future__ import annotations

import json

import pyarrow as pa
import pyarrow.parquet as pq


def packed(*values: int) -> bytes:
    """UE IntPacked bytes for each value: 7 bits a byte, low bit = more follow."""
    out = bytearray()
    for value in values:
        if type(value) is not int or not 0 <= value <= 0xFFFFFFFF:
            raise ValueError("expected a u32 for IntPacked")
        while True:
            rest = value >> 7
            out.append(((value & 127) << 1) | bool(rest))
            if not rest:
                break
            value = rest
    return bytes(out)


class BitWriter:
    """LSB-first bit sink producing (bytes, bit_count) like an exported row."""

    def __init__(self):
        self.bits = []

    def __len__(self):
        return len(self.bits)

    def write(self, value, width):
        """Accept unsigned values or a negative value representable in two's complement."""
        if (type(width) is not int or width < 0 or not isinstance(value, int)
                or (value.bit_length() if value >= 0 else (~value).bit_length() + 1) > width):
            raise ValueError(f"{value!r} does not fit {width!r} bits")
        self.bits.extend((value >> i) & 1 for i in range(width))
        return self

    def packed(self, value):
        for byte in packed(value):
            self.write(byte, 8)
        return self

    def raw(self, payload: bytes, width: int):
        """The first `width` bits of `payload`, LSB first."""
        if type(width) is not int or not 0 <= width <= len(payload) * 8:
            raise ValueError("invalid raw bit width")
        self.bits.extend((payload[i // 8] >> (i % 8)) & 1 for i in range(width))
        return self

    def extend(self, other):
        self.bits.extend(other.bits)
        return self

    def to_bytes(self):
        out = bytearray((len(self.bits) + 7) // 8)
        for i, bit in enumerate(self.bits):
            out[i // 8] |= bit << (i % 8)
        return bytes(out), len(self.bits)


def pack_bits(*fields: tuple[int, int]) -> tuple[bytes, int]:
    """(value, width) pairs, LSB first, as (bytes, bit_count)."""
    out = BitWriter()
    for value, width in fields:
        out.write(value, width)
    return out.to_bytes()


def array(elements) -> tuple[bytes, int]:
    """A replicated dynamic array as (bytes, bit_count).

    Capacity (highest element index + 1), then per `(index, fields)` element
    its index + 1 and one `(handle + 1, width, payload)` leaf per field, each
    list closed by 0.
    """
    elements = list(elements)
    out = BitWriter().packed(max((index for index, _ in elements), default=-1) + 1)
    for index, fields in elements:
        if type(index) is not int or index < 0:
            raise ValueError("invalid array index")
        out.packed(index + 1)
        for handle, width, raw in fields:
            if type(handle) is not int or handle < 0:
                raise ValueError("invalid array handle")
            out.packed(handle + 1).packed(width).raw(raw, width)
        out.packed(0)
    return out.packed(0).to_bytes()


#: fields.parquet's columns as the extractors read them, names as plain strings.
ACTOR_SCHEMA = pa.schema([
    ("time_ms", pa.uint32()), ("packet_id", pa.uint32()), ("channel_index", pa.uint32()),
    ("actor_net_guid", pa.uint32()), ("event", pa.string()), ("class_path", pa.string()),
])
FIELD_SCHEMA = pa.schema([
    ("time_ms", pa.uint32()), ("packet_id", pa.uint32()), ("channel_index", pa.uint32()),
    ("actor_net_guid", pa.uint32()), ("object_net_guid", pa.uint32()),
    ("group_path", pa.string()), ("handle", pa.uint32()), ("field_name", pa.string()),
    ("compatible_checksum", pa.uint32()), ("bit_count", pa.uint32()), ("raw_bits", pa.binary()),
    ("value_i64", pa.int64()), ("value_f64", pa.float64()), ("value_bool", pa.bool_()),
    ("value_str", pa.string()),
])
CHECKPOINT_FIELD_SCHEMA = pa.schema(
    [("checkpoint_index", pa.uint32()), ("checkpoint_id", pa.string()), *FIELD_SCHEMA]
)
_CP = ("checkpoint_index", pa.uint32())
#: Export tables the kill extractors open that these fixtures leave empty.
EMPTY_TABLE_SCHEMAS = {
    "checkpoint_fields": CHECKPOINT_FIELD_SCHEMA,
    "net_guids": pa.schema([("net_guid", pa.uint32())]),
    "checkpoint_actors": pa.schema([_CP, ("actor_net_guid", pa.uint32())]),
    "checkpoint_net_guids": pa.schema([_CP, ("net_guid", pa.uint32())]),
    "checkpoint_export_groups": pa.schema([_CP, ("ordinal", pa.uint32()), ("group_path", pa.string())]),
    "checkpoint_export_fields": pa.schema([_CP, ("group_ordinal", pa.uint32()), ("handle", pa.uint32()),
                                           ("rendered_name", pa.string()),
                                           ("compatible_checksum", pa.uint32())]),
}


def actor_row(guid, path, ch, *, time_ms=5, packet_id=1, event="open"):
    return dict(actor_net_guid=guid, class_path=path, event=event, time_ms=time_ms,
                packet_id=packet_id, channel_index=ch)


def write_player_fields(root, players, rows, **manifest):
    """Start a player export in stable time and packet order."""
    roster = [{"actor_net_guid": p["ps"], "subject": p["subject"], "character_net_guid": p["pawn"],
               "character_net_guids": [p["pawn"]]} for p in players]
    info = {"replay_build": "++Ares-Core+release-test", **manifest, "players": roster}
    (root / "manifest.json").write_text(json.dumps(info), encoding="utf-8")
    write_ordered_fields(root, rows)


def write_ordered_fields(root, rows):
    ordered = sorted(rows, key=lambda r: (r["time_ms"], r["packet_id"]))
    pq.write_table(pa.Table.from_pylist(ordered, schema=FIELD_SCHEMA), root / "fields.parquet")


def write_round_events(root, events):
    pq.write_table(pa.table({
        "group": pa.array([e[0] for e in events], pa.string()),
        "time1": pa.array([e[1] for e in events], pa.uint32()),
        "word0": pa.array([e[2] for e in events], pa.uint32())}), root / "events.parquet")


def write_round_starts(root, events, switches=()):
    starts = [("roundStarted", t, n) for t, n in events]
    write_round_events(root, starts + [("switchTeams", t, None) for t in switches])


def write_guid_paths(root, *, actors=None, names=None, dictionary=False):
    for table, key, column, labels in (
        ("actors", "actor_net_guid", "class_path", actors),
        ("net_guids", "net_guid", "path", names),
    ):
        if labels is not None:
            paths = pa.array(list(labels.values()), pa.string() if dictionary else None)
            if dictionary:
                paths = paths.dictionary_encode()
            pq.write_table(pa.table({key: pa.array(list(labels), pa.uint32()), column: paths}),
                           root / f"{table}.parquet")


def write_checkpoint_declarations(root, groups, fields):
    """Write the coordinates shared by both checkpoint declaration tables."""
    index = ("path_name_index", pa.uint32())
    for name, rows, extra in (
        ("checkpoint_export_groups", groups, [index, ("declared_slots", pa.uint32())]),
        ("checkpoint_export_fields", fields, [index]),
    ):
        schema = pa.schema([*EMPTY_TABLE_SCHEMAS[name], *extra])
        pq.write_table(pa.Table.from_pylist(rows, schema=schema), root / f"{name}.parquet")


def write_empty_tables(root) -> None:
    for name, schema in EMPTY_TABLE_SCHEMAS.items():
        pq.write_table(pa.Table.from_pylist([], schema=schema), root / f"{name}.parquet")


def field_schema(columns, *, required=()):
    """Project field types in fixture order with explicit non-null columns."""
    columns, required = tuple(columns), set(required)
    if missing := required.difference(columns):
        raise ValueError(f"missing required field columns {missing}")
    return pa.schema([FIELD_SCHEMA.field(name).with_nullable(name not in required) for name in columns])


def field_row(defaults=(), **kw) -> dict:
    """A fields.parquet row: every column null unless `defaults` or `kw` sets it."""
    row = {**dict.fromkeys(FIELD_SCHEMA.names), **dict(defaults), **kw}
    if extra := row.keys() - CHECKPOINT_FIELD_SCHEMA.names:
        raise ValueError(f"unknown field columns {extra}")
    return row


def conflicting_integer_overlays(row):
    """Other typed columns invalidate either an integer or a raw-only fallback."""
    n = row["value_i64"]
    for value in (n, None):
        for column, other in (("value_bool", True), ("value_bool", False),
                              ("value_f64", 0.), ("value_f64", float(n)),
                              ("value_str", ""), ("value_str", str(n))):
            yield dict(row, value_i64=value, **{column: other})


def rpc_key_aliases(rows):
    """One nonintegral-typed coordinate in an otherwise unchanged RPC."""
    for i in {0, len(rows) - 1}:
        row = rows[i]
        for key in ("time_ms", "packet_id", "actor_net_guid", "object_net_guid", "channel_index",
                    "handle", "compatible_checksum"):
            if row.get(key) is not None:
                alias = dict(row, **{key: float(row[key])})
                yield (i, key), [*rows[:i], alias, *rows[i + 1:]]


def malformed_windows(row):
    """Keep the encoded size or value while changing one Parquet column's type."""
    raw = row["raw_bits"]
    yield dict(row, raw_bits=list(raw))
    yield dict(row, raw_bits="x" * len(raw))
    yield dict(row, bit_count=float(row["bit_count"]))
