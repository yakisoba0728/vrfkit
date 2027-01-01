"""Dispatch documents, exports, replay bytes and paths to the selected decoder."""
from __future__ import annotations

import gzip
import io
import os
import shutil
import subprocess
import time
import zlib
from collections.abc import Mapping
from importlib import import_module
from pathlib import Path

from .events import _game_view, _viewer

_MAX_DOCUMENT = 512 << 20
_MAX_STDERR = 64 << 10
_CLI_TIMEOUT = 120


def _native():
    try:
        return import_module("vrfkit._native")
    except ModuleNotFoundError as exc:
        if exc.name not in ("vrfkit", "vrfkit._native"):
            raise
    return None


def _json(raw: bytes | bytearray) -> dict:
    from ..parquet._io import loads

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
    from ..core.process import managed_process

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


def _document(doc, fields, kinds, hz, *, backend="document"):
    try:
        if doc.get("format") == "vrfview" or "tracks" in doc:
            if doc.get("version", 1) != 1 or doc.get("format", "vrfview") != "vrfview":
                raise ValueError("unsupported vrfview document")
            view = doc
            projection = "vrfview"
        elif doc.get("schema_version", 1) == 1 and ("deaths" in doc or "rounds" in doc and "players" in doc):
            view = _game_view(doc)
            projection = "gameplay"
        else:
            raise ValueError("expected a vrfview or gameplay v1 document")
        return _viewer(view, fields, kinds, hz), backend, projection
    except (AttributeError, IndexError, KeyError, TypeError, OverflowError):
        pass
    raise ValueError("invalid replay document structure")


def read_columns(source, fields, kinds, hz, backend):
    """Return the requested tables, actual decoder and projection used."""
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
            from .exports import _parquet

            return _parquet(path, fields, kinds, hz), "parquet", "parquet"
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
    return result, "native", "native"
