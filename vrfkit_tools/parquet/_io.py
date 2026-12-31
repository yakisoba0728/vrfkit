"""Strict JSON, provenance checks and same-filesystem transactional publication."""
from __future__ import annotations

import hashlib
import json
import math
import os
import shutil
import stat
import tempfile
from collections.abc import Callable, Iterable, Iterator, Mapping
from contextlib import ExitStack, contextmanager
from contextvars import ContextVar
from functools import partial
from pathlib import Path
from typing import Any
from unicodedata import normalize

from ..core.json_io import exceeds_json_depth
from ..wire import InputError

MAIN = ("manifest.json", "actors.parquet", "fields.parquet", "events.parquet", "net_guids.parquet")
CHECKPOINTS = tuple("checkpoint_" + table + ".parquet" for table in
                    ("actors", "fields", "net_guids", "export_groups", "export_fields", "blocks", "guid_entries"))
INPUTS = (*MAIN, "movement.parquet", "partials.parquet", *CHECKPOINTS)
PACKAGE = Path(__file__).resolve().parents[1]
PathArg = str | os.PathLike[str]
Guard = Callable[[], None]
_CANCEL = ContextVar("vrfkit_cancel", default=None)


@contextmanager
def arrow_errors():
    """Keep Arrow diagnostics, including filenames and raw values, off the CLI."""
    from pyarrow import ArrowException

    try:
        yield
    except MemoryError:
        raise
    except ArrowException:
        raise InputError("unreadable columnar data") from None


def check_cancel() -> None:
    probe = _CANCEL.get()
    if probe is not None and probe():
        from concurrent.futures import CancelledError

        raise CancelledError("report cancelled")


@contextmanager
def cancellation(cancel=None, cancel_file=None):
    """Scope the cooperative cancellation test to the running operation."""
    parent = _CANCEL.get()
    callback = getattr(cancel, "is_set", cancel)
    if callback is not None and not callable(callback):
        raise InputError("cancel must be a callable or event")
    marker = Path(cancel_file) if cancel_file is not None else None

    def requested():
        return ((parent is not None and parent()) or (callback is not None and callback())
                or (marker is not None and os.path.lexists(marker)))

    token = _CANCEL.set(requested if parent or callback is not None or marker is not None else None)
    try:
        check_cancel()
        yield
    finally:
        _CANCEL.reset(token)


def _object(pairs: list[tuple[str, Any]]) -> dict:
    result = dict(pairs)
    if len(result) != len(pairs):
        raise InputError("duplicate JSON key")
    return result


def _number(value: str) -> float:
    parsed = float(value)
    if not math.isfinite(parsed):
        raise InputError("nonfinite JSON number")
    return parsed


def _signed_int(token: str):
    return -0.0 if token == "-0" else int(token)


_NESTING_LIMIT = 512
_DECODER = json.JSONDecoder(object_pairs_hook=_object, parse_constant=_number, parse_float=_number)
_SIGNED_DECODER = json.JSONDecoder(object_pairs_hook=_object, parse_constant=_number, parse_float=_number,
                                   parse_int=_signed_int)
_COMPACT = json.JSONEncoder(allow_nan=False, ensure_ascii=True, separators=(",", ":"))


def loads(raw: str | bytes, *, preserve_negative_zero=False) -> Any:
    try:
        text = raw.decode("utf-8") if isinstance(raw, (bytes, bytearray)) else raw
        if not isinstance(text, str):
            raise InputError("expected JSON text")
        if exceeds_json_depth(text, _NESTING_LIMIT):
            raise InputError("excessive JSON nesting")
        decoder = _SIGNED_DECODER if preserve_negative_zero and "-0" in text else _DECODER
        return decoder.decode(text)
    except InputError:
        raise
    except (RecursionError, ValueError):
        # Includes oversized integer tokens as well as encoding and syntax failures.
        raise InputError("invalid JSON") from None


def encoded(obj: Any, *, pretty: bool = False) -> bytes:
    text = (json.dumps(obj, allow_nan=False, ensure_ascii=True, indent=2, sort_keys=True)
            if pretty else _COMPACT.encode(obj))
    return (text + "\n").encode()


def _document(data: bytes) -> dict:
    result = loads(data)
    if not isinstance(result, dict):
        raise InputError("expected a JSON object")
    return result


def read_document(path: Path) -> dict:
    require_file(path)
    return _document(path.read_bytes())


def manifest(root: PathArg) -> dict:
    return read_document(Path(root) / "manifest.json")


class ManifestReader:
    """Reuse a protected input spelling only while the manifest bytes agree."""

    def __init__(self):
        self._data = self._source = None

    def _parse(self, data):
        info = _document(data)
        # Capture the value separately. A producer can modify its own info dict.
        self._data, self._source = data, info.get("source_file")
        return info

    def read(self, root: Path, *, optional: bool = False) -> dict:
        path = root / "manifest.json"
        if optional and not exists(path):
            return {}
        require_file(path)
        return self._parse(path.read_bytes())

    def replay_source(self, data: bytes):
        if data != self._data:
            self._parse(data)
        return self._source


def _stat(path: Path) -> os.stat_result | None:
    try:
        info = path.lstat()
    except FileNotFoundError:
        return None
    if stat.S_ISLNK(info.st_mode) or getattr(info, "st_file_attributes", 0) & 0x400:
        raise InputError("symbolic links and reparse points are not supported")
    return info


def exists(path: Path) -> bool:
    return _stat(path) is not None


def _regular(info: os.stat_result | None) -> bool:
    return info is not None and stat.S_ISREG(info.st_mode)


def require_file(path: Path) -> None:
    if not _regular(_stat(path)):
        raise InputError("expected a regular input file")


def check_path(path: Path) -> Path:
    """Validate components before resolving '..', including broken links."""
    for item in (*reversed(path.parents), path):
        _stat(item)
    return path.resolve()


def digest(path: Path) -> str:
    require_file(path)
    with path.open("rb") as source:
        if _CANCEL.get() is not None:
            seal = hashlib.sha256()
            while True:
                check_cancel()
                chunk = source.read(1 << 20)
                if not chunk:
                    return seal.hexdigest()
                seal.update(chunk)
        return hashlib.file_digest(source, "sha256").hexdigest()


def hashes(folder: Path, names: Iterable[str]) -> dict[str, str]:
    return {name: digest(folder / name) for name in sorted(names)}


def source_hashes() -> dict[str, str]:
    """Canonical relative paths cover installed data as well as Python code."""
    paths = []
    pending = [PACKAGE]
    while pending:
        path = pending.pop()
        info = _stat(path)
        if info is None:
            raise InputError("package changed during read")
        if stat.S_ISDIR(info.st_mode):
            pending.extend(path.iterdir())
            continue
        relative = path.relative_to(PACKAGE)
        if not _regular(info) or info.st_nlink != 1:
            raise InputError("invalid package entry")
        if "__pycache__" in relative.parts:
            if path.suffix.lower() in {".so", ".pyd", ".py", ".pyo", ".pyw", ".dll", ".dylib"}:
                raise InputError("unexpected cached executable")
            continue
        if path.suffix.lower() in {".pyc", ".pyo", ".so", ".pyd", ".dll", ".dylib"}:
            raise InputError("unexpected compiled package artifact")
        paths.append(relative.as_posix())
    return hashes(PACKAGE, paths)


def check_hashes(folder: Path, expected: Mapping[str, str]) -> None:
    if hashes(folder, expected) != expected:
        raise InputError("evidence changed during extraction")


def check_tree(folder: Path, expected: Mapping[str, str]) -> None:
    """Refuse extra outputs, linked ancestors, or a changed receipt before renaming a report."""
    entries = {Path(name) for name in expected}
    allowed = {parent for path in entries for parent in path.parents}
    pending, actual = [folder], set()
    while pending:
        path = pending.pop()
        info = _stat(path)
        if info is None:
            raise InputError("report changed before publication")
        relative = path.relative_to(folder)
        if stat.S_ISDIR(info.st_mode):
            if relative not in allowed:
                raise InputError("unexpected report subdirectory")
            pending.extend(path.iterdir())
        elif not _regular(info) or relative not in entries or info.st_nlink != 1:
            raise InputError("unexpected report file")
        else:
            actual.add(relative)
    if actual != entries:
        raise InputError("incomplete report")
    check_hashes(folder, expected)


def write_document(path: Path, data: Mapping) -> str:
    """Bind a JSON output to the bytes produced in memory, even if the stage changes."""
    payload = encoded(data, pretty=True)
    checksum = hashlib.sha256(payload).hexdigest()
    with path.open("xb") as handle:
        if handle.write(payload) != len(payload):
            raise InputError("incomplete JSON output")
    if digest(path) != checksum:
        raise InputError("JSON output changed during write")
    return checksum


@contextmanager
def stream_writers(folder: Path, names: Iterable[str]):
    """Write interleaved evidence directly to a private stage, including empty streams."""
    counts: dict[str, int] = {}
    outputs: dict[str, str] = {}
    writers = {}
    with ExitStack() as stack:
        for name in names:
            if not name.isidentifier() or name in writers:
                raise InputError("invalid stream name")
            target = folder / (name + ".ndjson")
            writers[name] = stack.enter_context(target.open("xb")), hashlib.sha256()
            counts[name] = 0

        def append(name: str, record: dict) -> None:
            if name not in writers or not isinstance(record, dict):
                raise InputError("expected a stream record")
            if counts[name] % 1024 == 0:
                check_cancel()
            output, seal = writers[name]
            line = encoded(record)
            if output.write(line) != len(line):
                raise InputError("incomplete stream record")
            seal.update(line)
            counts[name] += 1

        yield {name: partial(append, name) for name in writers}, counts, outputs
    outputs.update({name + ".ndjson": seal.hexdigest() for name, (_, seal) in writers.items()})
    check_hashes(folder, outputs)


def write_streams(folder: Path, streams: Mapping[str, Iterable[dict]]) -> tuple[dict, dict]:
    with stream_writers(folder, streams) as (writers, counts, outputs):
        for name, records in streams.items():
            append = writers[name]
            for record in records:
                append(record)
    return counts, outputs


REPLAY_MAGIC = bytes.fromhex("ddeff443")


def file_stamp(path: Path) -> tuple[int, ...]:
    info = _stat(path)
    if not _regular(info):
        raise InputError("expected a regular file")
    return info.st_dev, info.st_ino, info.st_size, info.st_mtime_ns, info.st_ctime_ns


def generation(root: Path, names: Iterable[str]) -> dict:
    return {name: file_stamp(root / name) if exists(root / name) else None for name in names}


def _protect_replay(root: Path, destination: Path, replay_source) -> None:
    if destination.name.lower().endswith((".vrf", ".replay")):
        raise InputError("cannot overwrite a replay")
    path = root / "manifest.json"
    if exists(path):
        require_file(path)
        source = replay_source(path.read_bytes())
        if source is not None:
            if not isinstance(source, str) or not source:
                raise InputError("invalid manifest source_file")
            try:
                spellings = (Path(source),) if Path(source).is_absolute() else (Path(source), root / source)
                for spelling in spellings:
                    for ancestor in (*reversed(spelling.parents), spelling):
                        try:
                            ancestor.stat()
                        except (FileNotFoundError, NotADirectoryError):
                            pass
                    if destination.is_relative_to(spelling.resolve()):
                        raise InputError("output aliases a protected input")
            except (OSError, RuntimeError, ValueError):
                raise InputError("cannot write to a protected input path") from None
    if exists(destination):
        require_file(destination)
        flags = getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0)
        with open(destination, "rb", opener=lambda p, mode: os.open(p, mode | flags)) as handle:
            info = os.fstat(handle.fileno())
            if not _regular(info) or (os.name == "posix" and not os.path.samestat(info, destination.lstat())):
                raise InputError("output changed while reading its header")
            if handle.read(len(REPLAY_MAGIC)) == REPLAY_MAGIC:
                raise InputError("cannot overwrite a replay header")


def _aliases(left: Path, right: Path) -> bool:
    """Check possible case and Unicode aliases while permitting distinct hard links."""
    if left == right:
        return True
    if normalize("NFC", str(left)).casefold() != normalize("NFC", str(right)).casefold():
        return False
    return exists(left) and exists(right) and left.samefile(right)


def _validate_outputs(root: Path, paths: tuple[Path, ...], new_dir: bool, allow_hardlink: bool,
                      refresh_derived: bool, replay_source) -> None:
    protected = (PACKAGE, PACKAGE.parent / "tools")
    if len(set(paths)) != len(paths) or any(parent in paths for p in paths for parent in p.parents):
        raise InputError("overlapping outputs")
    inputs = {root / name for name in INPUTS}
    if not refresh_derived:
        inputs.update(p for p in root.iterdir() if p.name.lower().endswith(".parquet") or p.name.lower() == "manifest.json")
    for path in paths:
        info = _stat(path)
        if path == root or root.is_relative_to(path) or any(path.is_relative_to(p) for p in protected):
            raise InputError("output aliases an input or implementation file")
        if new_dir:
            if path.is_relative_to(root) or info is not None:
                raise InputError("expected a new output directory outside the export")
            continue
        if info and not _regular(info):
            raise InputError("expected a regular output file")
        if any(_aliases(path, source) for source in inputs) or any(parent in inputs for parent in path.parents):
            raise InputError("output aliases an export table")
        _protect_replay(root, path, replay_source)
        if info and info.st_nlink != 1 and not allow_hardlink:
            raise InputError("output aliases an existing file")


def _recovery_copy(path: Path, backup: Path) -> None:
    try:
        os.link(path, backup)
        return
    except FileExistsError:
        raise
    except OSError:
        pass
    # Some filesystems can only support a copied backup. Keep it private until complete.
    with path.open("rb") as reader, open(backup, "xb", opener=lambda p, mode: os.open(p, mode, 0o600)) as writer:
        try:
            shutil.copyfileobj(reader, writer)
            writer.flush()
            os.fsync(writer.fileno())
        except BaseException:
            writer.close()
            backup.unlink()
            raise


def _publish_pair(staged: list[Path], targets: tuple[Path, ...], previous: os.stat_result | None) -> None:
    """The disappearance of a stage records a completed rename even across interrupts."""
    first, second = staged
    left, right = targets
    backup = first.parent.with_name(first.parent.name + ".previous")
    original = first.stat()
    if previous:
        _recovery_copy(left, backup)
    discard = False
    try:
        os.replace(first, left)
        if _aliases(left, right):
            raise InputError("paired outputs refer to the same file")
        os.replace(second, right)
    except BaseException:
        if not exists(first) and exists(second):
            # Roll back only our own entry. An uncertain or failed rollback leaves
            # the recovery file beside the destination, outside temporary cleanup.
            if not os.path.samestat(left.lstat(), original):
                raise InputError("paired destination changed during publication") from None
            if previous:
                os.replace(backup, left)
            else:
                left.unlink()
        discard = True
        raise
    else:
        discard = True
    finally:
        if previous and discard:
            backup.unlink(missing_ok=True)


@contextmanager
def staging(root: PathArg, *destinations: PathArg, directory: bool = False,
            verify: Guard | None = None, allow_hardlink: bool = False,
            refresh_derived: bool = False, manifest_reader: ManifestReader | None = None) -> Iterator[tuple[Path, ...]]:
    """Build in private sibling folders. Restore the first file if publishing its pair fails."""
    root = check_path(Path(root))
    if not root.is_dir():
        raise InputError("export is not a directory")
    targets = tuple(check_path(Path(name)) for name in destinations)
    if len(targets) not in (1, 2) or (directory and len(targets) != 1):
        raise InputError("invalid set of outputs")

    # Reread the file on every check, including both destinations of a pair.
    replay_source = (manifest_reader or ManifestReader()).replay_source
    _validate_outputs(root, targets, directory, allow_hardlink, refresh_derived, replay_source)
    original = tuple(_stat(path) for path in targets)
    stamps = tuple(file_stamp(path) if info else None for path, info in zip(targets, original, strict=True))
    with ExitStack() as stack:
        temp = []
        for path in targets:
            path.parent.mkdir(parents=True, exist_ok=True)
            folder = stack.enter_context(tempfile.TemporaryDirectory(dir=path.parent, prefix=".vrfkit-"))
            stage = Path(folder).resolve() / "result"
            if directory:
                stage.mkdir()
            temp.append(stage)
        yield tuple(temp)
        if verify:
            verify()
        _validate_outputs(root, targets, directory, allow_hardlink, refresh_derived, replay_source)
        for prior, target in zip(stamps, targets, strict=True):
            if check_path(target) != target or (file_stamp(target) if exists(target) else None) != prior:
                raise InputError("destination changed during extraction")
        if directory:
            check_cancel()
            os.rename(temp[0], targets[0])
            return
        for stage, prior in zip(temp, original, strict=True):
            require_file(stage)
            if prior is not None:
                stage.chmod(prior.st_mode & 0o777)
        check_cancel()
        if len(targets) == 2:
            _publish_pair(temp, targets, original[0])
        else:
            os.replace(temp[0], targets[0])
