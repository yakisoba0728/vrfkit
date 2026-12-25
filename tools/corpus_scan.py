"""Shared `.vrf` discovery for validate_corpus.py and
check_decode_errors_corpus.py, so the two cannot scan different sets as "the
corpus" without saying so.

Non-recursive by default: a subdirectory need not hold more of the same
corpus (the live client's `Demos/old` holds replays it is about to rotate out,
possibly across a build boundary). `--recursive` opts in on both tools.
`discover()` always counts the `.vrf` files a non-recursive scan leaves out,
and the directory links no scan follows; callers print both counts
unconditionally, zero included. A caller's
`limit` applies after discovery, so `excluded` is only ever the recursion
setting's doing.
"""
from __future__ import annotations

import os
import sys
from collections.abc import Iterator
from dataclasses import dataclass
from operator import attrgetter
from pathlib import Path

from atomic_io import console, is_dir, is_file, is_link, walk_directories

# Path ordering is component-wise. On POSIX the parts need no case folding.
_ORDER = attrgetter("parts") if os.name == "posix" else None


@dataclass(frozen=True)
class CorpusScan:
    """What one discovery call found, and how it looked."""

    files: list[Path]
    scanned_root: Path
    recursive: bool
    #: `.vrf` files under `scanned_root`, in subdirectories, NOT included in
    #: `files` because `recursive` was False. Always 0 when `recursive` is True.
    #: None when the caller could not count them; `scope_line` prints `?`.
    excluded: int | None
    #: Directory links and junctions met by the walk, which follows none.
    linked_dirs: int | None = 0


def _linked_directory(path: Path) -> bool:
    """Count a link whose target cannot be examined: no scan follows it either way."""
    if not is_link(path):
        return False
    try:
        return is_dir(path)
    except OSError:
        return True


def _replays(root: Path, recursive: bool, links: list | None = None) -> Iterator[tuple[bool, Path]]:
    for directory, entries, _ in walk_directories(root, recursive=recursive):
        top = directory == root
        for path in entries:
            if links is not None and _linked_directory(path):
                links.append(path)
            if path.suffix.casefold() == ".vrf" and is_file(path):
                yield top, path


def find_replays(root: Path, recursive: bool) -> list[Path]:
    """Replay files by suffix, case-insensitively on every host
    (`Path.glob("*.vrf")` follows the filesystem's case rules); a directory
    named `x.vrf` is not one."""
    return sorted((path for _, path in _replays(root, recursive)), key=_ORDER)


def discover(root: Path, recursive: bool) -> CorpusScan:
    """The `.vrf` files that make up the corpus at `root`; `excluded` and
    `linked_dirs` are counted in the same walk, never guessed."""
    files, links = [], []
    excluded = 0
    for top, path in _replays(root, recursive=True, links=links):
        if recursive or top:
            files.append(path)
        else:
            excluded += 1
    files.sort(key=_ORDER)
    return CorpusScan(files=files, scanned_root=root, recursive=recursive, excluded=excluded,
                      linked_dirs=len(links))


def replay_label(path: Path, index: int, redact_identifiers: bool) -> str:
    """A diagnostic label: under redaction `replay-NNNN`, stable within one
    sorted sweep, since filenames are often account- or session-derived."""
    return f"replay-{index:04d}" if redact_identifiers else path.name


def diagnostic(detail: str, redact_identifiers: bool) -> str:
    """Strip subprocess tails that may echo private input metadata."""
    if not redact_identifiers:
        return detail
    return detail.partition(":")[0]


def discover_for_cli(root: Path, recursive: bool, redact_identifiers: bool) -> CorpusScan | None:
    """Keep private paths out of discovery errors as well as per-replay diagnostics."""
    try:
        return discover(root, recursive)
    except OSError as exc:
        detail = type(exc).__name__ + (" (identifiers redacted)" if redact_identifiers else f": {exc}")
        console(f"FAILED: cannot read corpus: {detail}", file=sys.stderr)
        return None


def scope_line(scan: CorpusScan, redact_identifiers: bool = False, *, hint: bool = True) -> str:
    """One line stating the corpus scope, zeros included. `hint` is False for
    a caller that has no --recursive option to suggest."""
    mode = "recursive" if scan.recursive else "top-level only"
    root = "<private corpus>" if redact_identifiers else str(scan.scanned_root)
    excluded, linked = ("?" if n is None else n for n in (scan.excluded, scan.linked_dirs))
    line = (f"corpus scope: {len(scan.files)} .vrf file(s) under "
            f"{root} ({mode}); {excluded} more in "
            f"subdirectories excluded")
    if hint and not scan.recursive:
        line += " (pass --recursive to include)"
    return f"{line}; {linked} linked directories not followed"
