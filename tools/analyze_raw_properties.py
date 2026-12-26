"""Measure preserved, uninterpreted replicated-property payloads.

A corpus instrument, not a decoder: it assigns no names or types. A handle,
compatible checksum, bit width and group path measure whether a wire shape
recurs, not what the property means.

One replay at a time is exported into a private temporary directory, its
``fields.parquet`` columns streamed into the aggregate and the directory
removed, so peak temporary storage is one export. The default is a
deterministic size-stratified sample of the newest three builds found;
``--all`` is the exhaustive sweep.

Output is identifier-redacted by construction: build labels, counts, bit
widths and anonymous ranks only, never replay paths or filenames, friendly
names, group paths, actor/object/channel IDs, handles, compatible checksums,
or payload bytes or hashes.

An unnamed property row with no ``raw_bits``, or whose byte length cannot hold
its declared ``bit_count`` exactly, is an integrity failure (exit 1): it can
be neither interpreted today nor recovered by a future decoder.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import re
import subprocess
import sys
import tempfile
from collections import Counter, defaultdict
from dataclasses import dataclass, field
from pathlib import Path
from typing import Iterable

import pyarrow.compute as pc
import pyarrow.parquet as pq

import corpus_scan
from atomic_io import load_manifest
from check_component_remaps import is_cnc_row
from export_scan import RELEASE_LABEL as BUILD_LABEL
from wire_bits import VALUE_COLUMNS, column_rows, present, require_selected_keys, text_mask, value_masks


CLASS_NET_CACHE_SUFFIX = "_ClassNetCache"
#: A run without --build samples the newest this many builds found.
DEFAULT_BUILD_COUNT = 3
#: A build label is ``MM.mm`` or, for a regional branch, ``china-MM.mm``; the
#: header spells them ``release-13.04`` / ``release-china-13.11``.
BUILD_PATTERN = re.compile(rf"(?:\+\+Ares-Core\+)?release-({BUILD_LABEL})")
#: Seconds one ``vrfkit`` child may run: an inspect reads one header; an export
#: decodes a whole replay. A hung child must end the run, not stall it.
INSPECT_TIMEOUT_SECONDS = 120
EXPORT_TIMEOUT_SECONDS = 3600
UPDATE_KEYS = ("packet_id", "channel_index", "actor_net_guid")
_IDENTITY = (*UPDATE_KEYS, "object_net_guid", "group_path", "handle")
_PAYLOAD = ("compatible_checksum", "bit_count", "raw_bits")
UNNAMED_COLUMNS = (*_IDENTITY, *_PAYLOAD)
FIELD_COLUMNS = (*_IDENTITY, "field_name", *_PAYLOAD, *VALUE_COLUMNS)


# Structural keys are intentionally private implementation details.  They are
# used to compare rows, then discarded.  render_report never includes one.
FieldShape = tuple[str, int, int | None, int]
BlockShape = tuple[str, tuple[tuple[int, int | None, int], ...]]


@dataclass
class Recurrence:
    """Occurrence and payload-variation evidence for one structural shape."""

    rows: int = 0
    replay_ordinals: set[int] = field(default_factory=set)
    builds: set[str] = field(default_factory=set)
    rows_by_build: Counter[str] = field(default_factory=Counter)
    first_payload_digest: bytes | None = None
    payload_varied: bool = False

    def observe(
        self, payload: bytes, replay_ordinal: int, build: str,
    ) -> None:
        digest = hashlib.blake2b(payload, digest_size=16).digest()
        if self.first_payload_digest is None:
            self.first_payload_digest = digest
        elif digest != self.first_payload_digest:
            self.payload_varied = True
        self.rows += 1
        self.replay_ordinals.add(replay_ordinal)
        self.builds.add(build)
        self.rows_by_build[build] += 1


@dataclass
class BlockRecurrence:
    blocks: int = 0
    replay_ordinals: set[int] = field(default_factory=set)
    builds: set[str] = field(default_factory=set)
    blocks_by_build: Counter[str] = field(default_factory=Counter)

    def observe(self, replay_ordinal: int, build: str) -> None:
        self.blocks += 1
        self.replay_ordinals.add(replay_ordinal)
        self.builds.add(build)
        self.blocks_by_build[build] += 1


@dataclass
class Inventory:
    """Aggregate with no source paths or filenames retained."""

    replay_count: int = 0
    build_replays: Counter[str] = field(default_factory=Counter)
    field_rows: Counter[str] = field(default_factory=Counter)
    property_rows: Counter[str] = field(default_factory=Counter)
    property_raw_only_rows: Counter[str] = field(default_factory=Counter)
    named_raw_only_rows: Counter[str] = field(default_factory=Counter)
    unnamed_rows: Counter[str] = field(default_factory=Counter)
    unnamed_raw_rows: Counter[str] = field(default_factory=Counter)
    unnamed_typed_rows: Counter[str] = field(default_factory=Counter)
    unnamed_without_raw_rows: Counter[str] = field(default_factory=Counter)
    unnamed_wrong_length_rows: Counter[str] = field(default_factory=Counter)
    unnamed_checksum_rows: Counter[str] = field(default_factory=Counter)
    unnamed_sentinel_handle_rows: Counter[str] = field(default_factory=Counter)
    unnamed_zero_rows: Counter[str] = field(default_factory=Counter)
    unnamed_byte_aligned_rows: Counter[str] = field(default_factory=Counter)
    unnamed_widths: dict[str, Counter[int]] = field(
        default_factory=lambda: defaultdict(Counter)
    )
    signatures: dict[FieldShape, Recurrence] = field(default_factory=dict)
    block_shapes: dict[BlockShape, BlockRecurrence] = field(default_factory=dict)

    @property
    def integrity_failures(self) -> int:
        return (
            sum(self.unnamed_without_raw_rows.values())
            + sum(self.unnamed_wrong_length_rows.values())
        )


@dataclass(frozen=True)
class ReplayCandidate:
    path: Path
    build: str
    size: int


def parse_build(text: str) -> str | None:
    """Read the public build label from redacted ``vrfkit inspect`` output."""
    branches = [line.partition(":")[2].strip() for line in text.splitlines() if line.lstrip().startswith("Branch:")]
    if len(branches) > 1:
        return None
    match = BUILD_PATTERN.fullmatch(branches[0] if branches else text)
    if match:
        try:
            build_sort_key(match[1])
        except ValueError:  # Python may reject a decimal too long for int().
            return None
        return match[1]
    return None


def build_sort_key(label: str) -> tuple[str, int, int]:
    """``(region, major, minor)``: numeric, so 13.10 outranks 13.9, and the
    unprefixed (global) builds sort before a regional one."""
    region, _, version = label.rpartition("-")
    major, minor = version.split(".")
    return region, int(major), int(minor)


def newest_builds(labels: Iterable[str], count: int = DEFAULT_BUILD_COUNT) -> tuple[str, ...]:
    """The `count` highest release labels, oldest first, compared as
    ``(region, major, minor)``."""
    if type(count) is not int or count <= 0:
        raise ValueError("build count must be positive")
    return tuple(sorted(set(labels), key=build_sort_key)[-count:])


def _run(vrfkit, verb, replay, *options, errors, timeout):
    # Capture diagnostics even on failure. The parser can echo private paths.
    return subprocess.run([str(vrfkit), verb, str(replay), *options], capture_output=True,
                          text=True, encoding="utf-8", errors=errors, timeout=timeout)


def inspect_build(vrfkit: Path, replay: Path) -> str | None:
    """Inspect one header without allowing a private path into diagnostics."""
    # Strict: the build label is parsed out of this text, and vrfkit writes
    # UTF-8, so a decode failure means corrupt output and must be loud.
    try:
        result = _run(vrfkit, "inspect", replay, "--redact-identifiers",
                      errors="strict", timeout=INSPECT_TIMEOUT_SECONDS)
    except (subprocess.TimeoutExpired, OSError):
        # Counted as an unreadable header; the exception text carries the path.
        return None
    if result.returncode != 0:
        return None
    return parse_build(result.stdout)


def stratified_sample(
    candidates: Iterable[ReplayCandidate], limit: int,
) -> list[ReplayCandidate]:
    """Deterministically span the observed file-size range (size is only a
    coordinate, never printed): the first N filenames would overrepresent a
    filename prefix, the newest N one capture session."""
    if type(limit) is not int or limit <= 0:
        raise ValueError("limit must be positive")
    ordered = sorted(candidates, key=lambda item: (item.size, item.path.name))
    if limit >= len(ordered):
        return ordered
    if limit == 1:
        return [ordered[len(ordered) // 2]]
    indices = [round(i * (len(ordered) - 1) / (limit - 1)) for i in range(limit)]
    return [ordered[index] for index in indices]


def _meaningful_bits(payload: bytes, bit_count: int) -> bytes:
    """Mask third-party padding in both the zero test and the variation tally."""
    full, remainder = divmod(bit_count, 8)
    if remainder and len(payload) > full:
        return payload[:full] + bytes([payload[full] & ((1 << remainder) - 1)])
    return payload[:full]


def _manifest_build(export_dir: Path) -> str:
    label = load_manifest(export_dir).get("replay_build")
    match = BUILD_PATTERN.fullmatch(label) if isinstance(label, str) else None
    if not match:
        raise ValueError("manifest has no release build label")
    return match[1]


def _observe_unnamed_rows(
    inventory: Inventory, selected, build: str, replay_ordinal: int,
    unnamed_blocks: dict,
) -> None:
    """Record each unnamed payload row's shape, and file it under its update."""
    widths = inventory.unnamed_widths[build]
    signatures = inventory.signatures
    wrong_length = aligned = zero = checksummed = sentinel = 0
    for (
        packet_id, channel_index, actor_net_guid, object_net_guid,
        group_path, handle, checksum, bit_count, raw,
    ) in column_rows(selected):
        if not isinstance(raw, bytes):
            raise ValueError("expected a binary raw_bits payload")
        if len(raw) != (bit_count + 7) // 8:
            wrong_length += 1
        widths[bit_count] += 1
        if bit_count % 8 == 0:
            aligned += 1
        payload = _meaningful_bits(raw, bit_count)
        zero += not any(payload)
        if checksum is not None:
            checksummed += 1
        if handle == 2**32 - 1:
            sentinel += 1
        signature = (group_path, handle, checksum, bit_count)
        recurrence = signatures.get(signature)
        if recurrence is None:
            recurrence = Recurrence()
            signatures[signature] = recurrence
        recurrence.observe(payload, replay_ordinal, build)

        block_key = packet_id, channel_index, actor_net_guid, object_net_guid, group_path
        unnamed_blocks[block_key].append((handle, checksum, bit_count))
    inventory.unnamed_raw_rows[build] += selected.num_rows
    for counter, count in (
        (inventory.unnamed_wrong_length_rows, wrong_length),
        (inventory.unnamed_byte_aligned_rows, aligned),
        (inventory.unnamed_zero_rows, zero),
        (inventory.unnamed_checksum_rows, checksummed),
        (inventory.unnamed_sentinel_handle_rows, sentinel),
    ):
        if count:
            counter[build] += count


def analyze_export(
    export_dir: Path, inventory: Inventory, replay_ordinal: int,
) -> str:
    """Stream one completed export into ``inventory`` and return its build."""
    build = _manifest_build(export_dir)

    with pq.ParquetFile(export_dir / "fields.parquet", pre_buffer=False) as parquet:
        missing = set(FIELD_COLUMNS) - set(parquet.schema_arrow.names)
        if missing:
            raise ValueError(f"fields.parquet is missing {len(missing)} required column(s)")

        # The adapter's key for one property update. Actor and object IDs group
        # this replay only; never copied into Inventory, they cannot be reported.
        unnamed_blocks: dict[
            tuple[int, int, int, int | None, str],
            list[tuple[int, int | None, int]],
        ] = defaultdict(list)

        def add(counter: Counter[str], mask) -> None:
            counter[build] += pc.sum(mask).as_py() or 0

        # Only unnamed property rows with a payload (under 0.2% of a 13.06 export)
        # reach Python, in physical order; every other counter is an Arrow mask count.
        for batch in parquet.iter_batches(columns=list(FIELD_COLUMNS), use_threads=False):
            prop = pc.invert(text_mask(batch, "group_path", pc.match_substring, CLASS_NET_CACHE_SUFFIX))
            if prop.null_count:
                raise ValueError("fields.parquet: null group_path")
            # An unresolved ClassNetCache block keeps its leaf's bare group name.
            prop = pc.and_(prop, pc.invert(text_mask(batch, "field_name", is_cnc_row)))
            inventory.field_rows[build] += batch.num_rows
            typed, _ = value_masks(batch)
            named = present(batch.column("field_name"))
            has_raw = present(batch.column("raw_bits"))
            raw_only = pc.and_(prop, pc.and_(has_raw, pc.invert(typed)))
            unnamed = pc.and_(prop, pc.invert(named))
            add(inventory.property_rows, prop)
            add(inventory.property_raw_only_rows, raw_only)
            add(inventory.named_raw_only_rows, pc.and_(raw_only, named))
            add(inventory.unnamed_rows, unnamed)
            add(inventory.unnamed_typed_rows, pc.and_(unnamed, typed))
            add(inventory.unnamed_without_raw_rows, pc.and_(unnamed, pc.invert(has_raw)))

            require_selected_keys(batch, unnamed, (*UPDATE_KEYS, "handle", "bit_count"),
                                  ("object_net_guid", "compatible_checksum"))
            selected = batch.select(UNNAMED_COLUMNS).filter(pc.and_(unnamed, has_raw))
            if selected.num_rows:
                _observe_unnamed_rows(inventory, selected, build, replay_ordinal,
                                      unnamed_blocks)

        for block_key, fields in unnamed_blocks.items():
            shape = (block_key[-1], tuple(fields))
            recurrence = inventory.block_shapes.setdefault(shape, BlockRecurrence())
            recurrence.observe(replay_ordinal, build)

        inventory.replay_count += 1
        inventory.build_replays[build] += 1
        return build


def export_and_analyze(
    vrfkit: Path,
    replay: ReplayCandidate,
    inventory: Inventory,
    replay_ordinal: int,
) -> None:
    """Export exactly one replay and delete it after streaming the fields."""
    with tempfile.TemporaryDirectory(prefix="vrfkit-raw-inventory-") as temp:
        output = Path(temp) / "export"
        # "replace": the captured text is never read (only the exit code
        # decides), so a decode error must not turn a finished export into a
        # crash.
        result = _run(vrfkit, "export", replay.path, "--out", str(output),
                      errors="replace", timeout=EXPORT_TIMEOUT_SECONDS)
        if result.returncode != 0:
            # Do not include captured stdout/stderr: parsers often echo source
            # paths in I/O failures, and this report promises not to expose one.
            raise RuntimeError(f"export exited {result.returncode}")
        build = analyze_export(output, inventory, replay_ordinal)
        if build != replay.build:
            raise RuntimeError("build changed between inspect and export")


def _percent(part: int, whole: int) -> str:
    return "0.00%" if whole == 0 else f"{part / whole * 100:.2f}%"


def _build_document(inventory: Inventory, build: str, eligible: int, analyzed: int) -> dict:
    preserved = inventory.unnamed_raw_rows[build]
    zero = inventory.unnamed_zero_rows[build]
    aligned = inventory.unnamed_byte_aligned_rows[build]
    return {
        "eligible_replays": eligible,
        "analyzed_replays": analyzed,
        "field_rows": inventory.field_rows[build],
        "replicated_property_rows": inventory.property_rows[build],
        "raw_only_property_rows": inventory.property_raw_only_rows[build],
        "named_raw_only_rows": inventory.named_raw_only_rows[build],
        "unnamed_rows": inventory.unnamed_rows[build],
        "unnamed_raw_rows": preserved,
        "unnamed_typed_rows": inventory.unnamed_typed_rows[build],
        "unnamed_missing_raw_rows": inventory.unnamed_without_raw_rows[build],
        "unnamed_wrong_raw_length_rows": inventory.unnamed_wrong_length_rows[build],
        "unnamed_checksum_rows": inventory.unnamed_checksum_rows[build],
        "unnamed_sentinel_handle_rows": inventory.unnamed_sentinel_handle_rows[build],
        "unnamed_zero_payload_rows": zero,
        "unnamed_nonzero_payload_rows": preserved - zero,
        "unnamed_byte_aligned_rows": aligned,
        "unnamed_non_byte_aligned_rows": preserved - aligned,
        "unnamed_widths_bits": {
            str(bits): count
            for bits, count in sorted(inventory.unnamed_widths[build].items())
        },
    }


def _build_reuse(signatures: list, shapes: list, build: str) -> dict:
    """How much of one build's signatures and layouts other builds also use."""
    return {
        "field_signatures": sum(item.rows_by_build[build] > 0 for item in signatures),
        "signature_rows": sum(item.rows_by_build[build] for item in signatures),
        "rows_using_cross_build_signature": sum(
            item.rows_by_build[build] for item in signatures if len(item.builds) > 1),
        "layouts": sum(item.blocks_by_build[build] > 0 for item in shapes),
        "layout_updates": sum(item.blocks_by_build[build] for item in shapes),
        "updates_using_cross_build_layout": sum(
            item.blocks_by_build[build] for item in shapes if len(item.builds) > 1),
    }


def _recurrence_document(inventory: Inventory, builds: list) -> dict:
    signatures = list(inventory.signatures.values())
    shapes = list(inventory.block_shapes.values())
    ranked_shapes = sorted(
        inventory.block_shapes.items(), key=lambda item: item[1].blocks, reverse=True
    )[:12]
    return {
        "field_signatures": len(signatures),
        "rows_in_repeated_signatures": sum(
            item.rows for item in signatures if item.rows > 1
        ),
        "signatures_seen_in_multiple_replays": sum(
            len(item.replay_ordinals) > 1 for item in signatures
        ),
        "signatures_seen_in_multiple_builds": sum(
            len(item.builds) > 1 for item in signatures
        ),
        "repeated_constant_payload_signatures": sum(
            item.rows > 1 and not item.payload_varied for item in signatures
        ),
        "varying_payload_signatures": sum(item.payload_varied for item in signatures),
        "property_updates_with_unnamed_rows": sum(item.blocks for item in shapes),
        "distinct_unnamed_layouts": len(shapes),
        "updates_in_repeated_layouts": sum(
            item.blocks for item in shapes if item.blocks > 1
        ),
        "layouts_seen_in_multiple_replays": sum(
            len(item.replay_ordinals) > 1 for item in shapes
        ),
        "layouts_seen_in_multiple_builds": sum(
            len(item.builds) > 1 for item in shapes
        ),
        "per_build": {build: _build_reuse(signatures, shapes, build) for build in builds},
        "top_anonymous_layouts": [
            {
                "rank": rank,
                "updates": recurrence.blocks,
                "fields_per_update": len(shape[1]),
                "replays": len(recurrence.replay_ordinals),
                "builds": len(recurrence.builds),
            }
            for rank, (shape, recurrence) in enumerate(ranked_shapes, 1)
        ],
    }


def summary_document(
    inventory: Inventory,
    eligible_by_build: Counter[str],
    selected_by_build: Counter[str],
    excluded: int,
    recursive: bool,
) -> dict:
    """The stable, identifier-free machine-readable report: aggregate-only.
    Neither the structural keys in ``inventory.signatures`` nor hashes of
    them appear; a hash would still be a persistent pseudonymous identifier.
    """
    return {
        "schema_version": 1,
        "identifier_redacted": True,
        "typing_inference_performed": False,
        "scope": {
            "recursive": recursive,
            "subdirectory_replays_excluded": excluded,
            "eligible_replays": sum(eligible_by_build.values()),
            "analyzed_replays": sum(selected_by_build.values()),
        },
        "builds": {build: _build_document(inventory, build, eligible_by_build[build],
                                          selected_by_build[build])
                   for build in sorted(eligible_by_build)},
        "structural_recurrence": _recurrence_document(inventory, sorted(selected_by_build)),
        "integrity": {
            "passed": inventory.integrity_failures == 0,
            "payload_preservation_violations": inventory.integrity_failures,
        },
    }


def _build_lines(build: str, d: dict, replays: int, widths: list) -> list[str]:
    return [
        f"=== release-{build} aggregate ===",
        f"replays: {replays}",
        f"field rows: {d['field_rows']}",
        f"replicated-property rows: {d['replicated_property_rows']}",
        f"raw-only property rows: {d['raw_only_property_rows']} "
        f"({_percent(d['raw_only_property_rows'], d['replicated_property_rows'])})",
        f"named raw-only / unnamed rows: {d['named_raw_only_rows']} / {d['unnamed_rows']}",
        f"unnamed rows preserving raw_bits: {d['unnamed_raw_rows']} "
        f"({_percent(d['unnamed_raw_rows'], d['unnamed_rows'])})",
        f"unnamed typed / missing raw_bits: {d['unnamed_typed_rows']} / {d['unnamed_missing_raw_rows']}",
        f"unnamed raw_bits with wrong byte length: {d['unnamed_wrong_raw_length_rows']}",
        "unnamed rows with compatible checksum / sentinel handle: "
        f"{d['unnamed_checksum_rows']} / {d['unnamed_sentinel_handle_rows']}",
        "unnamed zero / nonzero payload rows: "
        f"{d['unnamed_zero_payload_rows']} / {d['unnamed_nonzero_payload_rows']}",
        "unnamed byte-aligned / non-byte-aligned rows: "
        f"{d['unnamed_byte_aligned_rows']} / {d['unnamed_non_byte_aligned_rows']}",
        "top unnamed widths (bits:rows): "
        + (", ".join(f"{bits}:{count}" for bits, count in widths) or "none"),
        "",
    ]


def _recurrence_lines(recurrence: dict) -> list[str]:
    layouts = recurrence["top_anonymous_layouts"]
    return [
        "=== Anonymous structural recurrence ===",
        f"field signatures: {recurrence['field_signatures']}",
        f"rows in repeated signatures: {recurrence['rows_in_repeated_signatures']}",
        "signatures seen in multiple replays / builds: "
        f"{recurrence['signatures_seen_in_multiple_replays']} / "
        f"{recurrence['signatures_seen_in_multiple_builds']}",
        "repeated signatures with constant / varying payload: "
        f"{recurrence['repeated_constant_payload_signatures']} / "
        f"{recurrence['varying_payload_signatures']}",
        "property updates containing unnamed rows: "
        f"{recurrence['property_updates_with_unnamed_rows']}",
        f"distinct unnamed layouts: {recurrence['distinct_unnamed_layouts']}",
        f"updates in repeated layouts: {recurrence['updates_in_repeated_layouts']}",
        "layouts seen in multiple replays / builds: "
        f"{recurrence['layouts_seen_in_multiple_replays']} / "
        f"{recurrence['layouts_seen_in_multiple_builds']}",
        "per-build structural reuse:",
        *(
            f"  release-{build}: {item['field_signatures']} signatures; "
            f"{item['rows_using_cross_build_signature']}/"
            f"{item['signature_rows']} rows use a cross-build signature; "
            f"{item['layouts']} layouts; "
            f"{item['updates_using_cross_build_layout']}/"
            f"{item['layout_updates']} updates use a cross-build layout"
            for build, item in recurrence["per_build"].items()
        ),
        "top anonymous layouts (rank:updates,fields,replays,builds):",
        *(
            f"  {layout['rank']}:{layout['updates']},{layout['fields_per_update']},"
            f"{layout['replays']},{layout['builds']}"
            for layout in layouts
        ),
        *([] if layouts else ["  none"]),
    ]


def render_report(
    inventory: Inventory,
    eligible_by_build: Counter[str],
    selected_by_build: Counter[str],
    excluded: int,
    recursive: bool,
) -> str:
    """Render aggregate-only output; structural keys never leave this function."""
    document = summary_document(inventory, eligible_by_build, selected_by_build, excluded, recursive)
    lines = [
        "=== Raw replicated-property inventory (identifier-redacted) ===",
        (
            f"corpus scope: {sum(eligible_by_build.values())} eligible replay(s); "
            f"{excluded} replay(s) excluded by non-recursive discovery"
            if not recursive
            else f"corpus scope: {sum(eligible_by_build.values())} eligible replay(s); recursive"
        ),
    ]
    for build in sorted(eligible_by_build):
        lines.append(
            f"release-{build}: {eligible_by_build[build]} eligible, "
            f"{selected_by_build[build]} analyzed"
        )

    lines.append("")
    for build in sorted(selected_by_build):
        # The widths rank by count, ties in the inventory's insertion order.
        lines += _build_lines(build, document["builds"][build], inventory.build_replays[build],
                              inventory.unnamed_widths[build].most_common(12))
    lines += _recurrence_lines(document["structural_recurrence"])
    lines += [
        "",
        "integrity: FAIL -- unnamed property payload preservation "
        f"violations: {inventory.integrity_failures}"
        if inventory.integrity_failures
        else "integrity: PASS -- every unnamed property row preserved exact-length raw_bits",
        "typing note: recurrence is structural evidence only; no field name or "
        "type is inferred.",
    ]
    return "\n".join(lines)


def parse_args(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("vrfkit", type=Path)
    parser.add_argument("corpus", type=Path)
    parser.add_argument("--build", action="append", dest="builds",
                        help="release label to include, e.g. 13.04 or china-13.11; repeatable "
                             f"(default: the newest {DEFAULT_BUILD_COUNT} builds found)")
    parser.add_argument("--recursive", action="store_true")
    selection = parser.add_mutually_exclusive_group()
    selection.add_argument("--limit-per-build", type=int, default=6,
                           help="deterministic size-stratified sample per build (default: 6)")
    selection.add_argument("--all", action="store_true", help="analyze every replay in the selected builds")
    parser.add_argument("--format", choices=("text", "json"), default="text",
                        help="aggregate report format (default: text)")
    args = parser.parse_args(argv)
    if args.limit_per_build < 1:
        parser.error("--limit-per-build must be at least 1")
    if any(re.fullmatch(BUILD_LABEL, build) is None for build in args.builds or ()):
        parser.error("--build must be a release label such as 13.04 or china-13.11")
    return args


def _discover_candidates(args, requested: set):
    """(candidates by build, unreadable header count, scan), or an exit code."""
    scan = corpus_scan.discover_for_cli(args.corpus, args.recursive, redact_identifiers=True)
    if scan is None:
        return 1
    candidates: dict[str, list[ReplayCandidate]] = defaultdict(list)
    unreadable = 0
    for replay in scan.files:
        try:
            build = inspect_build(args.vrfkit, replay)
        except UnicodeDecodeError:
            # Strict decode is deliberate: corrupt output stays loud, but the
            # traceback and exception text must not carry a private path.
            print(
                "ERROR: UnicodeDecodeError: inspect output is not valid UTF-8; "
                "identifiers redacted",
                file=sys.stderr,
            )
            return 1
        if build is None:
            unreadable += 1
            continue
        if build in requested or not requested:
            try:
                size = replay.stat().st_size
            except OSError as error:
                print(f"ERROR: {type(error).__name__} reading replay size, source identifier redacted",
                      file=sys.stderr)
                return 1
            candidates[build].append(ReplayCandidate(replay, build, size))
    return candidates, unreadable, scan


def _select_replays(args, candidates, builds: tuple) -> list:
    selected: list[ReplayCandidate] = []
    for build in builds:
        available = candidates[build]
        selected.extend(available if args.all else stratified_sample(available, args.limit_per_build))
    selected.sort(key=lambda item: (item.build, item.size, item.path.name))
    return selected


def main(argv: list[str] | None = None) -> int:
    args = parse_args(sys.argv[1:] if argv is None else argv)
    requested = set(args.builds or ())
    try:
        for exists, label in ((args.vrfkit.is_file, "vrfkit executable"), (args.corpus.is_dir, "corpus directory")):
            if not exists():
                print(f"ERROR: {label} not found", file=sys.stderr)
                return 2
    except OSError as error:
        print(f"ERROR: {type(error).__name__} checking input, identifiers redacted", file=sys.stderr)
        return 1

    discovered = _discover_candidates(args, requested)
    if isinstance(discovered, int):
        return discovered
    candidates, unreadable, scan = discovered
    builds = tuple(dict.fromkeys(args.builds)) if requested else newest_builds(candidates)
    eligible = Counter({build: len(candidates[build]) for build in builds})
    selected = _select_replays(args, candidates, builds)

    if unreadable:
        print(
            f"ERROR: {unreadable} replay header(s) unreadable; identifiers redacted",
            file=sys.stderr,
        )
        return 1
    if not selected:
        print("ERROR: no replay matched the selected builds", file=sys.stderr)
        return 2

    if missing := sorted(build for build in requested if not eligible[build]):
        print("ERROR: no replay matched build(s): " + ", ".join(missing), file=sys.stderr)
        return 2
    inventory = Inventory()
    for ordinal, replay in enumerate(selected, 1):
        try:
            export_and_analyze(args.vrfkit, replay, inventory, ordinal)
        # The privacy boundary: an exception message can carry the replay path
        # or field metadata, so none escapes as a traceback. The type and a
        # run-local ordinal keep the failure visible, and the exit is 1.
        except Exception as error:
            print(
                f"ERROR: replay-{ordinal:04d}: {type(error).__name__}; "
                "source identifier redacted",
                file=sys.stderr,
            )
            return 1

    report_args = dict(
        inventory=inventory,
        eligible_by_build=eligible,
        selected_by_build=Counter(item.build for item in selected),
        excluded=scan.excluded,
        recursive=scan.recursive,
    )
    if args.format == "json":
        print(json.dumps(summary_document(**report_args), indent=2, sort_keys=True))
    else:
        print(render_report(**report_args))
    return 1 if inventory.integrity_failures else 0


if __name__ == "__main__":
    raise SystemExit(main())
