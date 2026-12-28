"""Small fail-closed helpers for generated files and output directories."""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
import re
import shutil
import stat
import sys
import tempfile
from contextlib import ExitStack, contextmanager, suppress
from functools import partial
from pathlib import Path
from typing import NamedTuple
from unicodedata import normalize


# vrf-container/src/limits.rs: FILE_MAGIC serialized little-endian.
REPLAY_MAGIC = bytes.fromhex("dd ef f4 43")
PARQUET_FILES = ("fields", "movement", "actors", "net_guids", "events", "partials")
CHECKPOINT_PARQUET_FILES = (
    "checkpoint_fields", "checkpoint_actors", "checkpoint_net_guids", "checkpoint_blocks",
    "checkpoint_guid_entries", "checkpoint_export_groups", "checkpoint_export_fields",
)
EXPORT_FILENAMES = ("manifest.json", *(f"{name}.parquet" for name in PARQUET_FILES + CHECKPOINT_PARQUET_FILES))


def _path_mode(path: Path) -> int:
    """Distinguish missing paths and broken links from access or I/O failures.

    Path predicates suppress all OSError instances on Python 3.14. Treating
    an inaccessible input as absent can turn a partial scan into a pass.
    """
    try:
        return path.stat().st_mode
    except (FileNotFoundError, NotADirectoryError) as exc:
        # A resolution cycle (including Windows ERROR_CANT_RESOLVE_FILENAME)
        # does not establish absence. Never let a partial corpus pass.
        if getattr(exc, "winerror", None) == 1921:
            raise
        return 0


def path_exists(path: Path) -> bool:
    return bool(_path_mode(path))


def is_file(path: Path) -> bool:
    return stat.S_ISREG(_path_mode(path))


def is_dir(path: Path) -> bool:
    return stat.S_ISDIR(_path_mode(path))


def _lstat(path: Path) -> os.stat_result | None:
    try:
        return path.lstat()
    except (FileNotFoundError, NotADirectoryError):
        return None


def path_lexists(path: Path) -> bool:
    """Count dangling links as existing entries and propagate lookup failures."""
    return _lstat(path) is not None


def is_link(path: Path) -> bool:
    """Check the leaf without following a symlink or Windows junction."""
    info = _lstat(path)
    return info is not None and (stat.S_ISLNK(info.st_mode) or (
        os.name == "nt" and info.st_reparse_tag == stat.IO_REPARSE_TAG_MOUNT_POINT))


def _junction(entry: os.DirEntry) -> bool:
    if os.name != "nt":
        return False
    if hasattr(entry, "is_junction"):
        return entry.is_junction()
    # Python 3.11 on Windows can report a junction as an ordinary directory.
    info = entry.stat(follow_symlinks=False)
    return getattr(info, "st_reparse_tag", None) == stat.IO_REPARSE_TAG_MOUNT_POINT


def walk_directories(root: Path, *, recursive=True):
    """Yield each directory, its entries and traversable children in scan order.

    A missing root gives an empty scan. Unlike glob, a listing failure never
    silently drops part of a corpus. Close each listing before yielding.
    """
    if not is_dir(root):
        return
    pending = [root]
    while pending:
        directory = pending.pop()
        paths, children = [], []
        with os.scandir(directory) as entries:
            for entry in entries:
                path = Path(entry.path)
                paths.append(path)
                if recursive and entry.is_dir(follow_symlinks=False) and not _junction(entry):
                    children.append(path)
        yield directory, paths, children
        # Match the stack order used by pathlib.rglob for nested exports.
        pending.extend(children if sys.version_info >= (3, 13) else reversed(children))


def export_inputs(export: Path) -> list[Path]:
    """Reserve the export's own files while allowing derived views to be refreshed."""
    return [export / name for name in EXPORT_FILENAMES]


def protected_tables(export: Path):
    """Reserve every export input, including absent checkpoints, plus existing derived tables."""
    inputs = export_inputs(export)
    yield from inputs
    # glob() silently omits tables on listing errors, disabling alias checks.
    if not is_dir(export):
        return
    for path in export.iterdir():
        name = path.name.lower()
        if path not in inputs and (name.endswith(".parquet") or name == "manifest.json"):
            yield path


def file_stamp(path: Path) -> tuple[int, int, int, int, int]:
    """Detect ordinary edits and same-sized replacements between reads."""
    info = path.stat()
    return info.st_dev, info.st_ino, info.st_size, info.st_mtime_ns, info.st_ctime_ns


def sha256_file(path: Path) -> str:
    """Stream a file's SHA-256."""
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def _resolve(path: Path, *, links=()) -> Path:
    """Allow a missing target without losing errors from existing ancestors."""
    try:
        if hasattr(os.path, "ALLOW_MISSING"):
            return path.resolve(strict=os.path.ALLOW_MISSING)
        if os.name == "nt":
            # ntpath.realpath collapses '..' before following a directory link.
            path = Path(os.path.normpath(path))
        if ".." not in path.parts:
            with suppress(FileNotFoundError):
                return path.resolve(strict=True)
        # Older strict resolvers stop at the first missing component.
        # Check each step before a later '..' can erase a denied lookup.
        absolute = path.absolute()
        resolved = Path(absolute.anchor)
        for part in absolute.parts[1:]:
            step = resolved / part
            try:
                resolved = step.resolve(strict=True)
            except FileNotFoundError:
                if is_link(step):
                    # Strict resolution can stop inside a link's target, too.
                    if step in links:
                        raise ValueError(f"symlink cycle at {step}") from None
                    resolved = _resolve(resolved / step.readlink(), links=(*links, step))
                else:
                    resolved = step.resolve()
        return resolved
    except RuntimeError as exc:  # pathlib before Python 3.13 reports link cycles this way
        raise ValueError(f"cannot resolve {path}: {exc}") from exc


def output_entry(path: Path) -> Path:
    """Resolve the parent before any existence check, keeping a leaf symlink visible.

    Creating a missing directory in 'missing/../report' can otherwise turn a
    seemingly new output into an existing file.
    """
    return _resolve(path.parent) / path.name if path.name != ".." else _resolve(path)


def _check_parent_creation(path: Path) -> None:
    if ".." in path.parts and not path.exists() and path_lexists(output_entry(path)):
        raise FileExistsError(f"creating the parent would expose an existing output: {path}")


class InvalidOutputError(ValueError):
    """A destination entry cannot be published as a regular file."""


def require_regular_output(path: Path) -> Path:
    """Return a new or regular file entry, without following a final link."""
    return _checked_output(path)[0]


def _checked_output(path: Path) -> tuple[Path, int | None]:
    """Check the destination and get the existing file's permission bits together."""
    # Some Windows device aliases have no ordinary directory entry to stat.
    if os.name == "nt" and (os.path.isreserved(path) if hasattr(os.path, "isreserved")
                            else path.is_reserved()):
        raise InvalidOutputError(f"output must be a regular file: {path}")
    _check_parent_creation(path)
    path = output_entry(path)
    if path.name.lower().endswith((".vrf", ".replay")):
        raise InvalidOutputError("output must not be a replay path")
    info = _lstat(path)
    if info is None:
        return path, None
    if not stat.S_ISREG(info.st_mode):
        raise InvalidOutputError(f"output must be a regular file: {path}")
    # Preflight the mode lookup too. Never copy permissions from another
    # file or a link swapped in after the directory entry was checked.
    current = path.stat(follow_symlinks=False)
    if not stat.S_ISREG(current.st_mode) or not os.path.samestat(info, current):
        raise InvalidOutputError(f"output changed while checking permissions: {path}")
    if current.st_size >= len(REPLAY_MAGIC):
        # A pipe or link swapped in just before open must not block the writer.
        flags = getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0)
        with open(path, "rb", buffering=0, opener=lambda p, mode: os.open(p, mode | flags)) as existing:
            opened = os.fstat(existing.fileno())
            if not stat.S_ISREG(opened.st_mode) or (os.name == "posix" and not os.path.samestat(current, opened)):
                raise InvalidOutputError("output changed before checking replay header")
            if existing.read(len(REPLAY_MAGIC)) == REPLAY_MAGIC:
                raise InvalidOutputError("output contains a replay header")
    return path, current.st_mode & 0o777


def _same_entry(left: Path, right: Path) -> bool:
    """Compare resolved names on case- or normalization-insensitive volumes.

    Replacing a different hard link by name leaves the input intact. Only
    ask the file system about plausible aliases, including parent spellings.
    """
    return left == right or (
        normalize("NFC", str(left)).casefold() == normalize("NFC", str(right)).casefold()
        and path_exists(left) and path_exists(right) and os.path.samefile(left, right))


def refuse_input_path(out: Path, protected) -> None:
    """Protect input files, including case aliases and absent files that could become directories."""
    target = _resolve(out)
    parents = set(target.parents)
    if ((target.suffix.lower() == ".py" and _same_entry(target.parent, _resolve(Path(__file__)).parent)
         and is_file(target)) or any(path in parents or _same_entry(target, path)
                                    for path in map(_resolve, protected))):
        raise ValueError(f"output aliases an input or implementation file: {out}")


def display_text(value, stream=None) -> str:
    """Escape only characters the console cannot encode, leaving file data untouched."""
    text = str(value)
    encoding = getattr(sys.stdout if stream is None else stream, "encoding", None)
    if encoding and not text.isascii():
        try:
            text.encode(encoding)
        except UnicodeEncodeError:
            return text.encode(encoding, "backslashreplace").decode(encoding)
    return text


def console(message, *, file=None, flush=False):
    """Print a human-readable summary or diagnostic on the chosen stream."""
    print(display_text(message, file), file=file, flush=flush)


def best_effort_stderr(message):
    """A broken diagnostic stream must not change a commit or mask an error."""
    with suppress(OSError, ValueError):
        console(message, file=sys.stderr)


def run_file_cli(main, *, error_code=1) -> int:
    """Report filesystem errors at the script boundary. Library calls still raise."""
    try:
        return main()
    except (OSError, InvalidOutputError) as exc:
        best_effort_stderr(f"FAILED: {exc}")
        return error_code


def run_export_check(description, check, argv, *, error, status=None, trace=False) -> int:
    """Check one export. Each caller chooses which diagnostics are safe to disclose."""
    import pyarrow as pa

    parser = argparse.ArgumentParser(description=description)
    parser.add_argument("--export-dir", type=Path, required=True)
    if trace:
        parser.add_argument("--trace", type=Path, required=True)
    args = parser.parse_args(argv)
    try:
        report = check(args.export_dir, args.trace) if trace else check(args.export_dir)
    except (OSError, ValueError, TypeError, KeyError, OverflowError, pa.ArrowException) as exc:
        console(error(exc), file=sys.stderr)
        return 1
    print(json.dumps(report, sort_keys=True))
    return status(report) if status else 0


def run_json_cli(description, extract, summary, argv=None, *, sources=(),
                 spool_arrays=False, switches=None, **dumps) -> int:
    """The --export/--out command of a JSON extractor: write `extract(export)`
    atomically unless --out is an export table, the manifest or one of
    `sources`, then print the lines `summary(document, out)` yields. Bad input
    prints FAILED and returns 1.

    switches maps boolean keyword names to CLI help. Require complete
    spellings when an extractor adds options to the shared parser.
    With spool_arrays, extract receives an array factory for append-only
    arrays in the document's top-level object. Each uses up to 1 MiB before
    spilling to a temporary file. Extraction, input checks and publication
    share one scope so a failure at any point closes every spool.
    """
    import pyarrow as pa

    parser = argparse.ArgumentParser(description=description, allow_abbrev=not switches)
    parser.add_argument("--export", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path)
    for name, help_text in (switches or {}).items():
        parser.add_argument("--" + name.replace("_", "-"), action="store_true", help=help_text)
    args = parser.parse_args(argv)
    kwargs = {name: getattr(args, name) for name in switches or ()}
    try:
        refuse_input_path(args.out, [*sources, Path(__file__), *protected_tables(args.export)])
        options = {"indent": None, "ensure_ascii": True, "allow_nan": False, **dumps}
        with ExitStack() as stack:
            def array():
                file = stack.enter_context(tempfile.SpooledTemporaryFile(
                    max_size=1 << 20, mode="w+", encoding="utf-8", newline=""))
                return _Spool(file, options)

            if spool_arrays:
                kwargs["array"] = array
            document = extract(args.export, **kwargs)
            atomic_write_json(args.out, document, **options)
    except (OSError, ValueError, KeyError, TypeError, OverflowError, RecursionError, pa.ArrowException) as exc:
        console(f"FAILED: {exc}", file=sys.stderr)
        return 1
    for line in summary(document, args.out):
        console(line)
    return 0


def count_lines(counts, *, nested=False):
    """Print count mappings in their declared order, optionally expanding one level."""
    for key, value in counts.items():
        if nested and isinstance(value, dict):
            for label, number in value.items():
                yield f"  {key}.{label}: {number}"
        else:
            yield f"  {key}: {value}"


def non_null_line(rows, columns, name=None):
    """A named block of a multi-table view includes its own denominator."""
    label, suffix = ("", "") if name is None else (" " + name, f"/{len(rows)}")
    return f"  non-null{label}: " + ", ".join(
        f"{key} {sum(row[key] is not None for row in rows)}{suffix}" for key in columns)


def _preserved(original, stored):
    # Arrow can silently truncate fractional identifiers, including inside lists.
    if type(original) is not type(stored):
        return False
    if isinstance(stored, list):
        return len(original) == len(stored) and all(_preserved(a, b) for a, b in zip(original, stored))
    return original == stored and (not isinstance(stored, float) or math.isfinite(stored))


def parquet_cli(description, build, schema, noun, argv=None, *, source) -> int:
    """The --export/--out command of a Parquet view: print `build`'s counts and
    each column's non-null count, then write its rows atomically -- unless it
    reports a problem, a row does not fit `schema`, or --out names an export
    table or `source` (the calling script): FAILED, exit 1, no file."""
    import pyarrow as pa
    import pyarrow.parquet as pq

    ap = argparse.ArgumentParser(description=description)
    ap.add_argument("--export", type=Path, required=True, help="directory written by `vrfkit export`")
    ap.add_argument("--out", type=Path, required=True, help="output .parquet path")
    args = ap.parse_args(argv)
    try:
        refuse_input_path(args.out, [source, Path(__file__), *protected_tables(args.export)])
        rows, counts, problems = build(args.export)
        console(f"{len(rows)} {noun}")
        for line in count_lines(counts):
            console(line)
        console(non_null_line(rows, schema.names))
        for problem in problems:
            console(f"FAILED: {problem}", file=sys.stderr)
        if problems:
            return 1
        table = pa.Table.from_pylist(rows, schema=schema)
        for name in schema.names:
            if any(not _preserved(row[name], value) for row, value in zip(rows, table[name].to_pylist(), strict=True)):
                raise ValueError(f"invalid or lossy projection for {name}")
        atomic_write_file(args.out, lambda out: pq.write_table(table, out, compression="zstd"))
    except (OSError, ValueError, KeyError, TypeError, OverflowError, pa.ArrowException) as exc:
        console(f"FAILED: {exc}", file=sys.stderr)
        return 1
    console(f"wrote {args.out}")
    return 0


def require_descendant(path: Path, root: Path, *, allow_root: bool = False) -> Path:
    """Resolve *path* and require it to stay below the resolved *root*."""
    resolved_root = _resolve(root)
    resolved_path = _resolve(path)
    if resolved_path == resolved_root:
        if allow_root:
            return resolved_path
        raise ValueError(f"refusing to operate on containment root: {resolved_path}")
    if not resolved_path.is_relative_to(resolved_root):
        raise ValueError(
            f"path escapes containment root {resolved_root}: {resolved_path}"
        )
    return resolved_path


def remove_tree(path: Path, root: Path) -> None:
    """Remove a directory only after resolving and checking containment."""
    if is_link(path):
        raise ValueError(f"refusing to remove a linked directory: {path}")
    resolved = require_descendant(path, root)
    if path_exists(resolved):
        shutil.rmtree(resolved)


def atomic_write_text(path: Path, content: str, *, encoding: str = "utf-8") -> None:
    """Replace a text file atomically, leaving the old file on failure."""
    atomic_write_file(path, lambda handle: handle.write(content.encode(encoding)))


#: A container with more elements than this, or holding one, is written child
#: by child instead of as one `json.dumps` string.
JSON_CHUNK_ELEMENTS = 2048
#: Text size a batch of list items is steered toward: grown below the floor,
#: halved above the ceiling.
JSON_BATCH_FLOOR, JSON_BATCH_CEILING = 1 << 16, 1 << 19


def _batch_step(step, size):
    if size > JSON_BATCH_CEILING:
        return max(1, step // 2)
    if size < JSON_BATCH_FLOOR:
        return min(4096, step * 2)
    return step


def _indentation(indent) -> tuple[str, str]:
    """The newline and the one-level indent `json.dumps` uses for `indent`."""
    if indent is None:
        return "", ""
    return "\n", " " * indent if isinstance(indent, int) else indent


class _Spool:
    """An append-only top-level array whose counts may precede it in the JSON.

    Encode short batches while the extractor still owns the inputs. Keep the
    opening newline of each batch, replacing only its outer brackets and
    closing newline. The document writer supplies indentation at the use site.
    """

    def __init__(self, stream, options):
        self.stream = stream
        self.options = options
        self.newline, self.unit = _indentation(options["indent"])
        self.close = self.newline + "]"
        separators = options.get("separators")
        self.separator = separators[0] if separators else (", " if options["indent"] is None else ",")
        self.batch = []
        self.size = 0
        self.step = 16

    def append(self, item):
        if _heavy(item):
            # A single observation can have thousands of source rows. Let
            # the ordinary document encoder split those nested lists too.
            self.flush()
            self.stream.write(("[" if not self.size else self.separator) + self.newline + self.unit)
            for piece in json_pieces(item, **self.options):
                self.stream.write(piece.replace("\n", "\n" + self.unit) if self.unit else piece)
            self.size += 1
            return
        self.batch.append(item)
        self.size += 1
        if len(self.batch) >= self.step:
            self.flush()

    def __len__(self):
        return self.size

    def flush(self):
        if not self.batch:
            return
        text = json.dumps(self.batch, **self.options)
        self.stream.write("[" if self.size == len(self.batch) else self.separator)
        self.stream.write(text[1:-len(self.close)])
        self.batch.clear()
        self.step = _batch_step(self.step, len(text))

    def pieces(self):
        self.flush()
        if not self.size:
            yield "[]"
            return
        self.stream.seek(0)
        while chunk := self.stream.read(1 << 18):
            yield chunk
        yield self.close


class JsonRows:
    """A JSON array in the document or one of its top-level object fields.

    Each call to batches() produces lists of plain JSON values. Keep only one
    batch in Python when the source already holds the rows in a compact form.
    """
    def __init__(self, length, batches):
        self._length = length
        self.batches = batches

    def __len__(self):
        return self._length


def _heavy(value) -> bool:
    """Whether `value` is split rather than encoded whole: a list or str-keyed
    dict past JSON_CHUNK_ELEMENTS, or a dict holding one (so a small record
    around one big list is not written as a single string)."""
    kind = type(value)
    if kind is list:
        return len(value) > JSON_CHUNK_ELEMENTS
    if kind is not dict:
        return False
    if len(value) <= JSON_CHUNK_ELEMENTS:
        for child in value.values():
            child_kind = type(child)
            if (child_kind is _Spool or child_kind is JsonRows
                    or ((child_kind is dict or child_kind is list) and len(child) > JSON_CHUNK_ELEMENTS)):
                return all(type(key) is str for key in value)
        return False
    return all(type(key) is str for key in value)


class _Layout(NamedTuple):
    """What the pieces of one document share."""

    options: dict  # the json.dumps keywords for any subtree
    newline: str
    unit: str

    def reindent(self, text, depth):
        return text.replace("\n", "\n" + self.unit * depth) if self.newline and depth else text

    def batch_body(self, text, depth):
        # Strip "[" + newline + unit and newline + "]", then indent the rows.
        return self.reindent(text[1 + len(self.newline) + len(self.unit):len(text) - len(self.newline) - 1],
                             depth)


def json_pieces(document, *, indent=None, sort_keys: bool = False, ensure_ascii: bool = True,
                allow_nan: bool = True, separators=None, **dumps):
    """Strings whose concatenation is `json.dumps(document, ...)`, none larger
    than a few batches of items (or one item).

    Everything inside a small container is the C encoder's own output; only
    the brackets and separators around a container too large to hold as one
    string are written here, so a list of a million records is as fast as
    `json.dumps` (`json.dump` takes the pure-Python path) and never one string.
    A dict is split only when every key is a str; any other value is one call.
    """
    separators = separators or ((",", ": ") if indent is not None else (", ", ": "))
    options = dict(dumps, indent=indent, sort_keys=sort_keys, ensure_ascii=ensure_ascii,
                   allow_nan=allow_nan, separators=separators)
    yield from _pieces(document, 0, _Layout(options, *_indentation(indent)))


def _pieces(value, depth, layout):
    if isinstance(value, dict) and _heavy(value):
        yield from _dict_pieces(value, depth, layout)
    elif isinstance(value, _Spool):
        for chunk in value.pieces():
            yield layout.reindent(chunk, depth)
    elif isinstance(value, JsonRows):
        yield from _rows_pieces(value, depth, layout)
    elif isinstance(value, list) and _heavy(value):
        yield from _list_pieces(value, depth, layout)
    else:
        yield layout.reindent(json.dumps(value, **layout.options), depth)


def _dict_pieces(value, depth, layout):
    item_sep, key_sep = layout.options["separators"]
    inner = layout.newline + layout.unit * (depth + 1)
    yield "{" + inner
    first = True
    for key, child in sorted(value.items()) if layout.options["sort_keys"] else value.items():
        yield ("" if first else item_sep + inner) + json.dumps(
            key, ensure_ascii=layout.options["ensure_ascii"]) + key_sep
        first = False
        yield from _pieces(child, depth + 1, layout)
    yield layout.newline + layout.unit * depth + "}"


def _rows_pieces(value, depth, layout):
    item_sep = layout.options["separators"][0]
    inner = layout.newline + layout.unit * (depth + 1)
    count = 0
    for batch in value.batches():
        if batch:
            yield (item_sep if count else "[") + inner
            yield layout.batch_body(json.dumps(batch, **layout.options), depth)
            count += len(batch)
    if count != len(value):
        raise ValueError("unexpected JSON row count")
    yield layout.newline + layout.unit * depth + "]" if count else "[]"


def _list_pieces(value, depth, layout):
    item_sep = layout.options["separators"][0]
    inner = layout.newline + layout.unit * (depth + 1)
    yield "[" + inner
    first, batch, step = True, [], 64

    def flush():
        nonlocal first, batch, step
        text = json.dumps(batch, **layout.options)
        batch = []
        step = _batch_step(step, len(text))
        lead = "" if first else item_sep + inner
        first = False
        return lead + layout.batch_body(text, depth)

    for child in value:
        if _heavy(child):
            if batch:
                yield flush()
            yield "" if first else item_sep + inner
            first = False
            yield from _pieces(child, depth + 1, layout)
            continue
        batch.append(child)
        if len(batch) >= step:
            yield flush()
    if batch:
        yield flush()
    yield layout.newline + layout.unit * depth + "]"


def atomic_write_json(path: Path, document, *, indent=2, sort_keys: bool = False,
                      ensure_ascii: bool = False, **dumps) -> None:
    """Replace `path` atomically with `document` as JSON and a final newline:
    the bytes of `json.dumps(document, ...) + "\n"` (LF on every platform),
    written piece by piece (`json_pieces`) instead of as the 68 MB string and
    68 MB of bytes a 68 MB document costs. A failure leaves the old file."""
    def write(handle):
        for piece in json_pieces(document, indent=indent, sort_keys=sort_keys,
                                 ensure_ascii=ensure_ascii, **dumps):
            handle.write(piece.encode("utf-8"))
        handle.write(b"\n")

    atomic_write_file(path, write)


_NDJSON = json.JSONEncoder(separators=(",", ":"), allow_nan=False)


def write_line(output, value) -> None:
    """Write one compact, ASCII-escaped record to a text stream."""
    output.write(_NDJSON.encode(value) + "\n")


@contextmanager
def ndjson_reader(stage: Path, name: str, *, loads=json.loads):
    """Keep the stream's lifetime independent of a suspended row iterator."""
    with (stage / f"{name}.ndjson").open(encoding="utf-8") as stream:
        yield map(loads, stream)


@contextmanager
def ndjson_files(stage: Path, names):
    """Open the report's streams together and close all of them before hashing."""
    with ExitStack() as stack:
        yield {name: stack.enter_context(
            (stage / f"{name}.ndjson").open("w", encoding="utf-8", newline="\n")
        ) for name in names}


def write_streams(stage: Path, **streams) -> None:
    """Write one complete NDJSON stream per named collection."""
    with ndjson_files(stage, streams) as files:
        for name, rows in streams.items():
            for row in rows:
                write_line(files[name], row)


def source_hashes(sources) -> dict:
    return {name: sha256_file(Path(__file__).with_name(name)) for name in sources}


def report_hashes(stage: Path, sources, *, outputs=None) -> dict:
    """Hash this report's closed streams and the declared Python sources.

    Nested reports have their own receipts and are hashed separately by
    their caller.
    """
    if outputs is None:
        outputs = (p.name for p in stage.iterdir() if p.match("*.ndjson"))
    return {"output_sha256": {name: sha256_file(stage / name) for name in outputs},
            "source_sha256": source_hashes(sources)}


def run_report_cli(description, extract, label, argv=None, *, checkpoints=False,
                   checkpoint_help=None, effects_help=None, effect_summaries=(),
                   summaries=("counts", "rejection_reasons"), error_detail=False, error_message=None,
                   failure=None, out_help=None, formatter_class=argparse.HelpFormatter) -> int:
    """Print the requested receipt summaries and report any rejections.

    By default only the exception type is public. The message may contain
    private replay paths or raw values. A custom failure check can print
    additional diagnostics after the summaries and returns a rejection tally.
    """
    import pyarrow as pa

    parser = argparse.ArgumentParser(description=description, formatter_class=formatter_class)
    parser.add_argument("--export-dir", required=True, type=Path)
    parser.add_argument("--out-dir", required=True, type=Path, help=out_help)
    if checkpoints:
        parser.add_argument("--with-checkpoints", action="store_true", help=checkpoint_help)
    if effects_help is not None:
        parser.add_argument("--with-effects", action="store_true", help=effects_help)
    args = parser.parse_args(argv)
    options = {"with_checkpoints": args.with_checkpoints} if checkpoints else {}
    if effects_help is not None:
        options["with_effects"] = args.with_effects
        if args.with_effects:
            summaries = (*summaries, *effect_summaries)
    try:
        receipt = extract(args.export_dir, args.out_dir, **options)
    except (OSError, TypeError, KeyError, ValueError, OverflowError, pa.ArrowException) as error:
        if error_message is not None:
            console(error_message, file=sys.stderr)
        elif error_detail:
            console(f"{label}: {error}", file=sys.stderr)
        else:
            print(f"{label} input or output failed ({type(error).__name__})", file=sys.stderr)
        return 1
    for key in summaries:
        print(json.dumps(receipt[key], sort_keys=True))
    rejected = failure(receipt) if failure is not None else receipt["rejection_reasons"]
    return int(bool(rejected))


@contextmanager
def staging_directory(parent: Path, *, prefix=".vrfkit-"):
    """Keep the publication outcome even when a staging file remains busy."""
    tmp = tempfile.TemporaryDirectory(dir=parent, prefix=prefix)
    stage = Path(tmp.name)
    try:
        yield stage
    finally:
        try:
            tmp.cleanup()
        except OSError:
            best_effort_stderr(f"warning: could not remove staging directory {stage.name}")


def staged_output(export_dir: Path, out_dir: Path, inputs, write, *, prefix: str) -> dict:
    """Create `out_dir`, outside the export, from a staging directory that
    `write(stage)` fills and whose receipt it returns. The receipt gains the
    export `inputs`' hashes before and after; the stage is renamed into place
    only if they are equal, and removed otherwise."""
    export_dir, out_dir = _resolve(export_dir), output_entry(out_dir)
    if out_dir == export_dir or out_dir.is_relative_to(export_dir):
        raise ValueError("output must be outside the source export")
    if path_lexists(out_dir):
        raise ValueError("output directory already exists")
    before = {name: sha256_file(export_dir / name) for name in inputs}
    out_dir.parent.mkdir(parents=True, exist_ok=True)
    with staging_directory(out_dir.parent, prefix=prefix) as private:
        # The staging directory is 0700; the published child gets the umask's mode.
        stage = private / "stage"
        stage.mkdir()
        receipt = write(stage)
        after = {name: sha256_file(export_dir / name) for name in before}
        if before != after:
            raise ValueError("input changed during read")
        receipt.update(input_sha256_before=before, input_sha256_after=after)
        document = json.dumps(receipt, indent=2, sort_keys=True, allow_nan=False)
        (stage / "receipt.json").write_text(document + "\n", encoding="utf-8", newline="\n")
        # POSIX rename would silently replace an empty directory created
        # during the scan. Check again as close to publication as possible.
        if path_lexists(out_dir):
            raise ValueError("output directory already exists")
        os.rename(stage, out_dir)
        return receipt


def _stage_report(write, inputs, prefix, export, out):
    return staged_output(export, out, inputs, partial(write, export), prefix=prefix)


def _stage_snapshots(write, inputs, prefix, checkpoints, export, out, *, with_checkpoints=False):
    files = inputs + checkpoints if with_checkpoints else inputs
    return staged_output(export, out, files, lambda stage: write(export, stage, with_checkpoints), prefix=prefix)


def report_tool(description, label, inputs, write, *, prefix, checkpoints=(), **cli):
    """Bind a report's writer to its Python extract(export, out) and CLI main(argv).

    Declaring checkpoint tables adds the option to both entry points and passes
    the flag to the writer. Keep extract picklable for process-based callers.
    """
    if checkpoints:
        extract = partial(_stage_snapshots, write, inputs, prefix, checkpoints)
    else:
        extract = partial(_stage_report, write, inputs, prefix)
    return extract, partial(run_report_cli, description, extract, label, checkpoints=bool(checkpoints), **cli)


def atomic_write_file(path: Path, write) -> None:
    """Replace a file atomically with what `write(handle)` writes to a binary
    handle -- `atomic_write_text` for writers such as pq.write_table.

    An existing file keeps its permission bits; a new one gets the umask's.
    Refuse replay names and headers, links, device nodes and pipes."""
    target, mode = _checked_output(path)
    parent = target.parent
    parent.mkdir(parents=True, exist_ok=True)
    # A short name, since the destination's may be at the limit. Not mkstemp, which is 0600.
    temporary = parent / f".vrfkit-{os.urandom(8).hex()}.tmp"
    handle = temporary.open("xb")
    try:
        with handle:
            if os.name == "posix" and mode is not None:
                # Before the first byte, so the copy is never more readable than the original.
                os.fchmod(handle.fileno(), mode)
            write(handle)
            handle.flush()
            os.fsync(handle.fileno())
        # A slow writer may have given another process time to change the entry.
        require_regular_output(target)
        os.replace(temporary, target)
    except BaseException:
        try:
            temporary.unlink(missing_ok=True)
        except OSError:
            best_effort_stderr(f"warning: could not remove temporary file {temporary.name}")
        raise


def _backup_output(out: Path, backup: Path) -> None:
    """Keep a recovery file outside the stage, without replacing an older one."""
    try:
        os.link(out, backup)
    except FileExistsError:
        raise
    except OSError:
        # FAT and some network volumes do not support hard links.
        with (out.open("rb") as src,
              open(backup, "xb", opener=lambda p, flags: os.open(p, flags, 0o600)) as dst):
            shutil.copyfileobj(src, dst)
            dst.flush()
            os.fsync(dst.fileno())


def _roll_back(out, backup, staged, other_stage, had_output, label) -> bool:
    """Undo a first rename whose partner failed. False keeps the backup."""
    try:
        restore = not path_exists(staged) and path_exists(other_stage)
    except OSError as exc:
        # An uncertain rename outcome must not discard a recovery copy.
        recovery = f" Check {backup} for the previous file." if had_output else ""
        best_effort_stderr(f"FAILED: cannot verify {label} publication: {exc}.{recovery}")
        return False
    if not restore:
        return True
    # Only the first rename completed. Keep its backup outside the staging
    # directory if the restore also fails.
    try:
        if had_output:
            os.replace(backup, out)
        else:
            out.unlink()
    except OSError as exc:
        action = (f"restore the previous {label} file from {backup}"
                  if had_output else f"remove the new {label} file at {out}")
        best_effort_stderr(f"FAILED: {action}: {exc}")
    return False


@contextmanager
def staged_pair(out: Path, other: Path, *, label="output"):
    """Stage two files beside their destinations, rolling back a failed second replace.

    Each rename is atomic on its own volume. Readers can see the intermediate
    state between renames, and a process that is killed cannot roll back.
    """
    out, other = require_regular_output(out), require_regular_output(other)
    if out.is_relative_to(other) or other.is_relative_to(out) or _same_entry(out, other):
        raise ValueError("paired outputs must be separate files")
    out.parent.mkdir(parents=True, exist_ok=True)
    other.parent.mkdir(parents=True, exist_ok=True)
    with staging_directory(out.parent) as first, staging_directory(other.parent) as second:
        staged, other_stage = first / "first", second / "second"
        yield staged, other_stage
        # The stage names record whether each rename took effect, even if a
        # signal arrives between the system call and its return to Python.
        for source, target in ((staged, out), (other_stage, other)):
            _, mode = _checked_output(target)
            source.stat()
            if os.name == "posix" and mode is not None:
                source.chmod(mode)
        backup = first.with_suffix(".previous")
        had_output = path_exists(out)
        # Keep a recovery copy by default, including during rollback itself.
        discard = False
        own_backup = had_output
        try:
            if had_output:
                try:
                    _backup_output(out, backup)
                except FileExistsError:
                    own_backup = False
                    raise
            os.replace(staged, out)
            # Only now may a previously absent case-only alias resolve.
            if _same_entry(out, other):
                raise ValueError("paired outputs must be separate files")
            require_regular_output(other)
            os.replace(other_stage, other)
        except BaseException:
            discard = _roll_back(out, backup, staged, other_stage, had_output, label) and own_backup
            raise
        else:
            discard = had_output
        finally:
            if discard:
                try:
                    backup.unlink(missing_ok=True)
                except OSError as exc:
                    best_effort_stderr(f"WARNING: previous output remains at {backup}: {exc}")


def _signed_integer(token):
    # Rust renders a negative-zero float as -0. Python's int loses the sign.
    return -0.0 if token == "-0" else int(token)


def _strict_options(error=ValueError, duplicate="duplicate JSON key", constant="nonfinite JSON value",
                    preserve_negative_zero=False):
    """Use the same JSON hooks for individual documents and streamed records."""
    def unique(pairs):
        result = {}
        for key, value in pairs:
            if key in result:
                raise error(duplicate)
            result[key] = value
        return result

    def refuse(_):
        raise error(constant)

    def finite(token):
        # parse_constant sees Infinity but a numeric token like 1e309 bypasses it.
        value = float(token)
        if not math.isfinite(value):
            raise error(constant)
        return value

    return dict(object_pairs_hook=unique, parse_constant=refuse, parse_float=finite,
                parse_int=_signed_integer if preserve_negative_zero else None)


_MAX_JSON_DEPTH = 512
_JSON_STRUCT = re.compile(r'"(?:\\.|[^"\\])*"|[\[\]{}]')


def _check_json_depth(data, error=ValueError):
    """Reject deeply nested JSON deterministically even on iterative decoders."""
    if isinstance(data, (bytes, bytearray)):
        if data.count(b"[") + data.count(b"{") <= _MAX_JSON_DEPTH:
            return
        try:
            text = data.decode("utf-8")
        except UnicodeDecodeError:
            return
    elif isinstance(data, str):
        if data.count("[") + data.count("{") <= _MAX_JSON_DEPTH:
            return
        text = data
    else:
        return
    depth = 0
    for match in _JSON_STRUCT.finditer(text):
        token = match.group(0)
        if token in ("[", "{"):
            depth += 1
            if depth > _MAX_JSON_DEPTH:
                raise error("JSON nesting is too deep")
        elif token in ("]", "}"):
            depth = max(0, depth - 1)


def strict_json_loads(data, error=ValueError, duplicate="duplicate JSON key",
                      constant="nonfinite JSON value", *, preserve_negative_zero=False):
    """Decode JSON, raising `error(message)` on duplicates and nonfinite floats."""
    _check_json_depth(data, error)
    try:
        return json.loads(data, **_strict_options(error, duplicate, constant, preserve_negative_zero))
    except RecursionError as exc:
        raise error("JSON nesting is too deep") from exc


def load_manifest(export: Path) -> dict:
    """Read an export's UTF-8 JSON object. Readers validate their own fields."""
    manifest = strict_json_loads((export / "manifest.json").read_text(encoding="utf-8"))
    if not isinstance(manifest, dict):
        raise ValueError("manifest.json must contain a JSON object")
    return manifest


_JSON_ESCAPE = re.compile(r"\\\\|\\u([0-9a-fA-F]{4})")


def _unescape_marker(match):
    # A doubled slash escapes the slash itself, so "\\u0061" is not "a".
    return chr(int(match[1], 16)) if match[1] else match[0]


def iter_json_objects(path: Path, contains: str | tuple[str, ...] = ""):
    """Read strict UTF-8 NDJSON, skipping unrelated lines before parsing.

    The C# reference may start with a UTF-8 BOM. Any of the supplied
    substrings passes the prefilter, including Unicode-escaped spellings.
    The caller checks the event type.
    """
    decode = json.JSONDecoder(**_strict_options()).decode
    word, alternatives = (contains, ()) if isinstance(contains, str) else ("", contains)
    with path.open(encoding="utf-8-sig") as source:
        for i, line in enumerate(source, 1):
            if word not in line or (alternatives and not any(map(line.__contains__, alternatives))):
                if "\\u" not in line:
                    continue
                probe = _JSON_ESCAPE.sub(_unescape_marker, line)
                if word not in probe or (alternatives and not any(map(probe.__contains__, alternatives))):
                    continue
            if not line.strip():
                continue
            _check_json_depth(line, ValueError)
            try:
                obj = decode(line)
            except RecursionError as exc:
                raise ValueError("JSON nesting is too deep") from exc
            if not isinstance(obj, dict):
                raise ValueError(f"expected a JSON object on line {i}")
            yield obj
