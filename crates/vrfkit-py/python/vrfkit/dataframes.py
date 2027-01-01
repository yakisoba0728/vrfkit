"""In-process replay columns for Python 3.11+.

    from vrfkit.dataframes import ReplayData, parse_events, parse_match, parse_ticks

    poses = parse_ticks(source, fields=["time_ms", "player", "x", "y"])
    kills = parse_events(source, "kills", as_format="pandas")
    match = parse_match(source, sample_hz=12)
    con = match.to_duckdb()

Paths and byte buffers follow the SDK input policy. Importing this module
requires no DataFrame library. The companion vrfkit-tools package supplies
the JSON, gzip and exported-directory adapters, also available independently
as vrfkit_tools.dataframes without the native extension.

Ticks are actual observations ordered by time and local player number.
Round numbers are one-based. Source numbers and gameplay_events preserve
the original wire numbering. Missing measurements are None.
"""
from __future__ import annotations

from collections.abc import Iterable, Mapping
from importlib import import_module
from pathlib import Path
from typing import Any, Literal

from . import MAX_INPUT_BYTES, _input, _native

__all__ = [
    "MatchFrames", "ReplayData", "list_event_tables", "list_tick_fields",
    "parse_events", "parse_match", "parse_ticks",
]

Format = Literal["columns", "pyarrow", "polars", "pandas"]
list_tick_fields = _native.list_tick_fields
list_event_tables = _native.list_event_tables
_TICKS = tuple(list_tick_fields())
_EVENTS = tuple(list_event_tables())
_FORMATS = ("columns", "pyarrow", "polars", "pandas")


def _read(source, fields, kinds, hz):
    document = isinstance(source, Mapping) or isinstance(source, str) and source.lstrip().startswith("{")
    if not document:
        data = _input(source, MAX_INPUT_BYTES)
        if isinstance(data, bytes):
            document = data.startswith(b"\x1f\x8b") or data.lstrip().startswith(b"{")
            suffix = "_bytes"
        else:
            path = Path(data)
            document = path.suffix.lower() in (".json", ".gz", ".vrfview") or path.is_dir()
            suffix = ""
    if document:
        try:
            from vrfkit_tools import dataframes
        except ModuleNotFoundError as exc:
            if exc.name != "vrfkit_tools":
                raise
            raise ImportError("Install vrfkit-tools for JSON and Parquet sources") from None
        if fields is None:
            return dataframes.parse_events(source, kinds)
        if not kinds:
            return {"ticks": dataframes.parse_ticks(source, fields, hz)}
        return dataframes.parse_match(source, hz)
    if fields is None:
        return getattr(_native, "parse_events_columns" + suffix)(data, kinds=kinds)
    if not kinds:
        return {"ticks": getattr(_native, "parse_ticks_columns" + suffix)(data, sample_hz=hz, fields=fields)}
    return getattr(_native, "parse_match_columns" + suffix)(data, sample_hz=hz)


def _select(names, available) -> tuple[str, ...]:
    if names is None:
        return tuple(available)
    if isinstance(names, str):
        names = (names,)
    result = []
    for name in names:
        if not isinstance(name, str) or name not in available:
            raise ValueError("unknown tick field or event table")
        if name in result:
            raise ValueError("duplicate tick field or event table")
        result.append(name)
    return tuple(result)


def _rate(hz: int) -> int:
    if type(hz) is not int or not 0 <= hz <= 1000:
        raise ValueError("sample_hz must be an integer from 0 through 1000")
    return hz


def _optional(name):
    try:
        return import_module(name)
    except ModuleNotFoundError as exc:
        if exc.name != name:
            raise
    raise ImportError(f"Install {name} to use this DataFrame backend")


# Explicit types also keep an empty table or a completely unknown column
# joinable with the same table from another replay.
_FLOATS = frozenset("x y z yaw pitch hp armor amount taken vector_x vector_y vector_z seconds".split())
_BOOLS = frozenset("alive has_spike lethal headshot wallbang zoomed active".split())
_TEXT = frozenset("team agent weapon attack winner result kind hit_region site primary sidearm "
                  "armor_type reward_name effect_agent".split())


def _schema(data, integer, number, flag, text):
    return {key: number if key in _FLOATS else flag if key in _BOOLS else text if key in _TEXT else integer
            for key in data}


def _converter(as_format: Format):
    if as_format == "columns":
        return lambda data: data
    if as_format not in _FORMATS:
        raise ValueError("as_format must be columns, pyarrow, polars or pandas")
    lib = _optional(as_format)

    if as_format == "pyarrow":
        def arrow(data):
            types = _schema(data, lib.int64(), lib.float64(), lib.bool_(), lib.string())
            return lib.table(data, schema=lib.schema(types))
        return arrow
    if as_format == "polars":
        def polars(data):
            types = _schema(data, lib.Int64, lib.Float64, lib.Boolean, lib.String)
            return lib.DataFrame(data, schema=types)
        return polars

    def pandas(data):
        types = _schema(data, "Int64", "Float64", "boolean", "string")
        return lib.DataFrame({name: lib.array(values, dtype=types[name]) for name, values in data.items()})
    return pandas


def _columns(table) -> dict[str, list]:
    if isinstance(table, dict):
        return table
    if hasattr(table, "to_pydict"):
        return table.to_pydict()
    if hasattr(table, "get_column"):
        return table.to_dict(as_series=False)
    return table.to_dict(orient="list")


class MatchFrames(dict[str, Any]):
    """Named tables accessible as match.kills or match["kills"]."""

    def __getattr__(self, name: str) -> Any:
        if name in self:
            return self[name]
        raise AttributeError(name)

    def _convert(self, fmt: Format) -> MatchFrames:
        convert = _converter(fmt)
        return MatchFrames((key, convert(_columns(value))) for key, value in self.items())

    def to_columns(self) -> MatchFrames:
        """Return Python lists, sharing any tables already in column form."""
        return self._convert("columns")

    def to_pyarrow(self) -> MatchFrames:
        """Build Arrow tables, including typed empty columns."""
        return self._convert("pyarrow")

    def to_polars(self) -> MatchFrames:
        """Build Polars DataFrames without requiring Arrow."""
        return self._convert("polars")

    def to_pandas(self) -> MatchFrames:
        """Build pandas DataFrames with nullable scalar types."""
        return self._convert("pandas")

    def to_duckdb(self, con=None):
        """Register views in a connection, creating an in-memory one if omitted.

        Plain columns use DuckDB list parameters and do not require PyArrow.
        """
        if con is None:
            con = _optional("duckdb").connect(":memory:")
        for name, table in self.items():
            if isinstance(table, dict):
                types = _schema(table, "BIGINT", "DOUBLE", "BOOLEAN", "VARCHAR")
                # Cast empty and all-null lists explicitly. Values are always
                # bound parameters, including labels obtained from a replay.
                fields = []
                for key, kind in types.items():
                    identifier = key.replace('"', '""')
                    fields.append(f'unnest(?::{kind}[]) AS "{identifier}"')
                table = con.sql("SELECT " + ", ".join(fields), params=list(table.values()))
            con.register(name, table)
        return con


class ReplayData:
    """Bind a source for repeated queries. Accessing a table caches one full match."""

    def __init__(self, source, sample_hz: int = 12):
        self.source = source
        self.sample_hz = _rate(sample_hz)
        self._frames: MatchFrames | None = None

    def parse_ticks(self, fields=None, sample_hz=None, as_format: Format = "columns"):
        hz = self.sample_hz if sample_hz is None else _rate(sample_hz)
        if self._frames is not None and hz == self.sample_hz:
            names = _select(fields, _TICKS)
            return _converter(as_format)({name: self._frames.ticks[name] for name in names})
        return parse_ticks(self.source, fields, hz, as_format)

    def parse_events(self, kind=None, as_format: Format = "columns"):
        if self._frames is None:
            return parse_events(self.source, kind, as_format)
        return _event_result(self._frames, kind, _select(kind, _EVENTS), _converter(as_format))

    def parse_match(self) -> MatchFrames:
        if self._frames is None:
            self._frames = parse_match(self.source, self.sample_hz)
        return self._frames

    def __getattr__(self, name):
        if name in _EVENTS or name in ("ticks", "to_columns", "to_pyarrow", "to_polars", "to_pandas", "to_duckdb"):
            return getattr(self.parse_match(), name)
        raise AttributeError(name)


def _event_result(tables, kind, names, convert):
    if isinstance(kind, str):
        return convert(tables[kind])
    return MatchFrames((name, convert(tables[name])) for name in names)


def parse_ticks(source, fields: Iterable[str] | None = None, sample_hz: int = 12,
                as_format: Format = "columns") -> Any:
    """Read selected tick columns, preserving request order. Zero Hz keeps all poses."""
    names = _select(fields, _TICKS)
    convert = _converter(as_format)
    return convert(_read(source, names, (), _rate(sample_hz))["ticks"])


def parse_events(source, kind: str | Iterable[str] | None = None, as_format: Format = "columns") -> Any:
    """Read one event table, or return named tables for an iterable or None."""
    names = _select(kind, _EVENTS)
    convert = _converter(as_format)
    return _event_result(_read(source, None, names, 12), kind, names, convert)


def parse_match(source, sample_hz: int = 12, as_format: Format = "columns") -> MatchFrames:
    """Read ticks and all event tables in a single replay decode."""
    convert = _converter(as_format)
    tables = _read(source, _TICKS, tuple(_EVENTS), _rate(sample_hz))
    return MatchFrames((name, convert(data)) for name, data in tables.items())
