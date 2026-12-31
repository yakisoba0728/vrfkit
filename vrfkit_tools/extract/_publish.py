"""Route a view to its typed producer and publish it with source/input receipts."""
from __future__ import annotations

import importlib
import os
from collections.abc import Callable, Mapping
from dataclasses import dataclass, field
from pathlib import Path

from ..parquet import Export
from ..parquet._io import (CHECKPOINTS, MAIN, Guard, ManifestReader, PathArg, check_hashes, check_path, check_tree,
                           digest, exists, generation,
                           hashes, read_document, source_hashes, staging, stream_writers, write_document,
                           write_streams)
from ..parquet.reader import write_table
from ..wire import InputError
from ._model import Report, Table
from ._views import ALL_DIRECTORIES, ALL_VIEWS, CHECKPOINT_REQUIRED, OPTIONS


@dataclass(frozen=True, slots=True)
class Publication:
    view: str
    path: Path = field(repr=False)
    counts: Mapping
    output_sha256: Mapping[str, str] = field(repr=False)
    problems: tuple[str, ...]


def _inputs(name: str, checkpoints: bool) -> tuple[str, ...]:
    if name not in ALL_DIRECTORIES and name not in {"match_observations", "kill_ledger"}:
        return ()
    inputs = MAIN
    if name == "round_participants":
        inputs = tuple(k for k in MAIN if k != "net_guids.parquet")
    if name in CHECKPOINT_REQUIRED or name == "firing":
        inputs = tuple(k for k in MAIN if k != "events.parquet")
    if name in {"ground_volumes", "patch_geometry"}:
        return (*inputs, CHECKPOINTS[1], *CHECKPOINTS[3:5])
    if name in {"lives", "firing", "blinds", "cellular_patches"}:
        inputs += ("movement.parquet",)
    if checkpoints or name in CHECKPOINT_REQUIRED or name == "kill_ledger":
        inputs += CHECKPOINTS[:5]
    return inputs


def _directory(folder: Path, report: Report, *, source: Export, before: dict,
               sources: dict, extra_files=None, written=None) -> Callable[[dict], dict[str, str]]:
    """Stage all output rows, then bind receipts to the final input digest map."""
    original = folder.lstat()
    sizes, files = write_streams(folder, report.streams)
    if written is not None:
        sizes.update(written[0])
        files.update(written[1])
    if extra_files:
        files.update(extra_files)
    counts = dict(report.counts)
    for name, size in sizes.items():
        expected = report.stream_sizes.get(name, counts.get(name, size))
        if type(expected) is not int or size != expected:
            raise InputError("stream size disagrees with receipt")
    children = {}
    for name, inner in report.nested.items():
        if not name.isidentifier():
            raise InputError("invalid report name")
        path = folder / name
        path.mkdir()
        inputs = before
        if name == "effects":
            inputs = {k: v for k, v in before.items() if k != "movement.parquet"}
        children[name] = _directory(path, inner, source=source, before=inputs, sources=sources)

    def seal(after):
        if check_path(folder) != folder or not folder.is_dir() or not os.path.samestat(folder.lstat(), original):
            raise InputError("report directory changed before publication")
        nested, seals = {}, {}
        for name, finish in children.items():
            child = finish(after)
            nested.update({f"{name}/{key}": value for key, value in child.items()})
            seals[name.removesuffix("s") + "_receipt_sha256"] = child["receipt.json"]
        # Only producers with an optional checkpoint stream declare with_checkpoints.
        receipt = dict(schema_version=1, replay_build=source.build, rejection_reasons={})
        receipt.update(report.metadata)
        receipt.update(seals)
        receipt.update(counts=counts, input_sha256_before=before,
                       input_sha256_after={key: after[key] for key in before},
                       output_sha256=files, source_sha256=sources)
        target = folder / "receipt.json"
        if exists(target):
            raise InputError("unexpected receipt before publication")
        checksum = write_document(target, receipt)
        if read_document(target) != receipt:
            raise InputError("invalid receipt")
        return {**files, **nested, "receipt.json": checksum}

    return seal


def _seal_directory(folder, source, before, stamps, seal):
    # All streams are closed, including nested reports. Hash the complete input
    # set once more, then verify every staged byte and guard against rewrites
    # made during receipt serialization or the final tree check.
    after = hashes(source.root, before)
    if after != before:
        raise InputError("evidence changed during extraction")
    files = seal(after)
    check_tree(folder, files)
    if generation(source.root, before) != stamps:
        raise InputError("evidence changed during extraction")
    return files


def write_view(root: PathArg, *, view: str, out: PathArg, tracks: PathArg | None = None,
               recover_unresolved: bool = False, with_checkpoints: bool = False, strict: bool = False,
               with_directions: bool = False, with_beeps: bool = False, _verify: Guard | None = None,
               _sources: dict[str, str] | None = None) -> Publication:
    """Write a verified view. An evidence disagreement leaves prior file output intact."""
    if view not in ALL_VIEWS:
        raise InputError("unknown view")
    options = {}
    flags = dict(recover_unresolved=recover_unresolved, strict=strict, with_directions=with_directions,
                 with_beeps=with_beeps, with_checkpoints=with_checkpoints)
    for flag, value in flags.items():
        if type(value) is not bool or (value and view not in OPTIONS[flag]):
            raise InputError("unsupported view option")
        if value:
            options[flag] = value
    if tracks is not None and view != "active_effects":
        raise InputError("only active effects have tracks")
    base = check_path(Path(root))
    if (view in CHECKPOINT_REQUIRED or with_checkpoints or recover_unresolved) and not exists(base / "checkpoint_fields.parquet"):
        raise InputError("checkpoint fields are required")
    directory = view in ALL_DIRECTORIES
    inputs = _inputs(view, with_checkpoints)
    stamps = generation(base, inputs) if directory else None
    before = hashes(base, inputs)
    sources = _sources if _sources is not None else source_hashes() if inputs else {}
    manifest_reader = None if directory else ManifestReader()
    if directory:
        source = Export.open(base)
    else:
        source = Export(base, manifest_reader.read(base, optional=view in {"rounds", "active_effects"}))
    module = importlib.import_module(f"{__package__}.{view}")
    if view == "kill_ledger":
        options.update(inputs=before, sources=sources)
    destinations = [Path(out)]
    if tracks is not None:
        destinations.append(Path(tracks))
    files = {}
    problems = ()

    def guard():
        if _verify is not None:
            _verify()
        elif sources and _sources is None and sources != source_hashes():
            raise InputError("implementation changed during read")
        if directory:
            files.update(_seal_directory(stage[0], source, before, stamps, seal))
        else:
            check_hashes(base, before)
            for file, checksum in zip(stage, files.values(), strict=True):
                if digest(file) != checksum:
                    raise InputError("output changed before publication")

    refresh = view in {"active_effects", "spike_carrier"}
    with staging(base, *destinations, directory=directory, verify=guard,
                 refresh_derived=refresh, allow_hardlink=refresh, manifest_reader=manifest_reader) as stage:
        written = None
        if view in {"firing", "blinds", "ability_resources", "lives"}:
            # Only finalized witnesses may leave memory before the joins finish.
            if view == "firing":
                names = module.STREAMS
            elif view == "lives":
                names = ("damage",)
            else:
                names = ("clocks",)
            with stream_writers(stage[0], names) as (sinks, sizes, outputs):
                data = module.build(source, _sinks=sinks, **options)
            if data.streams.keys() != set(module.STREAMS) - sizes.keys():
                raise InputError("inconsistent streamed report")
            written = sizes, outputs
        else:
            data = module.build(source, **options)
        if isinstance(data, Table):
            if data.problems and view != "spike_carrier":
                raise InputError("unresolved table evidence")
            problems, counts = data.problems, data.counts
            write_table(stage[0], data.records, data.layout,
                        strict=view in {"rounds", "damage_events", "round_rewards"})
            if tracks is not None:
                second = module.tracks(source)
                write_table(stage[1], second.records, second.layout)
        elif isinstance(data, Report):
            if not directory:
                raise InputError("unexpected directory report")
            counts, problems = data.counts, data.problems
            seal = _directory(stage[0], data, source=source, before=before, sources=sources, written=written)
        elif isinstance(data, dict) and not directory:
            if view == "match_observations":
                data["provenance"] = dict(input_sha256=before, source_sha256=sources)
            counts = data.get("counts", {})
            files[destinations[0].name] = write_document(stage[0], data)
        else:
            raise InputError("unsupported view result")
        if isinstance(data, Table):
            for dest, file in zip(destinations, stage, strict=True):
                key = dest.name if dest.name not in files else "tracks/" + dest.name
                files[key] = digest(file)
    return Publication(view, destinations[0], counts, files, problems)
