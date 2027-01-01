"""Columnar replay data, with no required third-party imports.

    from vrfkit_tools.dataframes import parse_match, parse_ticks
    xy = parse_ticks(source, ["time_ms", "player", "x", "y"], sample_hz=12)
    match = parse_match(source)
    kills = match.to_polars().kills
    con = match.to_duckdb()

A source can be a replay path, replay bytes (native SDK), a vrfview v1 or
gameplay v1 mapping, JSON text/bytes, a JSON or gzip file, or an export
directory. Parquet input requires PyArrow. For replay paths, backend="auto"
uses vrfkit._native when available and the vrfkit executable on PATH otherwise.
Choose "native" or "cli" to require that decoder. Raw replay bytes require
"native" or "auto". Documents and exports are read directly.

The CLI tries vrfview, then retries once with gameplay only for missing
roster or movement evidence. Both attempts share a 120 second deadline.
Each can produce up to 512 MiB of JSON and 64 KiB of diagnostics.
The gameplay report can omit round starts and spike events outside played
rounds that the SDK can recover from the event stream.
Empty columns do not establish absence. MatchFrames.provenance records the
backend, projection and evidence excluded by the format, without input paths.

Rows use replay-local player numbers. Round intervals include start_ms and
exclude end_ms. The one-based viewer round_number is distinct from the
original source_number. Movement is ordered by (time_ms, player). Sampling
retains observed poses, never interpolates, and cannot restore discarded
samples. Zero requests every distinct timestamp. Unknown values stay None.

Only the native gameplay_events table mirrors stream_gameplay in physical
order, with source round numbers and actor NetGUIDs. Documents and exports
supply the events they contain. Gameplay reports omit movement and shots.
Economy distinguishes credit changes, live loadouts and reward observations.
"""
from __future__ import annotations

from collections.abc import Iterable
from typing import Any, Literal, NamedTuple

from ._frames import _EVENTS, _TICKS
from ._frames.convert import Format as Format
from ._frames.convert import _columns, _converter, _optional, _rate, _schema, _select
from ._frames.sources import read_columns as _read_columns

__all__ = [
    "FrameProvenance", "MatchFrames", "ReplayData", "list_event_tables", "list_tick_fields",
    "parse_events", "parse_match", "parse_ticks",
]

Backend = Literal["auto", "native", "cli"]
Columns = dict[str, list]


def list_tick_fields() -> list[str]:
    """Return tick columns in their default order."""
    return list(_TICKS)


def list_event_tables() -> list[str]:
    """Return the supported event table names."""
    return list(_EVENTS)


def _backend(backend: Backend) -> Backend:
    if backend not in ("auto", "native", "cli"):
        raise ValueError("backend must be auto, native or cli")
    return backend


class FrameProvenance(NamedTuple):
    """How named tables were obtained. Coverage of individual rows can vary."""

    backend: Literal["native", "cli", "document", "parquet"]
    projection: Literal["native", "vrfview", "gameplay", "parquet"]
    omitted_evidence: tuple[str, ...] = ()


class MatchFrames(dict[str, Any]):
    """Named tables accessible as match.kills or match["kills"], with separate provenance."""

    provenance: FrameProvenance | None = None

    def __getattr__(self, name: str) -> Any:
        if name in self:
            return self[name]
        raise AttributeError(name)

    def _project(self, names, convert) -> MatchFrames:
        result = MatchFrames((name, convert(self[name])) for name in names)
        result.provenance = self.provenance
        return result

    def _convert(self, fmt: Format) -> MatchFrames:
        convert = _converter(fmt)
        return self._project(self, lambda table: convert(_columns(table)))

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

    def __init__(self, source, sample_hz: int = 12, *, backend: Backend = "auto"):
        self.source = source
        self.sample_hz = _rate(sample_hz)
        self.backend = _backend(backend)
        self._frames: MatchFrames | None = None

    def parse_ticks(self, fields=None, sample_hz=None, as_format: Format = "columns"):
        hz = self.sample_hz if sample_hz is None else _rate(sample_hz)
        if self._frames is not None and hz == self.sample_hz:
            names = _select(fields, _TICKS)
            return _converter(as_format)({name: self._frames.ticks[name] for name in names})
        return parse_ticks(self.source, fields, hz, as_format, backend=self.backend)

    def parse_events(self, kind=None, as_format: Format = "columns"):
        if self._frames is None:
            return parse_events(self.source, kind, as_format, backend=self.backend)
        return _event_result(self._frames, kind, _select(kind, _EVENTS), _converter(as_format))

    def parse_match(self) -> MatchFrames:
        if self._frames is None:
            self._frames = parse_match(self.source, self.sample_hz, backend=self.backend)
        return self._frames

    def __getattr__(self, name):
        if name in _EVENTS or name in (
            "ticks", "provenance", "to_columns", "to_pyarrow", "to_polars", "to_pandas", "to_duckdb",
        ):
            return getattr(self.parse_match(), name)
        raise AttributeError(name)


def _read(source, fields, kinds, hz, backend) -> MatchFrames:
    data, decoder, projection = _read_columns(source, fields, kinds, hz, backend)
    omitted: tuple[str, ...] = ()
    if projection == "vrfview":
        omitted = ("native_event_stream",)
    elif projection == "gameplay":
        omitted = ("native_event_stream", "movement", "shots", "unplayed_round_starts", "unplayed_spike_events")
    tables = MatchFrames(data)
    tables.provenance = FrameProvenance(decoder, projection, omitted)
    return tables


def _event_result(tables, kind, names, convert):
    if isinstance(kind, str):
        return convert(tables[kind])
    return tables._project(names, convert)


def parse_ticks(source, fields: Iterable[str] | None = None, sample_hz: int = 12,
                as_format: Format = "columns", *, backend: Backend = "auto") -> Any:
    """Read selected tick columns, preserving request order. Zero Hz keeps all poses."""
    names = _select(fields, _TICKS)
    convert = _converter(as_format)
    return convert(_read(source, names, (), _rate(sample_hz), _backend(backend))["ticks"])


def parse_events(source, kind: str | Iterable[str] | None = None, as_format: Format = "columns", *,
                 backend: Backend = "auto") -> Any:
    """Read one event table, or return named tables for an iterable or None."""
    names = _select(kind, _EVENTS)
    convert = _converter(as_format)
    return _event_result(_read(source, None, names, 12, _backend(backend)), kind, names, convert)


def parse_match(source, sample_hz: int = 12, as_format: Format = "columns", *,
                backend: Backend = "auto") -> MatchFrames:
    """Read ticks and all event tables. See result.provenance for the selected projection."""
    convert = _converter(as_format)
    tables = _read(source, _TICKS, tuple(_EVENTS), _rate(sample_hz), _backend(backend))
    return tables if as_format == "columns" else tables._project(tables, convert)
