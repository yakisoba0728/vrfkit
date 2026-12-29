"""File and directory publication with replay protection and paired rollback.

Staging is local to each destination volume. A paired update has an observable
interval between its renames. A synchronous failure during the second rename
restores the first file, or leaves a separate .previous copy for recovery.
"""

from __future__ import annotations

import json
import os
import shutil
import stat
import sys
import tempfile
from collections.abc import Callable, Iterable, Iterator, Mapping
from contextlib import ExitStack, contextmanager, suppress
from pathlib import Path
from typing import Any, BinaryIO, TextIO
from unicodedata import normalize

from .errors import InvalidOutputError, require
from .files import (
    CHECKPOINT_PARQUET_FILES,
    EXPORT_FILENAMES,
    PARQUET_FILES,
    _info,
    export_inputs,
    file_stamp,
    is_dir,
    is_file,
    is_link,
    path_exists,
    path_lexists,
    protected_tables,
    sha256_file,
    walk_directories,
)
from .json_io import (
    JsonRows,
    PathArg,
    iter_json_objects,
    load_manifest,
    strict_json_loads,
)
from .json_io import json_pieces as _json_pieces

__all__ = [
    "CHECKPOINT_PARQUET_FILES",
    "EXPORT_FILENAMES",
    "JSON_CHUNK_ELEMENTS",
    "PACKAGE",
    "PARQUET_FILES",
    "REPLAY_MAGIC",
    "InvalidOutputError",
    "JsonRows",
    "atomic_write_file",
    "atomic_write_json",
    "atomic_write_text",
    "best_effort_stderr",
    "console",
    "discard_temporary",
    "display_text",
    "export_inputs",
    "file_stamp",
    "is_dir",
    "is_file",
    "is_link",
    "iter_json_objects",
    "json_pieces",
    "load_manifest",
    "ndjson_files",
    "ndjson_reader",
    "output_entry",
    "path_exists",
    "path_lexists",
    "protected_tables",
    "refuse_input_path",
    "remove_tree",
    "report_hashes",
    "require_descendant",
    "require_regular_output",
    "sha256_file",
    "source_hashes",
    "staged_directory",
    "staged_output",
    "staged_pair",
    "staging_directory",
    "strict_json_loads",
    "walk_directories",
    "write_line",
    "write_pair",
    "write_streams",
]

REPLAY_MAGIC = bytes.fromhex("ddeff443")
PACKAGE = Path(__file__).resolve().parents[1]


def _resolve(path: PathArg, seen: frozenset[Path] = frozenset()) -> Path:
    """Accept missing descendants while preserving ancestor lookup failures."""
    name = Path(path)
    try:
        if hasattr(os.path, "ALLOW_MISSING"):
            return Path(os.path.realpath(name, strict=os.path.ALLOW_MISSING))
        if os.name == "nt":
            name = Path(os.path.normpath(name))
        if ".." not in name.parts:
            with suppress(FileNotFoundError):
                return name.resolve(strict=True)
        absolute = name.absolute()
        base = Path(absolute.anchor)
        for component in absolute.parts[1:]:
            candidate = base / component
            try:
                base = candidate.resolve(strict=True)
            except FileNotFoundError:
                if is_link(candidate):
                    if candidate in seen or len(seen) >= 64:
                        raise InvalidOutputError("link cycle") from None
                    base = _resolve(base / candidate.readlink(), seen | {candidate})
                elif component == "..":
                    base = base.parent
                else:
                    base = candidate
        return base
    except RuntimeError:
        raise InvalidOutputError("link cycle") from None


def output_entry(path: PathArg) -> Path:
    p = Path(path)
    if not p.name or p.name == "..":
        raise InvalidOutputError("missing output name")
    entry = _resolve(p.parent) / p.name
    if ".." in p.parts and not path_lexists(p) and path_lexists(entry):
        raise FileExistsError("output would mask an existing entry")
    return entry


def _checked(path: PathArg) -> tuple[Path, int | None]:
    name = Path(path)
    if os.name == "nt" and (
        os.path.isreserved(name) if hasattr(os.path, "isreserved") else name.is_reserved()
    ):
        raise InvalidOutputError("reserved name is not a regular file")
    target = output_entry(name)
    if target.name.lower().endswith((".vrf", ".replay")):
        raise InvalidOutputError("reserved replay name")
    before = _info(target, follow=False)
    if before is None:
        return target, None
    if not stat.S_ISREG(before.st_mode) or is_link(target):
        raise InvalidOutputError("output must be a regular file")
    checked = target.stat(follow_symlinks=False)
    if not stat.S_ISREG(checked.st_mode) or not os.path.samestat(before, checked):
        raise InvalidOutputError("output changed during permission lookup")
    if checked.st_size >= len(REPLAY_MAGIC):
        flags = getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0)
        with open(target, "rb", buffering=0, opener=lambda p, f: os.open(p, f | flags)) as stream:
            actual = os.fstat(stream.fileno())
            if not stat.S_ISREG(actual.st_mode) or (
                sys.platform != "win32" and not os.path.samestat(before, actual)
            ):
                raise InvalidOutputError("output changed")
            if stream.read(len(REPLAY_MAGIC)) == REPLAY_MAGIC:
                raise InvalidOutputError("replay header in destination")
    if not os.path.samestat(before, target.lstat()):
        raise InvalidOutputError("output changed")
    return target, checked.st_mode & 0o777


def require_regular_output(path: PathArg) -> Path:
    return _checked(path)[0]


def _aliases(a: Path, b: Path) -> bool:
    return a == b or (
        normalize("NFC", str(a)).casefold() == normalize("NFC", str(b)).casefold()
        and path_exists(a)
        and path_exists(b)
        and os.path.samefile(a, b)
    )


def refuse_input_path(out: PathArg, protected: Iterable[PathArg]) -> None:
    target = _resolve(out)
    if target.suffix.lower() in (".py", ".json") and (
        target.is_relative_to(PACKAGE) or _aliases(target.parent, _resolve(Path(__file__).parent))
    ):
        raise InvalidOutputError("output aliases an input or implementation file")
    for item in protected:
        source = _resolve(item)
        if source in target.parents or _aliases(source, target):
            raise InvalidOutputError("output aliases an input")


def require_descendant(path: PathArg, root: PathArg, *, allow_root: bool = False) -> Path:
    child, parent = _resolve(path), _resolve(root)
    if parent in child.parents or allow_root and child == parent:
        return child
    if child == parent:
        raise InvalidOutputError("cannot operate on containment root")
    raise InvalidOutputError("output escapes containment root")


def remove_tree(path: PathArg, root: PathArg) -> None:
    if is_link(path):
        raise InvalidOutputError("linked directory")
    directory = require_descendant(path, root)
    if path_exists(directory):
        shutil.rmtree(directory)


def display_text(value: object, stream: TextIO | None = None) -> str:
    encoding = getattr(sys.stdout if stream is None else stream, "encoding", None)
    text = str(value)
    return text.encode(encoding, "backslashreplace").decode(encoding) if encoding else text


def console(message: object, *, file: TextIO | None = None, flush: bool = False) -> None:
    print(display_text(message, file), file=file, flush=flush)


def best_effort_stderr(message: str) -> None:
    with suppress(OSError, ValueError):
        console(message, file=sys.stderr)


@contextmanager
def staging_directory(parent: PathArg, *, prefix: str = ".vrfkit-") -> Iterator[Path]:
    if Path(prefix).name != prefix or "/" in prefix or "\\" in prefix:
        raise InvalidOutputError("invalid staging prefix")
    stage = Path(tempfile.mkdtemp(prefix=prefix, dir=parent))
    created = stage.lstat()
    try:
        yield stage
    finally:
        try:
            if not os.path.samestat(created, stage.lstat()) or is_link(stage):
                raise OSError("staging directory changed")
            shutil.rmtree(stage)
        except FileNotFoundError:
            pass
        except OSError:
            best_effort_stderr(f"warning: staging cleanup failed ({stage.name})")


@contextmanager
def staged_directory(
    out: PathArg, *, protected: Iterable[PathArg] = (), allow_empty: bool = False, prefix: str = ".vrfkit-"
) -> Iterator[Path]:
    target = output_entry(out)
    refuse_input_path(target, protected)
    exists = path_lexists(target)
    if exists and (not allow_empty or is_link(target) or not is_dir(target) or any(target.iterdir())):
        raise InvalidOutputError("directory already exists")
    original = target.lstat() if exists else None
    target.parent.mkdir(parents=True, exist_ok=True)
    with staging_directory(target.parent, prefix=prefix) as private:
        stage = private / "data"
        stage.mkdir()
        created = stage.lstat()
        yield stage
        current = stage.lstat()
        if not stat.S_ISDIR(current.st_mode) or not os.path.samestat(created, current) or is_link(stage):
            raise InvalidOutputError("staging directory changed during publication")
        if original is None:
            if path_lexists(target):
                raise InvalidOutputError("output directory already exists")
        else:
            if not os.path.samestat(target.lstat(), original):
                raise InvalidOutputError("directory changed during publication")
            target.rmdir()
        try:
            if allow_empty:
                os.replace(stage, target)
            else:
                os.rename(stage, target)
        except BaseException:
            if original is not None and not path_lexists(target):
                target.mkdir(mode=original.st_mode & 0o777)
            raise


def atomic_write_file(path: PathArg, write: Callable[[BinaryIO], object]) -> None:
    target, permissions = _checked(path)
    target.parent.mkdir(parents=True, exist_ok=True)
    temporary = target.parent / (".vrfkit-" + os.urandom(12).hex() + ".tmp")
    generation = file_stamp(target) if permissions is not None else None
    created = None
    stream = temporary.open("xb")
    try:
        with stream:
            created = temporary.lstat() if sys.platform == "win32" else os.fstat(stream.fileno())
            if not os.path.samestat(created, temporary.lstat()):
                raise InvalidOutputError("temporary file was replaced")
            if permissions is not None and sys.platform != "win32":
                os.fchmod(stream.fileno(), permissions)
            write(stream)
            stream.flush()
            os.fsync(stream.fileno())
        actual = temporary.lstat()
        if not stat.S_ISREG(actual.st_mode) or actual.st_nlink != 1 or not os.path.samestat(created, actual):
            raise InvalidOutputError("temporary file was replaced")
        require_regular_output(target)
        if generation != (file_stamp(target) if path_lexists(target) else None):
            raise InvalidOutputError("output changed while writing")
        os.replace(temporary, target)
    except BaseException:
        if created is not None:
            discard_temporary(temporary, created)
        raise


def atomic_write_text(path: PathArg, content: str, *, encoding: str = "utf-8") -> None:
    atomic_write_file(path, lambda stream: stream.write(content.encode(encoding)))


JSON_CHUNK_ELEMENTS = 2048


def json_pieces(document: Any, **options: Any) -> Iterator[str]:
    return _json_pieces(document, chunk_elements=JSON_CHUNK_ELEMENTS, **options)


def atomic_write_json(path: PathArg, document: Any, **options: Any) -> None:
    options.setdefault("indent", 2)
    options.setdefault("ensure_ascii", False)

    def write(stream: BinaryIO) -> None:
        stream.writelines(piece.encode() for piece in json_pieces(document, **options))
        stream.write(b"\n")

    atomic_write_file(path, write)


def _save_previous(target: Path, backup: Path) -> None:
    try:
        os.link(target, backup)
    except FileExistsError:
        raise
    except OSError:
        with target.open("rb") as src, open(backup, "xb", opener=lambda p, f: os.open(p, f, 0o600)) as dst:
            shutil.copyfileobj(src, dst)
            if sys.platform != "win32":
                os.fchmod(dst.fileno(), os.fstat(src.fileno()).st_mode & 0o777)
            dst.flush()
            os.fsync(dst.fileno())


def discard_temporary(private: Path, created: os.stat_result | None) -> None:
    try:
        if created is not None and not os.path.samestat(created, private.lstat()):
            raise OSError("temporary entry changed")
        private.unlink(missing_ok=True)
    except FileNotFoundError:
        pass
    except OSError:
        best_effort_stderr(f"warning: cleanup failed ({private.name})")


def _generation(path: Path) -> tuple[int, int, int, int] | None:
    # Linking a recovery copy updates ctime without changing the data.
    info = _info(path, follow=False)
    if info is None:
        return None
    return info.st_dev, info.st_ino, info.st_size, info.st_mtime_ns


def _roll_back(
    first: Path,
    second: Path,
    backup: Path,
    left: Path,
    right: Path,
    *,
    previous: bool,
    recovery: tuple | None,
    staged: list[tuple],
    original_second: tuple | None,
) -> bool:
    """Return whether the recovery file may be removed after a failed publication."""
    try:
        # After an interrupted system call the moved leaf, not the exception,
        # tells us whether a rename committed on this filesystem.
        if path_exists(left):
            return True
        if not path_exists(right):
            actual = _generation(second)
            if actual == staged[1]:
                return True
            if actual != original_second:
                raise OSError("second publication uncertain")
        if _generation(first) != staged[0]:
            # Another writer has already taken over this path. Its contents
            # could even be a replay, so do not overwrite it during rollback.
            raise OSError("first output changed during rollback")
        if previous:
            if recovery is None or _generation(backup) != recovery:
                raise OSError("recovery copy changed")
            os.replace(backup, first)
        else:
            first.unlink()
    except OSError:
        if previous:
            best_effort_stderr(f"warning: restore uncertain, retain {backup.name} for recovery")
        else:
            best_effort_stderr("warning: cleanup failed after incomplete publication")
        return False
    return True


@contextmanager
def staged_pair(out: PathArg, other: PathArg, *, label: str = "output") -> Iterator[tuple[Path, Path]]:
    first, second = map(require_regular_output, (out, other))
    if _aliases(first, second) or first in second.parents or second in first.parents:
        raise InvalidOutputError("paired outputs must be separate files")
    for parent in (first.parent, second.parent):
        parent.mkdir(parents=True, exist_ok=True)
    destinations = (_generation(first), _generation(second))
    with staging_directory(first.parent) as left, staging_directory(second.parent) as right:
        a, b = left / "first", right / "second"
        yield a, b
        staged = []
        for index, (source, target) in enumerate(((a, first), (b, second))):
            info = source.lstat()
            if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1:
                raise InvalidOutputError("invalid stage")
            mode = _checked(target)[1]
            if _generation(target) != destinations[index]:
                raise InvalidOutputError("paired destination changed")
            # Windows requires a writable handle for the flush operation.
            with source.open("r+b" if os.name == "nt" else "rb") as stream:
                if sys.platform != "win32" and not os.path.samestat(info, os.fstat(stream.fileno())):
                    raise InvalidOutputError("staged file changed")
                if sys.platform != "win32" and mode is not None:
                    os.fchmod(stream.fileno(), mode)
                os.fsync(stream.fileno())
            if not os.path.samestat(info, source.lstat()):
                raise InvalidOutputError("staged file changed")
            generation = _generation(source)
            if generation is None:
                raise InvalidOutputError("staged file removed")
            staged.append(generation)
        backup = left.with_name(left.name + ".previous")
        previous = destinations[0] is not None
        owned = previous
        recovery = created = None
        discard = False
        try:
            if previous:
                try:
                    _save_previous(first, backup)
                    created, recovery = backup.lstat(), _generation(backup)
                except FileExistsError:
                    owned = False
                    raise
            if _generation(first) != destinations[0] or _generation(a) != staged[0]:
                raise InvalidOutputError("first file changed during publication")
            os.replace(a, first)
            if _aliases(first, second):
                raise InvalidOutputError("paired outputs must be separate files")
            require_regular_output(second)
            if _generation(second) != destinations[1] or _generation(b) != staged[1]:
                raise InvalidOutputError("second file changed during publication")
            if _generation(first) != staged[0]:
                raise InvalidOutputError("first file changed during publication")
            os.replace(b, second)
            discard = True
        except BaseException:
            discard = _roll_back(
                first,
                second,
                backup,
                a,
                b,
                previous=previous,
                recovery=recovery,
                staged=staged,
                original_second=destinations[1],
            )
            raise
        finally:
            if owned and discard:
                discard_temporary(backup, created)


def write_pair(out: PathArg, other: PathArg, *, text: str, other_text: str) -> None:
    with staged_pair(out, other) as (a, b):
        a.write_bytes(text.encode())
        b.write_bytes(other_text.encode())


def write_line(output: TextIO, value: object) -> None:
    output.write(json.dumps(value, separators=(",", ":"), allow_nan=False) + "\n")


def _child(root: PathArg, name: str) -> Path:
    return require_descendant(Path(root) / name, root)


@contextmanager
def ndjson_reader(stage: PathArg, name: str, *, loads: Callable = strict_json_loads) -> Iterator[Iterator]:
    with _child(stage, name + ".ndjson").open(encoding="utf-8") as stream:
        yield map(loads, stream)


@contextmanager
def ndjson_files(stage: PathArg, names: Iterable[str]) -> Iterator[dict[str, TextIO]]:
    with ExitStack() as stack:
        result: dict[str, TextIO] = {}
        for name in names:
            require(name not in result, "duplicate stream")
            stream = _child(stage, name + ".ndjson").open("w", encoding="utf-8", newline="\n")
            result[name] = stack.enter_context(stream)
        yield result


def write_streams(stage: PathArg, **streams: Iterable) -> None:
    with ndjson_files(stage, streams) as files:
        for name, rows in streams.items():
            for row in rows:
                write_line(files[name], row)


def _hashes(root: PathArg, names: Iterable[str]) -> dict[str, str]:
    return {name: sha256_file(_child(root, name)) for name in names}


def source_hashes(sources: Iterable[str] | Mapping[str, str]) -> dict[str, str]:
    if isinstance(sources, Mapping):
        return dict(sources)
    return _hashes(PACKAGE, sources)


def report_hashes(
    stage: PathArg, sources: Iterable[str] | Mapping[str, str], *, outputs: Iterable[str] | None = None
) -> dict:
    if outputs is None:
        outputs = sorted(p.name for p in Path(stage).iterdir() if p.suffix == ".ndjson")
    return {"output_sha256": _hashes(stage, outputs), "source_sha256": source_hashes(sources)}


def staged_output(
    export_dir: PathArg,
    out_dir: PathArg,
    inputs: Iterable[str],
    write: Callable[[Path], dict],
    *,
    prefix: str = ".vrfkit-",
) -> dict:
    """Publish a report directory only after verifying its inputs a second time."""
    root = _resolve(export_dir)
    before = _hashes(root, inputs)
    with staged_directory(out_dir, protected=(root,), prefix=prefix) as stage:
        receipt = write(stage)
        after = _hashes(root, before)
        require(before == after, "input changed during read")
        receipt = dict(**receipt, input_sha256_before=before, input_sha256_after=after)
        (stage / "receipt.json").write_bytes(
            (json.dumps(receipt, indent=2, sort_keys=True, allow_nan=False) + "\n").encode()
        )
    return receipt
