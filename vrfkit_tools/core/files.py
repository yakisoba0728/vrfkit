"""Filesystem identity, traversal and the physical native export file set."""

from __future__ import annotations

import hashlib
import os
import stat
import sys
from collections.abc import Iterator
from pathlib import Path

from .json_io import PathArg

PARQUET_FILES = ("fields", "movement", "actors", "net_guids", "events", "partials")
CHECKPOINT_PARQUET_FILES = tuple(
    "checkpoint_" + name
    for name in ("fields", "actors", "net_guids", "blocks", "guid_entries", "export_groups", "export_fields")
)
EXPORT_FILENAMES = (
    "manifest.json",
    *(name + ".parquet" for name in PARQUET_FILES + CHECKPOINT_PARQUET_FILES),
)


def _info(path: PathArg, *, follow: bool = True) -> os.stat_result | None:
    """Path.exists would also suppress permission and I/O errors on Python 3.14."""
    try:
        return Path(path).stat() if follow else Path(path).lstat()
    except (FileNotFoundError, NotADirectoryError) as error:
        if getattr(error, "winerror", None) == 1921:
            raise
        return None


def path_exists(path: PathArg) -> bool:
    return _info(path) is not None


def path_lexists(path: PathArg) -> bool:
    return _info(path, follow=False) is not None


def is_file(path: PathArg) -> bool:
    info = _info(path)
    return info is not None and stat.S_ISREG(info.st_mode)


def is_dir(path: PathArg) -> bool:
    info = _info(path)
    return info is not None and stat.S_ISDIR(info.st_mode)


def is_link(path: PathArg) -> bool:
    info = _info(path, follow=False)
    return info is not None and (
        stat.S_ISLNK(info.st_mode)
        or (
            os.name == "nt"
            and getattr(info, "st_reparse_tag", None)
            == getattr(stat, "IO_REPARSE_TAG_MOUNT_POINT", 0xA0000003)
        )
    )


def walk_directories(
    root: PathArg, *, recursive: bool = True
) -> Iterator[tuple[Path, list[Path], list[Path]]]:
    stack = [Path(root)] if is_dir(root) else []
    while stack:
        directory = stack.pop()
        with os.scandir(directory) as listing:
            entries = [Path(item.path) for item in listing]
        children = [p for p in entries if not is_link(p) and is_dir(p)] if recursive else []
        yield directory, entries, children
        stack.extend(children if sys.version_info >= (3, 13) else reversed(children))


def export_inputs(export: PathArg) -> list[Path]:
    return [Path(export) / name for name in EXPORT_FILENAMES]


def protected_tables(export: PathArg) -> Iterator[Path]:
    yield from export_inputs(export)
    if is_dir(export):
        for entry in Path(export).iterdir():
            if entry.name not in EXPORT_FILENAMES and (
                entry.suffix.lower() == ".parquet" or entry.name.lower() == "manifest.json"
            ):
                yield entry


def file_stamp(path: PathArg) -> tuple[int, int, int, int, int]:
    s = os.stat(path)
    return s.st_dev, s.st_ino, s.st_size, s.st_mtime_ns, s.st_ctime_ns


def sha256_file(path: PathArg) -> str:
    with open(path, "rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()
