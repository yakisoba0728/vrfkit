"""NDJSON report counts, source closure and receipt hashes."""

from __future__ import annotations

import ast
from collections import Counter
from collections.abc import Iterable, Mapping
from pathlib import Path
from typing import TextIO

from .atomic_io import (
    PACKAGE,
    is_dir,
    is_file,
    is_link,
    report_hashes,
    require_descendant,
    sha256_file,
    write_line,
)
from .errors import require
from .json_io import PathArg

CHECKPOINTS = tuple(
    "checkpoint_" + name + ".parquet"
    for name in ("fields", "actors", "net_guids", "export_groups", "export_fields")
)


def _imports(script: Path, root: Path) -> Iterable[Path]:
    """Follow local imports including aliased, nested and relative imports."""
    for node in ast.walk(ast.parse(script.read_bytes())):
        if isinstance(node, ast.ImportFrom):
            base = script.parent
            if node.level:
                for _ in range(node.level - 1):
                    base = base.parent
                if not base.is_relative_to(root):
                    continue
            else:
                base = root.parent
            path = base.joinpath(*(node.module or "").split("."))
            modules = [path, *(path / alias.name for alias in node.names)]
        elif isinstance(node, ast.Import):
            modules = [root.parent.joinpath(*alias.name.split(".")) for alias in node.names]
        else:
            continue
        for module in modules:
            if module.is_relative_to(root):
                for candidate in (module.with_suffix(".py"), module / "__init__.py"):
                    if is_file(candidate):
                        yield require_descendant(candidate, root)


def source_files(script: PathArg, *, root: PathArg = PACKAGE) -> tuple[str, ...]:
    """Sorted paths relative to the package root, independent of installation."""
    base = Path(root).resolve(strict=True)
    pending = [require_descendant(base / script, base)]
    found: set[Path] = set()
    while pending:
        path = pending.pop()
        if path in found:
            continue
        found.add(path)
        pending.extend(_imports(path, base))
    return tuple(sorted(path.relative_to(base).as_posix() for path in found))


def package_hashes(root: PathArg = PACKAGE) -> dict[str, str]:
    """Reconstruct the installed producer's complete source and runtime data map."""
    base = Path(root)
    require(not is_link(base) and is_dir(base))
    pending = [base]
    hashes = {}
    while pending:
        directory = pending.pop()
        for path in directory.iterdir():
            require(not is_link(path), "linked package entry")
            if is_dir(path):
                if path.name != "__pycache__":
                    pending.append(path)
            elif path.suffix not in (".pyc", ".pyo"):
                require(is_file(path), "non-file in package")
                hashes[path.relative_to(base).as_posix()] = sha256_file(path)
    return dict(sorted(hashes.items()))


def artifact_hashes(
    stage: PathArg, script: PathArg, streams: Iterable[str], *reports: str, sources_key: str = "tools_sha256"
) -> dict:
    outputs = [f"{report}/receipt.json" for report in reports] + [name + ".ndjson" for name in streams]
    hashes = report_hashes(stage, source_files(script), outputs=outputs)
    return {"artifacts_sha256": hashes["output_sha256"], sources_key: hashes["source_sha256"]}


def stream_hashes(stage: PathArg, script: PathArg, *streams: str, **aliases: str) -> dict:
    hashes = report_hashes(stage, source_files(script), outputs=(name + ".ndjson" for name in streams))
    sources = hashes["source_sha256"]
    result = {"source_sha256": sources}
    for name in streams:
        result[name + "_sha256"] = hashes["output_sha256"][name + ".ndjson"]
    for key, name in aliases.items():
        result[key + "_sha256"] = sources[name]
    return result


def closed_counts(counts: Mapping[str, int], names: Iterable[str]) -> dict[str, int]:
    result = {key: counts.get(key, 0) for key in names}
    require(counts.keys() <= result.keys(), "undeclared counter")
    require(all(type(n) is int and n >= 0 for n in result.values()), "invalid counter")
    return result


class Report:
    """Mutable writer, with the receipt built only once its files are closed."""

    def __init__(self, files: Mapping[str, TextIO], names: Iterable[str]) -> None:
        self.files = files
        self.names = tuple(names)
        self.counts = Counter(dict.fromkeys(self.names, 0))
        self.reasons: Counter[str] = Counter()

    def reject(self, reason: str, number: int = 1) -> None:
        require(type(number) is int and number >= 0)
        self.reasons[reason] += number
        self.counts["rejected"] += number

    def emit(self, name: str, row: dict) -> None:
        write_line(self.files[name], row)
        self.counts[name] += 1
        status = row.get("status", "decoded")
        if status != "decoded":
            self.reject(status)

    def receipt(
        self,
        stage: PathArg,
        sources: Iterable[str] | Mapping[str, str],
        build: str,
        *,
        rejection_keys: tuple[str, ...] = ("rejected",),
        **details: object,
    ) -> dict:
        require(
            self.reasons.total() == sum(self.counts[key] for key in rejection_keys),
            "inconsistent rejection tally",
        )
        return dict(
            schema_version=1,
            replay_build=build,
            counts=closed_counts(self.counts, self.names),
            rejection_reasons=dict(self.reasons),
            **report_hashes(stage, sources),
            **details,
        )
