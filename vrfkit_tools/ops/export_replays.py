"""Incremental local exports with receipt-bound inputs, polling and cooperative cancellation."""

from __future__ import annotations

import subprocess
import threading
import time
from collections import Counter
from collections.abc import Callable, Sequence
from contextlib import suppress
from dataclasses import dataclass, field
from pathlib import Path

from ..core import atomic_io as io
from ..core.errors import InvalidInput, InvalidOutputError, UsageError, require, service
from ..core.json_io import RECEIPT_BYTES, PathArg, read_object
from ..core.process import kill_tree, managed_process, signals

CANCEL_GRACE_SECONDS = 60
WORKING_PREFIX = ".working-"


@dataclass(frozen=True, slots=True)
class BatchOptions:
    checkpoints: bool = False
    low_resource: bool = False
    watch_seconds: int | None = None

    def __post_init__(self) -> None:
        interval = self.watch_seconds
        if type(self.checkpoints) is not bool or type(self.low_resource) is not bool:
            raise UsageError
        if interval is not None and (type(interval) is not int or not 5 <= interval <= threading.TIMEOUT_MAX):
            raise UsageError


@dataclass(frozen=True, slots=True)
class Scope:
    files: int
    excluded: int | None
    linked_dirs: int | None


@dataclass(frozen=True, slots=True)
class BatchResult:
    exported: int
    skipped: int
    failed: int
    cancelled: int
    scope: Scope

    @property
    def unchanged(self) -> int:
        return self.skipped

    @property
    def status(self) -> int:
        if self.cancelled:
            return 130
        return int(bool(self.failed) or not self.scope.files)


@dataclass(frozen=True, slots=True)
class _Discovery:
    inputs: tuple[Path, ...] = field(repr=False)
    scope: Scope


def _wait(
    child: subprocess.Popen, *, timeout: float | None = None, cancel: threading.Event | None = None
) -> int:
    # A bounded wait also makes foreground cancellation responsive on Windows.
    deadline = time.monotonic() + timeout if timeout is not None else None
    while True:
        if cancel is not None and cancel.is_set():
            raise KeyboardInterrupt
        try:
            return child.wait(timeout=0.5)
        except subprocess.TimeoutExpired:
            if deadline is not None and time.monotonic() >= deadline:
                raise


def run_child(command: Sequence[str], marker: Path, *, cancel: threading.Event | None = None) -> int:
    def stop(child: subprocess.Popen) -> None:
        try:
            marker.touch(exist_ok=False)
        except OSError:
            with suppress(OSError):
                child.terminate()
        try:
            with signals(cleanup=True):
                _wait(child, timeout=CANCEL_GRACE_SECONDS)
        except BaseException:  # noqa: BLE001 - A second interruption must still reap the child.
            kill_tree(child)

    # A native process may echo match metadata even on failure. Publish only pass totals.
    with managed_process(
        command, stop=stop, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL
    ) as child:
        return _wait(child, cancel=cancel)


def table_hashes(directory: Path, checkpoints: bool) -> dict[str, str]:
    require(io.is_dir(directory) and not io.is_link(directory))
    paths = [
        path for path in io.export_inputs(directory) if checkpoints or not path.name.startswith("checkpoint_")
    ]
    require(all(io.is_file(path) and not io.is_link(path) for path in paths))
    before = [io.file_stamp(path) for path in paths]
    digests = {path.name: io.sha256_file(path) for path in paths}
    require(before == [io.file_stamp(path) for path in paths], "export changed")
    return digests


def _existing(target: Path, receipt: dict) -> None:
    path = target / "receipt.json"
    if io.is_link(target) or not io.is_dir(target) or not io.is_file(path) or io.is_link(path):
        raise InvalidOutputError("unrecognized output")
    try:
        saved = read_object(path, limit=RECEIPT_BYTES, compressed=False)
    except InvalidInput:
        raise InvalidOutputError("output changed") from None
    require(
        saved.keys() == {"inputs", "tables"}
        and saved["inputs"] == receipt
        and saved["inputs"]["checkpoints"] is receipt["checkpoints"],
        "output changed",
    )
    require(saved["tables"] == table_hashes(target / "export", receipt["checkpoints"]), "output changed")


def _cancelled(cancel: threading.Event | None) -> None:
    if cancel is not None and cancel.is_set():
        raise KeyboardInterrupt


def export_one(
    source: Path,
    *,
    root: Path,
    executable: Path,
    binary_hash: str,
    options: BatchOptions,
    cancel: threading.Event | None = None,
) -> str:
    _cancelled(cancel)
    stamp = io.file_stamp(source)
    replay_hash = io.sha256_file(source)
    receipt = {"replay": replay_hash, "executable": binary_hash, "checkpoints": options.checkpoints}
    key = f"{replay_hash}-{binary_hash[:16]}-" + ("full" if options.checkpoints else "main")
    target = root / key
    if io.path_lexists(target):
        _existing(target, receipt)
        require(stamp == io.file_stamp(source) and binary_hash == io.sha256_file(executable), "input changed")
        return "skipped"
    with io.staging_directory(root, prefix=WORKING_PREFIX) as private:
        stage = private / "result"
        stage.mkdir()
        directory, marker = stage / "export", private / "cancel"
        command = [
            str(executable),
            "export",
            str(source),
            "--out",
            str(directory),
            "--progress",
            "--cancel-file",
            str(marker),
        ]
        if options.checkpoints:
            command.append("--checkpoints")
        if options.low_resource:
            command.append("--low-resource")
        _cancelled(cancel)
        status = run_child(command, marker) if cancel is None else run_child(command, marker, cancel=cancel)
        _cancelled(cancel)
        if status:
            raise InvalidInput("export failed")
        data = {"inputs": receipt, "tables": table_hashes(directory, options.checkpoints)}
        require(
            stamp == io.file_stamp(source)
            and replay_hash == io.sha256_file(source)
            and binary_hash == io.sha256_file(executable),
            "input changed",
        )
        io.atomic_write_json(stage / "receipt.json", data, indent=2, ensure_ascii=True)
        _cancelled(cancel)
        if io.path_lexists(target):
            raise InvalidOutputError("output appeared during export")
        stage.rename(target)
    return "exported"


def _scan(root: Path) -> _Discovery:
    files = []
    excluded = linked = 0
    require(io.is_dir(root), "missing input directory")
    try:
        for directory, entries, _ in io.walk_directories(root):
            for path in entries:
                if io.is_link(path) and io.is_dir(path):
                    linked += 1
                if path.suffix.casefold() == ".vrf" and io.is_file(path):
                    if directory == root:
                        files.append(path)
                    else:
                        excluded += 1
    except OSError:
        # A protected nested directory affects the excluded count alone.
        files = [p for p in root.iterdir() if p.suffix.casefold() == ".vrf" and io.is_file(p)]
        return _Discovery(tuple(sorted(files)), Scope(len(files), None, None))
    return _Discovery(tuple(sorted(files)), Scope(len(files), excluded, linked))


@service
def export_replays(
    source_dir: PathArg,
    *,
    output_dir: PathArg,
    executable: PathArg,
    options: BatchOptions = BatchOptions(),
    cancel: threading.Event | None = None,
    progress: Callable[[BatchResult], None] | None = None,
    item: Callable[[int, str], None] | None = None,
) -> BatchResult:
    """Export top-level files serially. Watch mode considers only two consecutive stable observations."""
    directory, program = Path(source_dir), Path(executable)
    if not io.is_dir(directory) or not io.is_file(program) or not isinstance(options, BatchOptions):
        raise UsageError
    directory, program = directory.resolve(strict=True), program.resolve(strict=True)
    root = Path(output_dir).resolve()
    if root.is_relative_to(directory) or root == program:
        raise UsageError
    root.mkdir(parents=True, exist_ok=True)
    done: dict[Path, tuple[tuple[int, ...], str]] = {}
    prior: dict[Path, tuple[tuple[int, ...], str]] = {}
    scope = Scope(0, None, None)
    last_scope = None
    totals: Counter[str] = Counter()
    interval = options.watch_seconds
    try:
        with signals():
            while True:
                _cancelled(cancel)
                try:
                    binary = io.sha256_file(program)
                    found = _scan(directory)
                except (OSError, InvalidInput):
                    if interval is None:
                        raise
                    last_scope = None
                    if progress:
                        progress(BatchResult(0, 0, 1, 0, Scope(0, None, None)))
                else:
                    scope = found.scope
                    current: dict[Path, tuple[tuple[int, ...], str]] = {}
                    counts: Counter[str] = Counter()
                    for index, path in enumerate(found.inputs, 1):
                        _cancelled(cancel)
                        try:
                            stamp = current[path] = io.file_stamp(path), binary
                            if interval and (prior.get(path) != stamp or done.get(path) == stamp):
                                continue
                            result = export_one(
                                path,
                                root=root,
                                executable=program,
                                binary_hash=binary,
                                options=options,
                                cancel=cancel,
                            )
                            done[path] = stamp
                        except (OSError, ValueError, subprocess.SubprocessError):
                            result = "failed"
                        counts[result] += 1
                        totals[result] += 1
                        if item:
                            item(index, result)
                    if progress and (last_scope != scope or counts):
                        progress(
                            BatchResult(counts["exported"], counts["skipped"], counts["failed"], 0, scope)
                        )
                    last_scope = scope
                    if interval is None:
                        break
                    prior = current
                    done = {key: value for key, value in done.items() if key in current}
                if cancel is None:
                    time.sleep(interval)
                else:
                    cancel.wait(interval)
    except KeyboardInterrupt:
        totals["cancelled"] = 1
    return BatchResult(totals["exported"], totals["skipped"], totals["failed"], totals["cancelled"], scope)
