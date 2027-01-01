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

import gzip
import heapq
import io
import os
import shutil
import subprocess
import time
import zlib
from bisect import bisect_right
from collections.abc import Iterable, Mapping
from importlib import import_module
from operator import itemgetter
from pathlib import Path
from typing import Any, Literal, NamedTuple

__all__ = [
    "FrameProvenance", "MatchFrames", "ReplayData", "list_event_tables", "list_tick_fields",
    "parse_events", "parse_match", "parse_ticks",
]

Format = Literal["columns", "pyarrow", "polars", "pandas"]
Backend = Literal["auto", "native", "cli"]
Columns = dict[str, list]
_TICKS = ("time_ms", "round_number", "player", "team", "agent", "x", "y", "z", "yaw", "pitch",
          "alive", "hp", "armor", "weapon", "has_spike")
_WHERE = ("time_ms", "round_number")
_XYZ = ("x", "y", "z")
_IMPACT = ("weapon", "hit_region", "headshot", "zoomed", "wallbang", *_XYZ)
_EVENTS = {
    "rounds": ("round_number", "source_number", "start_ms", "end_ms", "live_ms", "post_ms",
               "attack", "winner", "result"),
    "kills": (*_WHERE, "killer", "victim", *_IMPACT),
    "damage": (*_WHERE, "attacker", "victim", "amount", "taken", "credit", "lethal", *_IMPACT),
    "shots": (*_WHERE, "player", "weapon", "projectile_count", "ammo", "burst", *_XYZ,
              "vector_x", "vector_y", "vector_z"),
    "spike_events": (*_WHERE, "kind", "player", "site", *_XYZ, "end_ms", "active", "seconds", "section"),
    "economy": (*_WHERE, "player", "kind", "credits", "primary", "sidearm", "armor_type",
                "reward_name", "instances"),
    "players": ("player", "team", "agent"),
    "gameplay_events": ("ordinal", "time_ms", "kind", "round_number", "killer_net_guid",
                        "victim_net_guid", "character_net_guid", "completed_round", "phase",
                        "player", "target", "weapon", "end_ms", "slot", "effect_agent"),
}
_SPIKE = {"plant", "planting", "defuse", "defusing", "explode", "carry", "drop", "progress", "fuse"}
_FORMATS = ("columns", "pyarrow", "polars", "pandas")
_MAX_DOCUMENT = 512 << 20
_MAX_STDERR = 64 << 10
_CLI_TIMEOUT = 120


def list_tick_fields() -> list[str]:
    """Return tick columns in their default order."""
    return list(_TICKS)


def list_event_tables() -> list[str]:
    """Return the supported event table names."""
    return list(_EVENTS)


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


def _backend(backend: Backend) -> Backend:
    if backend not in ("auto", "native", "cli"):
        raise ValueError("backend must be auto, native or cli")
    return backend


def _optional(name):
    try:
        return import_module(name)
    except ModuleNotFoundError as exc:
        if exc.name != name:
            raise
    raise ImportError(f"Install {name} to use this DataFrame backend")


def _native():
    try:
        return import_module("vrfkit._native")
    except ModuleNotFoundError as exc:
        if exc.name not in ("vrfkit", "vrfkit._native"):
            raise
    return None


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


def _json(raw: bytes | bytearray) -> dict:
    from .parquet._io import loads

    try:
        if raw.startswith(b"\x1f\x8b"):
            with gzip.GzipFile(fileobj=io.BytesIO(raw)) as compressed:
                raw = compressed.read(_MAX_DOCUMENT + 1)
        if len(raw) <= _MAX_DOCUMENT:
            document = loads(raw)
            if isinstance(document, dict):
                return document
    except (ValueError, OSError, EOFError, zlib.error):
        pass
    raise ValueError("invalid or oversized replay document")


def _file(path: Path) -> bytes:
    try:
        if path.is_file():
            with path.open("rb") as f:
                raw = f.read(_MAX_DOCUMENT + 1)
            if len(raw) <= _MAX_DOCUMENT:
                return raw
    except OSError:
        pass
    raise ValueError("replay document unavailable or oversized")


def _read_block(stream, data: bytearray, limit: int) -> bool:
    block = stream.read(min(64 << 10, limit + 1 - len(data)))
    if len(data) + len(block) > limit:
        raise OverflowError
    data.extend(block)
    return bool(block)


def _remaining(deadline):
    remaining = deadline - time.monotonic()
    if remaining <= 0:
        raise TimeoutError
    return remaining


def _drain_windows(pipes, deadline):
    # Windows selectors accept sockets only. An inherited pipe handle must
    # not make cleanup wait for a reader blocked past the process deadline.
    from queue import Empty, SimpleQueue
    from threading import Thread

    done = SimpleQueue()

    def drain(*pipe):
        try:
            while _read_block(*pipe):
                pass
        except Exception as exc:
            done.put(exc)
        else:
            done.put(None)

    for pipe in pipes:
        Thread(target=drain, args=pipe, daemon=True).start()
    try:
        for _ in pipes:
            error = done.get(timeout=_remaining(deadline))
            if error is not None:
                raise error
    except Empty:
        raise TimeoutError


def _drain_posix(pipes, deadline):
    import selectors

    with selectors.DefaultSelector() as ready:
        for stream, data, limit in pipes:
            ready.register(stream, selectors.EVENT_READ, (data, limit))
        while ready.get_map():
            events = ready.select(_remaining(deadline))
            if not events:
                raise TimeoutError
            for key, _ in events:
                if not _read_block(key.fileobj, *key.data):
                    ready.unregister(key.fileobj)


def _run_cli(command, deadline):
    from .core.process import managed_process

    _remaining(deadline)
    with managed_process(
        command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, bufsize=0
    ) as child:
        stdout, stderr = bytearray(), bytearray()
        pipes = ((child.stdout, stdout, _MAX_DOCUMENT), (child.stderr, stderr, _MAX_STDERR))
        drain = _drain_windows if os.name == "nt" else _drain_posix
        drain(pipes, deadline)
        code = child.wait(timeout=_remaining(deadline))
        return subprocess.CompletedProcess(command, code, stdout, stderr)


def _cli(path: Path, hz: int) -> dict:
    command = shutil.which("vrfkit")
    if not command:
        raise ImportError("The CLI backend requires vrfkit on PATH. The native backend requires vrfkit-py.")
    deadline = time.monotonic() + _CLI_TIMEOUT

    def run(*args):
        return _run_cli([command, *args, "--", os.fspath(path)], deadline)

    message = "vrfkit could not produce a replay document"
    try:
        result = run("vrfview", "--sample-hz", str(hz))
        # Event-only files have no viewer bundle. Only these two explicit
        # outcomes permit the same CLI's sparse gameplay projection.
        if result.returncode and result.stderr.strip() in (
            b"error: no players with verified roster identities",
            b"error: no finite movement for unambiguous player bodies",
        ):
            del result
            result = run("gameplay", "--json")
    except (TimeoutError, subprocess.TimeoutExpired):
        message = "vrfkit CLI timed out"
    except OverflowError:
        message = "vrfkit CLI output exceeds the size limit"
    except (OSError, subprocess.SubprocessError):
        pass
    else:
        if not result.returncode:
            return _json(result.stdout)
    # TimeoutExpired and launch errors may include private arguments.
    raise ValueError(message)


def _source_path(source):
    # Do not expose paths through chained path protocol or stat errors.
    try:
        name = os.fsdecode(os.fspath(source))
        if name and "\x00" not in name:
            path = Path(name)
            return path, path.is_dir()
    except MemoryError:
        raise
    except Exception:
        pass
    raise ValueError("invalid replay path")


def _read(source, fields, kinds, hz, backend):
    if isinstance(source, Mapping):
        return _document(source, fields, kinds, hz)
    if isinstance(source, str) and source.lstrip().startswith("{"):
        return _document(_json(source.encode()), fields, kinds, hz)
    if isinstance(source, (bytes, bytearray, memoryview)):
        with memoryview(source) as buffer:
            if buffer.nbytes > _MAX_DOCUMENT:
                raise ValueError("oversized replay input")
            data = source if type(source) is bytes else buffer.tobytes()
        if data.startswith(b"\x1f\x8b") or data.lstrip().startswith(b"{"):
            return _document(_json(data), fields, kinds, hz)
        suffix = "_bytes"
    else:
        path, directory = _source_path(source)
        if directory:
            tables = MatchFrames(_parquet(path, fields, kinds, hz))
            tables.provenance = FrameProvenance("parquet", "parquet")
            return tables
        if path.suffix.lower() in (".json", ".gz", ".vrfview"):
            return _document(_json(_file(path)), fields, kinds, hz)
        data, suffix = str(path), ""
    if backend == "cli" and suffix:
        raise ValueError("the CLI backend requires a replay path")
    native = None if backend == "cli" else _native()
    if native is None:
        if suffix:
            raise ImportError("Reading replay bytes requires vrfkit-py")
        if backend == "native":
            raise ImportError("The native backend requires vrfkit-py")
        return _document(_cli(path, hz), fields, kinds, hz, backend="cli")
    if fields is None:
        result = getattr(native, "parse_events_columns" + suffix)(data, kinds=kinds)
    elif not kinds:
        result = {"ticks": getattr(native, "parse_ticks_columns" + suffix)(data, sample_hz=hz, fields=fields)}
    else:
        result = getattr(native, "parse_match_columns" + suffix)(data, sample_hz=hz)
    tables = MatchFrames(result)
    tables.provenance = FrameProvenance("native", "native")
    return tables


def _rows(document, name):
    values = document.get(name, ())
    if not isinstance(values, (list, tuple)) or any(not isinstance(row, Mapping) for row in values):
        raise ValueError("expected a list of replay records")
    return values


def _time(value):
    if type(value) is not int or not 0 <= value < (1 << 63):
        raise ValueError("invalid replay clock or local identifier")
    return value


def _number(value):
    if type(value) not in (float, int) or not -2**53 < value < 2**53:
        raise ValueError("invalid replay coordinate or reading")
    return float(value)


def _first(*values):
    return next((v for v in values if v is not None), None)


def _empty(columns):
    return {key: [] for key in columns}


def _append(table, **data):
    for key, column in table.items():
        column.append(data.get(key))


def _point(value):
    if value is None:
        return (None, None, None)
    if not isinstance(value, (list, tuple)) or len(value) != 3:
        raise ValueError("expected a three-dimensional replay point")
    return tuple(_number(v) if v is not None else None for v in value)


def _rounds(view):
    result = []
    for i, row in enumerate(_rows(view, "rounds"), 1):
        start, end = _time(row.get("start")), row.get("end")
        if end is not None and _time(end) <= start:
            raise ValueError("empty or reversed replay round")
        if result:
            prior = result[-1]
            if prior["end_ms"] is None:
                prior["end_ms"] = start
            if start <= prior["start_ms"] or start < prior["end_ms"]:
                raise ValueError("overlapping replay rounds")
        result.append(dict(round_number=_time(row.get("number", i)), source_number=row.get("sourceNumber"),
                           start_ms=start, end_ms=end, live_ms=row.get("live"), post_ms=row.get("post"),
                           attack=row.get("attack"), winner=row.get("winner"), result=row.get("result")))
    return result


def _round_at(rounds, ms):
    return _interval(rounds, ms)[1]


def _interval(rounds, ms):
    if ms is not None:
        i = bisect_right(rounds, ms, key=itemgetter("start_ms"))
        if i:
            row = rounds[i - 1]
            if row["end_ms"] is not None and ms >= row["end_ms"]:
                return row["end_ms"], {}
            return row["start_ms"], row
    return 0, {}


def _poses(track):
    samples = track.get("samples", ())
    if not isinstance(samples, (list, tuple)) or len(samples) % 6:
        raise ValueError("expected six values per movement sample")
    prior = None
    for i in range(0, len(samples), 6):
        ms = _time(samples[i])
        if prior is not None:
            if ms < prior[0]:
                raise ValueError("unordered movement track")
            if ms != prior[0]:
                yield prior
        xyz = map(_number, samples[i + 1:i + 4])
        angles = (None if v is None else _number(v) for v in samples[i + 4:i + 6])
        prior = (ms, *xyz, *angles)
    if prior is not None:
        yield prior


def _sample(poses, hz, boundaries):
    """First pose per time bin plus endpoints and both sides of each transition."""
    if hz in (0, 1000):
        yield from poses
        return
    previous, keep = None, True
    for pose in poses:
        if previous is not None:
            a, b = previous[0], pose[0]
            transition = (b - a > 1000 or bisect_right(boundaries, a) != bisect_right(boundaries, b)
                          or sum((pose[i] - previous[i]) ** 2 for i in (1, 2, 3)) >= 250_000)
            if keep or transition:
                yield previous
            keep = transition or a * hz // 1000 != b * hz // 1000
        previous = pose
    if previous is not None:
        yield previous


def _track(track, hz, boundaries):
    player = _time(track.get("p"))
    for ms, *pose in _sample(_poses(track), hz, boundaries):
        yield ms, player, *pose


def _tick_table(view, rounds, players, fields, hz):
    columns = _empty(fields)
    selected = [(_TICKS.index(key), values) for key, values in columns.items()]
    tracks = _rows(view, "tracks")
    if not tracks or not selected:
        return columns
    source_hz = (view.get("provenance") or {}).get("sampleHz")
    if source_hz and _rate(source_hz) <= hz:
        hz = 0
    boundaries = [r[k] for r in rounds for k in ("start_ms", "live_ms", "post_ms", "end_ms")
                  if r[k] is not None]
    boundaries.extend(view.get("boundaries", ()))
    changes = []
    for state in _rows(view, "states"):
        if any(key in state for key in ("hp", "armor", "weapon", "alive", "has_spike")):
            changes.append((_time(state.get("t")), 1, state))
    for row in _rows(view, "events"):
        kind = row.get("kind")
        if kind in ("kill", "revive"):
            boundaries.append(_time(row.get("t")))
        if kind in ("kill", "revive", "carry", "drop", "plant", "defuse", "explode"):
            changes.append((_time(row.get("t")), 2, row))
    lanes, seen = [], set()
    for track in tracks:
        player = _time(track.get("p"))
        if player in seen or player not in players:
            raise ValueError("duplicate track or unknown player")
        seen.add(player)
        resets = [_time(t) for key in ("cuts", "gaps") for t in track.get(key, ())]
        changes.extend((ms, 0, {"p": player}) for ms in resets)
        lanes.append(_track(track, hz, sorted(boundaries + resets)))

    changes.sort(key=itemgetter(0, 1))
    cursor = 0
    state, previous, spike = {}, None, None
    for ms, player, x, y, z, yaw, pitch in heapq.merge(*lanes):
        start, current = _interval(rounds, ms)
        if previous != start:
            state, previous, spike = {}, start, None
        while cursor < len(changes) and changes[cursor][0] <= ms:
            time, priority, row = changes[cursor]
            cursor += 1
            if time < start:
                continue
            p = row.get("p")
            if priority == 0:
                state.pop(p, None)
            elif priority == 1:
                value = state.setdefault(_time(p), {})
                if "hp" in row:
                    hp = None if row["hp"] is None else _number(row["hp"])
                    value.update(hp=hp, alive=None if hp is None else hp > 0)
                if "armor" in row:
                    value["armor"] = None if row["armor"] is None else _number(row["armor"])
                for name in ("weapon", "alive", "has_spike"):
                    if name in row:
                        value[name] = row[name]
            elif row["kind"] in ("kill", "revive"):
                revive = row["kind"] == "revive"
                target = p if revive else row.get("target")
                if target is not None:
                    value = state.setdefault(_time(target), {})
                    value["alive"] = revive
                    if revive or value.get("hp") != 0:
                        value["hp"] = None
            else:
                spike = row
        info, value = players[player], state.get(player, {})
        carried = value.get("has_spike")
        if spike is not None:
            end = spike.get("end")
            carried = (None if end is not None and ms >= _time(end)
                       else spike["kind"] == "carry" and spike.get("p") == player)
        tick = (ms, current.get("round_number"), player, info.get("team"), info.get("agent"),
                x, y, z, yaw, pitch, value.get("alive"), value.get("hp"), value.get("armor"),
                value.get("weapon"), carried)
        for index, column in selected:
            column.append(tick[index])
    return columns


def _viewer(view, fields, kinds, hz):
    tables = {name: _empty(_EVENTS[name]) for name in kinds}
    players = {}
    for item in _rows(view, "players"):
        player = _time(item.get("id"))
        if player in players:
            raise ValueError("duplicate player in roster")
        players[player] = item
        if "players" in tables:
            _append(tables["players"], player=player, team=item.get("team"), agent=item.get("agent"))
    rounds = _rounds(view)
    if "rounds" in tables:
        for row in rounds:
            _append(tables["rounds"], **row)
    if fields is not None:
        tables["ticks"] = _tick_table(view, rounds, players, fields, hz)
    if "economy" in tables:
        economy = [dict(time_ms=s["t"], player=s["p"], credits=s["credits"], kind="credits")
                   for s in _rows(view, "states") if "credits" in s]
        for r in _rows(view, "rounds"):
            for kit in _rows(r, "loadouts"):
                economy.append(dict(time_ms=r.get("live"), player=kit["p"], primary=kit.get("primary"),
                                    sidearm=kit.get("sidearm"), armor_type=kit.get("armorType"), kind="loadout"))
        economy.extend(_rows(view, "economy"))
        for row in sorted(economy, key=lambda r: r.get("time_ms") or 0):
            number = _round_at(rounds, row.get("time_ms")).get("round_number")
            _append(tables["economy"], **{"round_number": number, **row})

    stream = tables.get("gameplay_events")
    if stream is not None and "gameplay_events" in view:
        for row in _rows(view, "gameplay_events"):
            _append(stream, **row)
        stream = None
    for ordinal, row in enumerate(_rows(view, "events")):
        ms, kind, p = _time(row.get("t")), row.get("kind"), row.get("p")
        common = dict(time_ms=ms, round_number=_round_at(rounds, ms).get("round_number"))
        if stream is not None:
            _append(stream, **common, ordinal=ordinal, kind=kind, player=p, target=row.get("target"),
                    weapon=row.get("weapon"), end_ms=row.get("end"), slot=row.get("slot"),
                    effect_agent=row.get("effectAgent"))
        name = "spike_events" if kind in _SPIKE else {"kill": "kills", "damage": "damage", "shot": "shots"}.get(kind)
        if name not in tables:
            continue
        x, y, z = _point(row.get("at"))
        common.update(x=x, y=y, z=z, weapon=row.get("weapon"))
        if name == "spike_events":
            _append(tables[name], **common, kind=kind, player=p, site=row.get("site"), end_ms=row.get("end"),
                    active=row.get("active"), seconds=row.get("seconds"), section=row.get("section"))
        elif name == "shots":
            vx, vy, vz = _point(row.get("vector"))
            _append(tables[name], **common, player=p, projectile_count=row.get("projectileCount"),
                    ammo=row.get("ammo"), burst=row.get("burst"), vector_x=vx, vector_y=vy, vector_z=vz)
        else:
            common.update(victim=row.get("target"), hit_region=row.get("hitRegion"), headshot=row.get("head"),
                          zoomed=row.get("zoomed"), wallbang=row.get("wallbang"))
            if name == "kills":
                _append(tables[name], **common, killer=p)
            else:
                _append(tables[name], **common, attacker=p, amount=row.get("amount"), taken=row.get("taken"),
                        credit=row.get("credit"), lethal=row.get("lethal"))
    return tables


def _roster(items, conflicts=()):
    """Keep only public labels. Body conflicts never imply an identity."""
    players, states, bodies = [], {}, {}
    blocked = set(conflicts)
    for i, row in enumerate(items, 1):
        local = _time(row.get("id", i))
        players.append(dict(id=local, team=row.get("team"), agent=row.get("agent")))
        state = row.get("actor_net_guid")
        if state is not None and states.setdefault(_time(state), local) != local:
            raise ValueError("duplicate player state")
        for body in (*row.get("character_net_guids", ()), row.get("character_net_guid")):
            if body and bodies.setdefault(_time(body), local) != local:
                blocked.add(body)
    for body in blocked:
        bodies.pop(body, None)
    return players, states, bodies


def _game_rounds(records, bodies):
    rounds, events = [], []
    for i, row in enumerate(records):
        start = _first(row.get("open_ms"), row.get("reset_ms"), row.get("native_start_ms"), row.get("start_ms"))
        rounds.append(dict(number=row.get("round_ordinal", i) + 1, sourceNumber=row.get("round_number"),
                           start=start, end=row.get("next_open_ms"), live=row.get("buy_end_ms"),
                           post=row.get("post_round_ms"), attack=row.get("attacker_team"),
                           winner=row.get("winning_team"), result=row.get("result")))
        for kind in ("plant", "defuse", "explode"):
            ms = row.get(kind + "_ms")
            if ms is not None:
                actor = {"plant": "planter_guid", "defuse": "defuser_guid"}.get(kind)
                event = dict(t=_time(ms), kind=kind, p=bodies.get(row.get(actor)))
                if kind == "plant":
                    site = row.get("plant_site")
                    event.update(site={0: "A", 1: "B", 2: "C"}.get(site, site),
                                 at=[row.get("plant_" + k) for k in _XYZ])
                events.append(event)
    return rounds, events


def _custody(rows, states, bodies):
    for row in rows:
        holder = row.get("holder_kind")
        p = states.get(row.get("carrier_player_state_guid"), bodies.get(row.get("carrier_pawn_guid")))
        if holder == "loose" or holder in ("player", "proxy") and p is not None:
            yield dict(t=_time(row.get("from_ms")), p=p, kind="drop" if holder == "loose" else "carry",
                       end=row.get("to_ms"))


def _region(value):
    return {0: "normal", 1: "head", 2: "legs"}.get(value)


def _game_view(doc):
    players, states, bodies = _roster(_rows(doc, "players"), doc.get("conflicting_bodies", ()))
    records = _rows(doc, "rounds")
    rounds, events = _game_rounds(records, bodies)
    events.extend(_custody(_rows(doc, "custody"), states, bodies))
    stream = []
    for row in records:
        start = row.get("native_start_ms")
        if start is not None:
            stream.append(dict(time_ms=start, kind="round_started", round_number=row.get("round_number")))
        for kind, key in (("spike_planted", "plant_ms"), ("spike_defused", "defuse_ms"),
                          ("spike_exploded", "explode_ms")):
            if row.get(key) is not None:
                stream.append(dict(time_ms=row[key], kind=kind))

    def resolve(identity):
        if identity.get("status", "resolved") != "resolved":
            return None
        player = states.get(identity.get("player_state_ref"))
        pawn = identity.get("pawn_ref")
        if pawn and (pawn in conflicts or bodies.get(pawn, player) != player):
            return None
        return player

    conflicts = set(doc.get("conflicting_bodies", ()))
    observations = _rows(doc, "kill_data")
    for i, death in enumerate(_rows(doc, "deaths")):
        killer, victim = death.get("killer") or {}, death.get("victim") or {}
        ms = _time(death.get("time_ms"))
        event = dict(t=ms, kind="kill", p=resolve(killer), target=resolve(victim))
        stream.append(dict(ordinal=death.get("event_row_ordinal"), time_ms=ms, kind="character_death",
                           killer_net_guid=killer.get("pawn_ref"), victim_net_guid=victim.get("pawn_ref")))
        index = death.get("observation_index")
        if death.get("kill_data_status") == "matched" and type(index) is int and 0 <= index < len(observations):
            obs = observations[index]
            if obs.get("matched_death") == i:
                region = _region(obs.get("damage_region"))
                event.update(hitRegion=region, head=None if region is None else region == "head")
                if obs.get("damage_taken") is not None:
                    events.append(dict(event, kind="damage", t=obs.get("time_ms", ms),
                                       taken=obs["damage_taken"], lethal=True))
        events.append(event)
    rewards = [dict(time_ms=row.get("first_ms"), player=states.get(row.get("player_state_net_guid")),
                    kind="reward", reward_name=row.get("reward_name"), instances=row.get("instances"))
               for row in _rows(doc, "rewards")]
    return dict(players=players, rounds=rounds, events=sorted(events, key=itemgetter("t")),
                gameplay_events=sorted(stream, key=itemgetter("time_ms")), economy=rewards)


def _document(doc, fields, kinds, hz, *, backend="document"):
    try:
        if doc.get("format") == "vrfview" or "tracks" in doc:
            if doc.get("version", 1) != 1 or doc.get("format", "vrfview") != "vrfview":
                raise ValueError("unsupported vrfview document")
            view = doc
            provenance = FrameProvenance(backend, "vrfview", ("native_event_stream",))
        elif doc.get("schema_version", 1) == 1 and ("deaths" in doc or "rounds" in doc and "players" in doc):
            view = _game_view(doc)
            provenance = FrameProvenance(backend, "gameplay", (
                "native_event_stream", "movement", "shots", "unplayed_round_starts", "unplayed_spike_events",
            ))
        else:
            raise ValueError("expected a vrfview or gameplay v1 document")
        tables = MatchFrames(_viewer(view, fields, kinds, hz))
        tables.provenance = provenance
        return tables
    except (AttributeError, IndexError, KeyError, TypeError, OverflowError):
        pass
    raise ValueError("invalid replay document structure")


_GROUPS = {
    "roundStarted": "round_started", "characterDeath": "character_death",
    "spikePlanted": "spike_planted", "spikeDefused": "spike_defused", "spikeExploded": "spike_exploded",
    "characterUltimateUsed": "character_ultimate_used", "switchTeams": "switch_teams",
}


def _export_events(source, bodies):
    from .parquet.events import EVENT_FIELDS, event_issue

    stream, starts, events = [], [], []
    if source.has("events"):
        for ordinal, row in source.events(columns=(*EVENT_FIELDS, "time2"), required=("group", "time1")):
            group = row["group"]
            if group not in _GROUPS:
                continue
            if "raw_payload" in row and event_issue(row, group):
                raise ValueError("invalid exported event")
            ms, a, b = _time(row["time1"]), row.get("word0"), row.get("word1")
            item = dict(ordinal=ordinal, kind=_GROUPS[group], time_ms=ms)
            if group == "roundStarted":
                starts.append(dict(start_ms=ms, round_number=a))
                item["round_number"] = a
            elif group == "characterDeath":
                item.update(killer_net_guid=a, victim_net_guid=b)
                events.append(dict(t=ms, kind="kill", p=bodies.get(a), target=bodies.get(b)))
            elif group == "characterUltimateUsed":
                item["character_net_guid"] = a
            elif group == "switchTeams":
                item["completed_round"] = a
            else:
                kind = {"spikePlanted": "plant", "spikeDefused": "defuse", "spikeExploded": "explode"}[group]
                events.append(dict(kind=kind, t=ms))
            stream.append(item)
    starts.sort(key=itemgetter("start_ms"))
    return stream, starts, events


def _export_rounds(source, stream, starts):
    """Use full round evidence when present, or just the observed phase clocks."""
    from .extract import rounds
    from .parquet.life_stream import CACHES

    named, phases = False, []
    for _, row in source.fields([rounds.PHASE, *rounds.NAMED_CALLS]):
        if row["field_name"] in rounds.NAMED_CALLS:
            named = True
            continue
        code = row.get("value_i64")
        # Preserve repeated and unknown phase bytes just like round_phase_event.
        if (row.get("group_path") not in CACHES or row.get("object_net_guid") is not None
                or row.get("compatible_checksum") != 3954716686 or type(code) is not int
                or not 0 <= code <= 255 or row.get("bit_count") != 8 or row.get("raw_bits") != bytes([code])):
            raise ValueError("invalid exported round phase")
        ms = _time(row["time_ms"])
        stream.append(dict(kind="round_phase_observed", time_ms=ms, phase=code))
        if code in rounds.PHASES:
            if code == 2 or not phases:
                phases.append(dict(open_ms=ms))
            phases[-1].setdefault(rounds.PHASES[code], ms)
    # The two exported tables have no common physical row ordinal.
    stream.sort(key=itemgetter("time_ms"))
    for ordinal, row in enumerate(stream):
        row["ordinal"] = ordinal
    if named:
        return rounds.build(source).records or starts
    if not phases:
        return starts
    for row in starts:
        i = bisect_right(phases, row["start_ms"], key=itemgetter("open_ms"))
        if i:
            phases[i - 1].update(native_start_ms=row["start_ms"], round_number=row["round_number"])
    return [row for row in phases if "start_ms" in row or "native_start_ms" in row] or starts


def _export_end(source):
    """Viewer intervals end after the last observation, even at the file duration."""
    from .parquet import projected_file

    end = _time(source.info.get("duration_ms") or 0)
    for name, column in (("fields", "time_ms"), ("movement", "time_ms"), ("events", "time1")):
        if not source.has(name):
            continue
        with projected_file(source.table(name), [column]) as reader:
            index = reader.schema_arrow.names.index(column)
            for i in range(reader.metadata.num_row_groups):
                stats = reader.metadata.row_group(i).column(index).statistics
                if stats is not None and stats.has_min_max:
                    last = stats.max
                else:
                    from pyarrow.compute import max as maximum
                    last = maximum(reader.read_row_group(i, columns=[column])[column]).as_py()
                if last is not None:
                    end = max(end, _time(last) + 1)
    return end


def _linked_players(roster):
    """Recover missing manifest rows only from reciprocal state/body references."""
    from .parquet.roster import PLAYER_STATE, SPAWN

    players = []
    for state in sorted(roster.states):
        bodies = set()
        for _, _, _, pawn in roster.history.get((state, SPAWN), ()):
            if pawn and any(v == state for _, _, _, v in roster.history.get((pawn, PLAYER_STATE), ())):
                bodies.add(pawn)
        if bodies:
            players.append(dict(actor_net_guid=state, character_net_guids=sorted(bodies)))
    return players


def _export_lives(life, view, states, bodies):
    from .parquet import life_stream

    resets = {}
    for item in life.calls():
        if item["status"] != "decoded":
            continue
        ms = item["time_ms"]
        view["boundaries"].append(ms)
        if item["function"] not in (life_stream.RAISE, life_stream.RESET):
            continue
        target = item["target"]
        p = states.get(target["player_state_net_guid"])
        body = target["character_net_guid"]
        if p is None or p != bodies.get(body):
            continue
        if item["function"] == life_stream.RAISE:
            view["events"].append(dict(t=ms, kind="revive", p=p))
        else:
            coords = (*item["translation"], item["yaw_degrees"], 0.0)
            resets.setdefault(p, {})[ms, item["packet_id"]] = (body, coords)
    return resets


def _valid_pose(coords):
    x, y, z, *_ = coords
    return (None not in (x, y, z) and all(v is None or -2**53 < v < 2**53 for v in coords)
            and not (-52000 <= x <= -48000 and -51900 <= z <= -47900))


def _export_tracks(source, bodies, resets, roster):
    """Correct movement in (time, packet, file) order, retaining life boundaries."""
    columns = ("time_ms", "packet_id", "character_net_guid", "pos_x", "pos_y", "pos_z", "yaw", "pitch")
    required = ("time_ms", "character_net_guid", "pos_x", "pos_y", "pos_z")
    clocks = {p: sorted(rows) for p, rows in resets.items()}
    lanes, first = {}, {}
    for _, row in source.records("movement", columns, required=required):
        body = _time(row["character_net_guid"])
        if not body:
            continue
        p = bodies.get(body)
        if p is None:
            continue
        ms, packet = _time(row["time_ms"]), _time(row.get("packet_id", 0))
        coords = tuple(row.get(k) for k in columns[3:])
        valid = _valid_pose(coords)
        if p in clocks:
            times = clocks[p]
            i = bisect_right(times, (ms, packet))
            if i < len(times) and times[i][0] == ms:
                continue  # Superseded by a later reset in the same millisecond.
            if i:
                key = (p, times[i - 1])
                if key not in first or (ms, packet) < first[key][:2]:
                    first[key] = (ms, packet, body, valid)
        if valid:
            lane = lanes.setdefault(p, {})
            if ms not in lane or packet >= lane[ms][0]:
                lane[ms] = (packet, body, coords)

    # Only the first observation of each life can confirm its reset pose.
    for (p, clock), (ms, packet, body, valid) in first.items():
        t, seq = clock
        pawn, pose = resets[p][clock]
        if (valid and body == pawn and 0 < ms - t <= 480 and _valid_pose(pose)
                and roster.actors.at(body, dict(time_ms=ms, packet_id=packet))):
            lanes[p][t] = (seq, body, pose)
    tracks = []
    for p, lane in lanes.items():
        times = sorted(lane)
        cuts = {t for t, _ in clocks.get(p, ()) if t > times[0]}
        samples, previous = [], None
        for t in times:
            _, body, coords = lane[t]
            if previous is not None and previous != body:
                cuts.add(t)
            samples.extend((t, *coords))
            previous = body
        lane.clear()
        tracks.append(dict(p=p, samples=samples, cuts=sorted(cuts)))
    return tracks


def _export_combat(source, roster, states, bodies, classes, view, *, shots, damage, vitals):
    from .parquet import combat_stream, location_effects
    from .parquet.equippable_table import EQUIPPABLE_BY_PATH
    from .wire import WireError

    def weapon(path):
        return EQUIPPABLE_BY_PATH.get(path, (None,))[0]

    def count(value):
        # Some wire versions store these byte counts as integral floats.
        if value is not None and 0 <= value <= 255 and int(value) == value:
            return int(value)
        return None

    if damage or vitals:
        for hit in combat_stream.hits(source, roster):
            args = hit["parameters"]
            if args is None:
                continue
            pawn, t = hit["actor_net_guid"], hit["time_ms"]
            target = bodies.get(pawn)
            if target is None:
                continue
            if vitals:
                for change in args.get("LifeChangeEvents", ()):
                    key, owner = roster.registry.get(change["ChangedComponent"], (None, None))
                    if key == "HealthDamageSection" and owner == pawn:
                        view["states"].append(dict(t=t, p=target, hp=change["LifeResult"]))
            if damage:
                region = _region(args.get("RegionalDamage"))
                taken = args.get("DamageTaken")
                view["events"].append(dict(
                    kind="damage", t=t, p=states.get(args.get("DamagerPlayerState")), target=target,
                    weapon=weapon(classes.get(args.get("EquippableUsed"))), amount=args.get("DamageDealt"),
                    taken=taken if taken is not None and taken >= 0 else None,
                    lethal=args.get("bDamageKilledTarget"), credit=states.get(args.get("KillCreditPlayerState")),
                    at=args.get("DamageImpactLocation"), hitRegion=region,
                    head=None if region is None else region == "head",
                    zoomed=args.get("bEquippableUsedZoomed"), wallbang=args.get("bIsWallPenetration")))
    if shots:
        reader = location_effects.Decoder(roster)
        rows = source.fields(groups=[location_effects.CNC],
                             prefixes=tuple(k + "." for k in location_effects.COMMANDS))
        for run in location_effects.grouped(rows, source.build):
            try:
                event, _, status = reader.inspect(run)
            except WireError:
                continue
            firing = event.get("firing")
            if status == "verified" and firing:
                view["events"].append(dict(
                    kind="shot", t=run[0][1]["time_ms"], p=states.get(firing["player_state_net_guid"]),
                    weapon=weapon(firing["weapon_class"]), projectileCount=firing["projectile_count"],
                    ammo=count(firing["ammo_remaining"]), burst=count(firing["burst_shot_number"]),
                    at=event["position"],
                    vector=next(iter(firing["attack_vectors"]), None)))


def _export_objective(source, roster, bodies, view):
    from .parquet import spike_calls as bomb
    from .parquet.parameters import scalar
    from .parquet.spike_clock import TIMER
    from .wire import WireError

    reader = bomb.Decoder(roster)
    rows = source.fields([bomb.DEFUSER, bomb.PROGRESS, bomb.SECTION, TIMER], prefixes=[bomb.BEGIN + "."])
    for run in bomb.grouped(rows):
        _, row = run[0]
        name, t = row["field_name"], row["time_ms"]
        try:
            if name == TIMER:
                if (len(run) != 1 or row["group_path"] != bomb.BOMB or row["object_net_guid"] is not None
                        or row["handle"] != 15 or row["compatible_checksum"] != 513457490
                        or roster.declared.get(bomb.BOMB, {}).get(15) != (TIMER, 513457490)):
                    continue
                seconds = scalar(row, "d")
                if seconds >= 0 and row["value_f64"] is not None:
                    view["events"].append(dict(kind="fuse", t=t, seconds=seconds))
                continue
            decoded = reader.decode(run)
        except WireError:
            continue
        if decoded.get("function") == bomb.BEGIN:
            event = dict(kind="planting", p=bodies.get(decoded["character_net_guid"]))
        elif name == bomb.DEFUSER:
            actor = decoded["value"]
            event = dict(kind="defusing", p=bodies.get(actor), active=bool(actor))
        elif name == bomb.PROGRESS:
            event = dict(kind="progress", seconds=decoded["value"])
        elif name == bomb.SECTION:
            event = dict(kind="progress", section=decoded["value"])
        else:
            continue
        view["events"].append(dict(event, t=t))


def _export_armor(source, roster, bodies, view):
    """Join section life to one attached item and invalidate it on transfer."""
    from .parquet import armor_sections as sections, armor_wire as wire
    from .parquet.recovered_rpcs import Schema
    from .wire import WireError

    if not any(name == wire.SECTION for name, _ in roster.registry.values()):
        return
    schema = Schema.read(source, roster, wire.PATHS | sections.PATHS)
    reader = wire.Decoder(schema, roster.registry, roster.actors)
    history, pieces = [], {}
    for run in wire.grouped(source.fields(groups=[*wire.CACHES, wire.SECTION])):
        i, row = run[0]
        item = row["actor_net_guid"]
        try:
            event = reader.decode(run)
        except WireError:
            event = dict(kind="clear_owner")
        if "section_net_guid" in event:
            pieces.setdefault(item, set()).add(event["section_net_guid"])
        history.append((row["time_ms"], i, item, event["kind"], event.get("character_net_guid"), event.get("value")))
    for run in sections.grouped(source.fields(sections.NAMES)):
        try:
            event = sections.decode(reader, run)
        except WireError:
            continue
        if piece := event["armor"]:
            row = run[0][1]
            item = piece["item_net_guid"]
            pieces.setdefault(item, set()).add(piece["section_net_guid"])
            history.append((row["time_ms"], event["array_row_ordinal"], item, "damage",
                            row["actor_net_guid"], piece["life"]))

    owners, equipped, early, depleted = {}, {}, {}, {}
    for t, _, item, kind, body, value in sorted(history, key=itemgetter(0, 1)):
        if len(pieces.get(item, ())) != 1:
            continue
        owner = owners.get(item)
        if kind in ("clear_owner", "set_owner"):
            p = bodies.get(body) if kind == "set_owner" else None
            if owner and owner == (p, body):
                continue
            if owner:
                view["states"].append(dict(t=t, p=owner[0], armor=None))
                del owners[item], equipped[owner[0]]
            stamp, value = early.pop(item, (None, None))
            depleted.pop(item, None)
            if p is None:
                continue
            if p in equipped:
                owners.pop(equipped[p], None)
            equipped[p] = item
            owners[item] = (p, body)
            if stamp != t:
                value = None
        elif kind in ("set_life", "damage"):
            if not owner:
                if kind == "set_life":
                    early[item] = (t, value)
                continue
            p, pawn = owner
            if body is not None and body != pawn or value is None and depleted.get(item) == t:
                continue
        else:
            continue
        depleted[item] = t if value == 0 else None
        view["states"].append(dict(t=t, p=p, armor=value))


def _export_health(source, roster, bodies, view):
    """Read non-damage life changes from the wire and verify their typed companions."""
    from .parquet.combat_abilities import check_array
    from .parquet.damage_arrays import LIFE_KEYS, life
    from .parquet.damage_calls import BASE, CNC
    from .wire import WireError, same_coordinates

    slots = {"MulticastSectionLifeChange.LifeChangeEvents": 0,
             "MulticastNotifyHeal.LifeChangeBySection": 1,
             "MulticastNotifyOverhealDecay.LifeChangeBySection": 1}

    def apply(parent, children):
        label = parent["field_name"]
        method, name = label.split(".")
        slot = slots[label]
        actor, component = parent["actor_net_guid"], parent["object_net_guid"]
        p = bodies.get(actor)
        declared = roster.declared.get(BASE + ":" + method, {})
        route = roster.declared.get(CNC, {}).get(parent["handle"])
        if (p is None or parent["group_path"] != CNC or not route or route[0] != method
                or declared.get(slot) != (name, parent["compatible_checksum"])
                or roster.registry.get(component) != ("DamageHandlerComponent", actor)
                or not all(same_coordinates(child, parent) for child in children)):
            return
        try:
            check_array(parent, "invalid health projection", root=slot)
            changes = life(parent, method, slot, LIFE_KEYS, children, member=name)
        except WireError:
            return
        for change in changes:
            if roster.registry.get(change["ChangedComponent"]) == ("HealthDamageSection", actor):
                view["states"].append(dict(t=parent["time_ms"], p=p, hp=change["LifeResult"]))

    # Array children precede their parent in fields.parquet. Four sections
    # with four leaves each are the largest valid life change.
    children = []
    for _, row in source.fields(prefixes=tuple(slots)):
        if row["field_name"] in slots:
            apply(row, children)
            children = []
        elif len(children) <= 16:
            children.append(row)


def _export_states(source, roster, view, states, bodies, classes, fields, kinds):
    from .parquet import firing_context, team_state
    from .parquet.economy_fields import MONEY
    from .parquet.equippable_table import EQUIPPABLE_BY_PATH

    if "team" in fields or "players" in kinds:
        sides = {}
        for i, row in source.fields(groups=[team_state.TEAM]):
            p = states.get(row["actor_net_guid"])
            value = roster.teams.observe(i, row)
            if p is not None and value["status"] == "decoded":
                sides.setdefault(p, set()).add(team_state.NAMES[value["value"]].removesuffix("Team"))
        for item in view["players"]:
            labels = sides.get(item["id"])
            if labels and len(labels) == 1:
                item["team"] = next(iter(labels))
    if "weapon" in fields:
        equipment = firing_context.Equipment(roster)
        for i, row in source.fields([firing_context.EQUIP]):
            p = bodies.get(row["actor_net_guid"])
            item = equipment.observe(i, row)
            if p is not None and item and item["status"] == "decoded":
                label = EQUIPPABLE_BY_PATH.get(classes.get(item["value"]), (None,))[0]
                view["states"].append(dict(t=row["time_ms"], p=p, weapon=label))
    if "economy" in kinds:
        columns = ("time_ms", "actor_net_guid", "group_path", "field_name", "value_i64")
        for _, row in source.fields(["Money"], columns=columns):
            p = states.get(row["actor_net_guid"])
            if p is not None and row["group_path"] == MONEY:
                view["states"].append(dict(t=row["time_ms"], p=p, credits=row["value_i64"]))
    if "armor" in fields:
        _export_armor(source, roster, bodies, view)
    if "hp" in fields or "alive" in fields:
        _export_health(source, roster, bodies, view)
    _export_combat(source, roster, states, bodies, classes, view, shots="shots" in kinds,
                   damage="damage" in kinds, vitals="hp" in fields or "alive" in fields)


def _export_view(source, fields, kinds):
    from .extract import spike_carrier
    from .parquet.ability_classes import CHARACTER_CLASSES
    from .parquet.life_stream import Stream
    from .parquet.roster import Roster

    manifest = _rows(source.info, "players")
    complete = (source.info.get("replay_build") and all(source.has(k) for k in
                ("actors", "net_guids", "fields", "events")))
    roster, life, resets = None, None, {}
    if complete and (fields or not manifest or set(kinds) & {"players", "shots", "damage", "economy", "spike_events"}):
        roster = Roster.read(source)
        if fields or not manifest:
            # A single reference scan supplies both body links and life barriers.
            life = Stream(roster)
            for _ in life.references(source):
                pass
            if not manifest:
                manifest = _linked_players(roster)
    if not manifest and not complete and source.has("movement"):
        # A standalone movement table can identify tracks but cannot merge
        # bodies across lives. Allocate the same IDs for event-only queries.
        column = ("character_net_guid",)
        ids = dict.fromkeys(_time(r[column[0]]) for _, r in source.records("movement", column, required=column))
        manifest = [dict(character_net_guid=body) for body in ids if body]
    players, states, bodies = _roster(manifest, source.info.get("conflicting_bodies", ()))
    stream, starts, events = _export_events(source, bodies)
    records = _export_rounds(source, stream, starts) if complete else starts
    intervals, spikes = _game_rounds(records, bodies)
    if intervals:
        end = _export_end(source)
        if end > intervals[-1]["start"]:
            intervals[-1]["end"] = end
    # Round evidence can add planter, site and position to native events.
    lookup = {(e["t"], e["kind"]): e for e in spikes}
    for event in events:
        event.update(lookup.get((event["t"], event["kind"]), {}))
    boundaries = [e["time_ms"] for e in stream if e["kind"] in ("round_started", "round_phase_observed")]
    view = dict(players=players, tracks=[], rounds=intervals, states=[], events=events,
                boundaries=boundaries, gameplay_events=stream)
    if complete:
        classes, _ = source.names(actors=True)
        agents = {}
        for body, p in bodies.items():
            if agent := CHARACTER_CLASSES.get(classes.get(body)):
                agents.setdefault(p, set()).add(agent)
        for item in players:
            labels = agents.get(item["id"])
            if labels and len(labels) == 1:
                item["agent"] = next(iter(labels))
        if "has_spike" in fields or "spike_events" in kinds:
            events.extend(_custody(spike_carrier.build(source).records, states, bodies))
        if roster is not None:
            if "spike_events" in kinds:
                _export_objective(source, roster, bodies, view)
            if fields:
                resets = _export_lives(life, view, states, bodies)
            _export_states(source, roster, view, states, bodies, classes, fields, kinds)
    if fields and source.has("movement"):
        view["tracks"] = _export_tracks(source, bodies, resets, roster)
    events.sort(key=itemgetter("t"))
    return view


def _parquet(path, fields, kinds, hz):
    _optional("pyarrow")
    from .parquet import Export, projected_file

    try:
        source = Export.open(path, optional=True)
        requested = {name: _EVENTS[name] for name in kinds}
        if fields is not None:
            requested["ticks"] = fields
        if source.has("events") or source.has("movement"):
            view = _export_view(source, fields or (), kinds)
            result = _viewer(view, fields, kinds, hz)
        elif any(source.has(name) for name in (*_EVENTS, "ticks")):
            result = {name: _empty(cols) for name, cols in requested.items()}
        else:
            raise ValueError("expected a vrfkit export directory")
        # Also accept individual, already projected tables. Read only the
        # public columns, never the manifest's account or file metadata.
        for name, cols in requested.items():
            if not source.has(name):
                continue
            with projected_file(source.table(name)) as reader:
                selected = [k for k in cols if k in reader.schema_arrow.names]
                table = reader.read(columns=selected).to_pydict()
                result[name] = {k: table[k] if k in table else [None] * reader.metadata.num_rows for k in cols}
        return result
    except (OSError, ValueError, KeyError, TypeError, IndexError, OverflowError):
        pass
    raise ValueError("invalid or unreadable replay export")
