"""Discover exports, listing skipped staging directories and prior copies.

The publisher reserves .{out}.vrfkit-{staging|previous}-{pid}-{nonce}.
For long names it uses "." as out and prefixes the nonce with a decimal tag.
Explicit paths bypass discovery. Discovery never deletes leftovers.
"""
from __future__ import annotations

import re
from collections import defaultdict
from collections.abc import Iterable
from contextlib import closing
from pathlib import Path

from atomic_io import is_dir, is_file, path_exists

#: Capture the optional region and the numeric version separately for release ordering.
RELEASE_LABEL = r"(?:(china)-)?((?:0|[1-9][0-9]*)\.[0-9]{2})"

RELEASE_PREFIX = "++Ares-Core+release-"


def release_builds(labels: str) -> frozenset[str]:
    """Expand a space-separated list of exact build labels into manifest values."""
    return frozenset(RELEASE_PREFIX + label for label in labels.split())


# Fixed evidence sets from the 29-build sample, independent of parser support.
# Keep these immutable when a route is verified on more builds. The 26-build
# set excludes the three branches with only round resets in the combat report.
SAMPLED_THROUGH_12_09 = release_builds(
    "11.06 11.07 11.08 11.09 11.10 11.11 12.00 12.01 12.02 12.03 12.04 12.05 12.06 12.07 12.08 12.09")
SAMPLED_12_10_TO_13_00 = release_builds("12.10 12.11 13.00")
SAMPLED_26 = SAMPLED_THROUGH_12_09 | release_builds(
    "13.01 13.02 13.04 13.05 13.06 13.08 13.09 13.10 13.11 china-13.11")
SAMPLED_29 = SAMPLED_26 | SAMPLED_12_10_TO_13_00

#: `publish.rs`'s infix, and its kinds in the order of STAGING and PREVIOUS.
GENERATED_INFIX = ".vrfkit-"
GENERATED_KINDS = ("staging", "previous")

# Destinations may contain newlines. The publisher uses only ASCII digits.
GENERATED_SIBLING = re.compile(
    r"\A\..+" + re.escape(GENERATED_INFIX)
    + "(?:" + "|".join(map(re.escape, GENERATED_KINDS)) + ")"
    + r"-[0-9]+-[0-9]+\Z",
    re.DOTALL,
)


#: export_replays.py stages each export in `.working-` plus eight mkstemp characters.
WORKING_PREFIX = ".working-"
_WORKING = re.compile(r"\A" + re.escape(WORKING_PREFIX) + r"[a-z0-9_]{8}\Z")


def is_generated_sibling(name: str) -> bool:
    """Whether a directory named `name` is `vrfkit export` staging or backup."""
    return GENERATED_SIBLING.match(name) is not None


def _candidate(path: Path, marker: str, include_manifest: bool) -> bool:
    return is_file(path / marker) or (include_manifest and is_file(path / "manifest.json"))


def unfinished_exports(root: Path) -> list[Path]:
    """List child exports with a table but no manifest. Propagate listing errors."""
    return sorted(c for c in root.iterdir() if is_dir(c) and not is_generated_sibling(c.name)
                  and not is_file(c / "manifest.json") and any(p.suffix == ".parquet" for p in c.iterdir()))


def child_exports(parent: Path, marker: str = "fields.parquet", *,
                  include_manifest: bool = False) -> tuple[list[Path], list[Path]]:
    """Sorted candidates and generated siblings, including empty staging directories."""
    candidates: list[Path] = []
    skipped: list[Path] = []
    for child in sorted(parent.iterdir()):
        if not is_dir(child):
            continue
        if is_generated_sibling(child.name):
            skipped.append(child)
        elif _candidate(child, marker, include_manifest):
            candidates.append(child)
    return candidates, skipped


def unique_exports(directories: Iterable[Path]) -> list[Path]:
    """Count one resolved directory once, preserving first-seen order."""
    return list(dict.fromkeys(path.resolve() for path in directories))


def discover_exports(inputs: Iterable[Path], skipped: list[Path] | None = None, *,
                     include_manifest: bool = False,
                     error: type[Exception] = ValueError,
                     no_children: str = "no direct child exports in") -> list[Path]:
    """Exports named directly, or the direct child exports of a parent.

    With `include_manifest`, a manifest alone identifies an export so
    summaries can report a missing required table in their totals.
    Sorted, resolved and unique. A parent's generated siblings are never
    exports; they are appended to `skipped` when it is given. `error` and
    `no_children` keep each caller's own exception class and wording.
    """
    exports: set[Path] = set()
    for root in inputs:
        if not is_dir(root):
            raise error(f"not an export directory or parent: {root}")
        if _candidate(root, "fields.parquet", include_manifest):
            exports.add(root.resolve())
            continue
        children, leftovers = child_exports(root, include_manifest=include_manifest)
        if skipped is not None:
            skipped.extend(leftovers)
        if not children:
            raise error(f"{no_children} {root}{leftover_note(leftovers)}")
        exports.update(child.resolve() for child in children)
    return sorted(exports)


def generated_ancestor(path: Path, root: Path) -> Path | None:
    """The generated sibling or batch working directory `path` lies in below
    `root`, if any, for a recursive search: only the directories between the
    two count. A batch that was killed leaves a complete export there."""
    current = root
    for part in path.relative_to(root).parts[:-1]:
        current = current / part
        if is_generated_sibling(part) or _WORKING.match(part):
            return current
    return None


def skipped_report(skipped: Iterable[Path]) -> list[str]:
    """The `skipped_generated_dirs` value: resolved, unique, sorted."""
    return sorted({str(path.resolve()) for path in skipped})


def leftover_note(skipped: Iterable[Path]) -> str:
    """Appended to a tool's "no exports found" error, so a directory holding
    only leftovers says so instead of reading as an empty one."""
    names = skipped_report(skipped)
    if not names:
        return ""
    noun = "directory" if len(names) == 1 else "directories"
    return (f" (skipped {len(names)} vrfkit export staging/backup {noun}, which are "
            f"never exports: {', '.join(names)})")


FIELD_TABLES = ("fields", "checkpoint_fields")


def field_sources(directory: Path):
    """Check for table replacements, edits and optional checkpoint arrivals."""
    result = {}
    for name in ("manifest.json", "fields.parquet", "checkpoint_fields.parquet"):
        try:
            info = (directory / name).stat()
        except FileNotFoundError:
            result[name] = None
        else:
            result[name] = {"size": info.st_size, "device": info.st_dev, "inode": info.st_ino,
                            "mtime_ns": info.st_mtime_ns, "ctime_ns": info.st_ctime_ns}
    return result


def scan_field_exports(scan, jobs, exports, *extra):
    """Read independent exports in parallel and report failures in input order."""
    from concurrent.futures import ThreadPoolExecutor, as_completed
    import pyarrow as pa

    def read(directory, *args):
        try:
            before = field_sources(directory)
            item = scan(directory, before, *args)
            if field_sources(directory) != before:
                raise ValueError(f"{directory}: export changed during scan")
            return item, None
        except (OSError, ValueError, pa.ArrowException) as exc:
            return None, {"export": str(directory), "error": str(exc)}

    inputs = zip(exports, *extra, strict=True)
    if jobs == 1:
        return [read(*args) for args in inputs]
    pool = ThreadPoolExecutor(max_workers=jobs)
    results = [None] * len(exports)
    try:
        pending = {pool.submit(read, *args): i for i, args in enumerate(inputs)}
        for future in as_completed(pending):
            results[pending[future]] = future.result()
        return results
    finally:
        # On an unexpected failure or interruption only running scans finish.
        pool.shutdown(wait=True, cancel_futures=True)


#: The join key of a checkpoint's field to its declaring group.
CHECKPOINT_KEYS = ["checkpoint_index", "group_ordinal"]


def checkpoint_pair(directory, incomplete, *, present=is_file):
    """Return the declaration table pair or None. A single table is never a source."""
    groups = directory / "checkpoint_export_groups.parquet"
    fields = directory / "checkpoint_export_fields.parquet"
    found = present(groups)
    if found != present(fields):
        raise incomplete
    return (groups, fields) if found else None


def read_checkpoint_declarations(groups_pq: Path, fields_pq: Path, *, path_index: bool = False):
    """`(groups, fields)` Arrow tables of the two checkpoint declaration files,
    with the group's `ordinal` renamed `group_ordinal` so both join on
    `CHECKPOINT_KEYS`. `path_index` also reads each side's `path_name_index`
    (the group's as `group_path_index`). Each checker decides what an
    unmatched field means."""
    import pyarrow as pa
    import pyarrow.compute as pc
    from wire_bits import checkpoint_coordinate, read_parquet

    def plain(table):
        # A join cannot unify differing row-group dictionaries. Decode each
        # column first so missing words also contribute to null_count.
        for index, field in enumerate(table.schema):
            if pa.types.is_dictionary(field.type):
                values = table.column(index).cast(field.type.value_type)
                table = table.set_column(index, field.with_type(values.type), values)
            if field.name in (*CHECKPOINT_KEYS, "group_path_index", "path_name_index"):
                # Normalize wider integer keys before the join. Preserve nulls
                # so each checker can distinguish orphans and missing indices.
                column = table.column(index)
                if column.type != pa.uint32():
                    values = (column.cast(pa.uint32()) if pa.types.is_null(column.type)
                              else checkpoint_coordinate(table, field.name))
                    table = table.set_column(index, field.with_type(values.type), values)
        return table

    group_columns = ["checkpoint_index", "ordinal", *(["path_name_index"] if path_index else []),
                     "group_path"]
    groups = read_parquet(groups_pq, columns=group_columns).rename_columns(
        [*CHECKPOINT_KEYS, *(["group_path_index"] if path_index else []), "group_path"])
    fields = read_parquet(fields_pq, columns=[
        *CHECKPOINT_KEYS, *(["path_name_index"] if path_index else []),
        "handle", "compatible_checksum", "rendered_name"])
    groups, fields = plain(groups), plain(fields)
    for table, name in ((groups, "group_path"), (fields, "rendered_name")):
        column = table[name]
        # A missing path is an orphan for the checksum checker. Other
        # callers may reject it even when no field refers to that group.
        if name == "group_path" and column.null_count == len(column):
            continue
        if table.num_rows and ((name == "rendered_name" and column.null_count)
                               or column.type not in (pa.string(), pa.large_string())
                               or pc.any(pc.equal(column, "")).as_py()):
            raise ValueError(f"{fields_pq.parent}: invalid {name}")
    for key in ("compatible_checksum", "handle"):
        try:
            if fields.num_rows and checkpoint_coordinate(fields, key).null_count:
                raise ValueError(f"null {key}")
        except ValueError as exc:
            raise ValueError(f"{fields_pq}: declaration is not (path, name, u32 handle, u32 checksum): "
                             f"{exc}") from exc
    return groups, fields


def join_checkpoint_declarations(groups, fields, *, allow_repeated=False):
    """Left-join each field to its declaring group and count repeated group keys.

    Normal exports have unique u32 pairs. Keep the general join for wider
    fixtures, null group coordinates (packing would collapse distinct pairs)
    and ambiguous groups when the caller needs every matching row.
    """
    import pyarrow as pa
    import pyarrow.compute as pc
    from wire_bits import pack_u32_keys

    keys = CHECKPOINT_KEYS
    packed = None
    if (all(t[k].type == pa.uint32() for t in (groups, fields) for k in keys)
            and not any(groups[k].null_count for k in keys)):
        packed = pack_u32_keys(groups[keys[0]], groups[keys[1]])
        repeated = groups.num_rows - len(pc.unique(packed))
    else:
        repeated = groups.num_rows - groups.group_by(keys, use_threads=False).aggregate([]).num_rows
    if repeated and not allow_repeated:
        raise ValueError("a (checkpoint_index, ordinal) key names more than one group")
    if packed is None or repeated:
        return fields.join(groups, keys, join_type="left outer", use_threads=False), repeated

    pairs = pack_u32_keys(fields[keys[0]], fields[keys[1]])
    indices = pc.index_in(pairs, value_set=packed.combine_chunks(), skip_nulls=True)
    for name in groups.column_names:
        if name not in keys:
            fields = fields.append_column(name, pc.take(groups[name], indices))
    return fields, repeated


def manifest_groups(manifest: dict) -> list:
    """The `net_field_export_groups` a manifest declares, `[]` when it has none."""
    return manifest.get("net_field_export_groups") or []


def declaration_groups(manifest: dict, *, allow_missing_fields: bool = False):
    """Yield group paths and field objects. Each checker judges identities itself."""
    groups = manifest.get("net_field_export_groups")
    if not isinstance(groups, list):
        raise ValueError("manifest has no net_field_export_groups list")
    for group in groups:
        path = group.get("path") if isinstance(group, dict) else None
        if not isinstance(path, str) or not path:
            raise ValueError("a declared group has no path")
        fields = group.get("fields", [] if allow_missing_fields else None)
        if not isinstance(fields, list) or any(not isinstance(f, dict) for f in fields):
            raise ValueError(f"{path}: expected a list of field declarations")
        yield path, fields


def property_groups(manifest, path):
    """Yield raw identities for one optional path, preserving empty and repeated groups."""
    if "net_field_export_groups" in manifest:
        for group, fields in declaration_groups(manifest):
            if group == path:
                yield ((f.get("handle"), f.get("name"), f.get("compatible_checksum")) for f in fields)


def character_asset(package: str) -> str:
    """Expand an exact character package whose class repeats its case-sensitive leaf."""
    return f"/Game/Characters/{package}.{package.rsplit('/', 1)[-1]}_C"


def is_u32(value) -> bool:
    """An unsigned 32-bit integer. Booleans and floats can compare equal."""
    return type(value) is int and 0 <= value < 1 << 32


def is_i64(value) -> bool:
    """A signed 64-bit field value, with no numeric coercion."""
    return type(value) is int and -(1 << 63) <= value < 1 << 63


def ordered_round_starts(rows):
    """End the previous round even on an undecoded number. At tied times
    the greatest decoded number is the last start for a time-based join.
    """
    rows = list(rows)
    for time, number in rows:
        if not is_u32(time):
            raise ValueError(f"roundStarted event has no usable time: {time!r}")
        if number is not None and not is_u32(number):
            raise ValueError(f"roundStarted event has no usable round number: {number!r}")
    rows.sort(key=lambda row: (row[0], -1 if row[1] is None else row[1]))
    return rows


def _text_after_read(source, columns, batch_size, *labels):
    """A failed file read used to precede these schema checks, even on empty tables."""
    from wire_bits import InputError, require_text_columns

    try:
        require_text_columns(source.schema_arrow, *labels)
    except InputError:
        for _ in source.iter_batches(columns=columns, batch_size=batch_size, use_threads=False):
            pass
        raise


def _consume(batches, rows, consume):
    try:
        return consume(rows)
    except (ValueError, TypeError, KeyError, OSError):
        # Preserve later source failures ahead of earlier invalid rows.
        for _ in batches:
            pass
        raise


def projected_batches(path, columns, *, batch_size=8192, text_columns=()):
    """Read a flat projection in file order with read_parquet's missing-name errors."""
    import pyarrow.parquet as pq
    from wire_bits import read_parquet, require_projection, require_text_columns

    with pq.ParquetFile(path, pre_buffer=False) as source:
        if set(columns).issubset(source.schema_arrow.names):
            require_projection(source, columns)
            if text_columns:
                _text_after_read(source, columns, batch_size, *text_columns)
            for batch in source.iter_batches(columns=columns, batch_size=batch_size, use_threads=False):
                yield batch.select(columns)
            return
    # ParquetFile silently drops missing fields, while read_parquet uses the
    # dataset reader for these legacy or nested projections.
    table = read_parquet(path, columns=columns)
    if text_columns:
        require_text_columns(table.schema, *text_columns)
    yield from table.to_batches(max_chunksize=batch_size)


def read_actor_rows(export, columns, consume, *, text_columns=()):
    """Consume a projection in physical order, including closes and dormancy across batches."""
    from wire_bits import column_records

    with closing(projected_batches(export / "actors.parquet", columns, text_columns=text_columns)) as batches:
        rows = (row for batch in batches for row in column_records(batch))
        return _consume(batches, rows, consume)


_EVENT_PAYLOAD = ("group", "word0", "word1", "payload_tag", "payload_size", "payload_name", "time1",
                  "payload_seconds", "raw_payload")
EVENT_BATCH_SIZE = 8192


def read_events(path, groups, columns=("group", "time1"), *, layouts=None, all_columns=False, consume=list):
    """Feed (physical ordinal, row) pairs, including contradictory labels, to a synchronous consumer.

    Retain a list only when the caller needs multiple passes over the candidates.
    A source failure must still precede a bad candidate from an earlier batch.
    """
    import pyarrow as pa
    import pyarrow.compute as pc
    import pyarrow.parquet as pq
    from wire_bits import require_projection, require_text_columns, rows_at, selected_batches, text_mask

    labels = pa.array(sorted(groups))
    if layouts is not None:
        columns = _EVENT_PAYLOAD
        names = pa.array([layouts[g][2] for g in groups])
        tags = [layouts[g][1] for g in groups]

    def selected(batch):
        mask = text_mask(batch, "group", pc.is_in, labels)
        if layouts is None:
            return mask
        mask = pc.or_kleene(mask, text_mask(batch, "payload_name", pc.is_in, names))
        column = batch["payload_tag"]
        if pa.types.is_dictionary(column.type):
            column = pc.dictionary_decode(column)
        # event_candidate deliberately excludes bools, floats and text tags.
        if pa.types.is_integer(column.type):
            mask = pc.or_kleene(mask, pc.is_in(column, pa.array(tags, type=column.type)))
        return mask

    with pq.ParquetFile(path, pre_buffer=False) as source:
        fields = source.schema_arrow.names
        projection = fields if all_columns else list(columns)
        if layouts is not None and not all_columns and "time2" in fields:
            projection.append("time2")
        require_projection(source, [*columns, *projection])
        require_text_columns(source.schema_arrow, "group")
        if layouts is not None:
            _text_after_read(source, projection, EVENT_BATCH_SIZE, "payload_name")
        batches = selected_batches(source, projection, selected, batch_size=EVENT_BATCH_SIZE)
        rows = (pair for base, batch, mask in batches
                for pair in rows_at(batch.select(projection), pc.indices_nonzero(mask), base))
        return _consume(batches, rows, consume)


def read_round_starts(export: Path):
    """Return parallel start times and round numbers for time-based joins."""
    def starts(pairs):
        return ordered_round_starts((r["time1"], r["word0"]) for _, r in pairs)

    rows = read_events(export / "events.parquet", ("roundStarted",), ("group", "time1", "word0"), consume=starts)
    return [t for t, _ in rows], [n for _, n in rows]


def named_guids(export, file, column, mask, counts, key, *, optional=True):
    """Keep a unique selected name per GUID. Hand-built exports can omit some tables."""
    from wire_bits import read_selected, unique_names

    path = export / f"{file}.parquet"
    if optional and not path_exists(path):
        return {}
    guid = "net_guid" if file == "net_guids" else "actor_net_guid"
    rows = read_selected(path, [guid, column], mask, u32_keys=(guid,), text_columns=(column,))
    names, conflicts = unique_names(zip(rows[guid], rows[column], strict=True))
    if conflicts:
        counts[key] += len(conflicts)
    return names


_SITE_NAME = re.compile(r"^BombDestination_([A-Z])")
SITE_LETTERS = {0: "A", 1: "B", 2: "C"}


def bomb_destinations(export, counts, key, *, optional=False):
    """A destination's path and diagnostic letter. The letter does not identify the planted site."""
    import pyarrow.compute as pc
    from wire_bits import text_mask

    names = named_guids(export, "net_guids", "path", lambda b: text_mask(b, "path", pc.starts_with, "BombDestination_"),
                        counts, key, optional=optional)
    return {guid: (match[1] if (match := _SITE_NAME.match(path)) else None, path)
            for guid, path in names.items() if path}


def plant_site_evidence(prop, rpc, destination, *, planted, complete, unreadable, ambiguous=False):
    """Keep omission distinct from an observed zero. Destination names are diagnostic."""
    observed = None
    if ambiguous:
        source = "ambiguous"
    elif prop is not None and rpc is not None and prop != rpc:
        source = "conflict"
    elif prop is not None:
        observed, source = prop, "both" if rpc is not None else "property"
    elif rpc is not None:
        observed, source = rpc, "rpc"
    elif unreadable:
        source = "unreadable"
    elif complete:
        source = "omitted"
    else:
        source = "incomplete" if planted else None
    index = 0 if source == "omitted" else observed
    agreement = SITE_LETTERS[index] == destination if index is not None and destination else None
    return index, {"observed_site_index": observed, "site_source": source,
                   "destination_site": destination, "site_agrees_with_destination": agreement}


def grouped_declarations(manifest):
    """Index legacy manifests that may omit groups or their member lists.

    Preserve repeated groups so each route can judge its own cardinality.
    """
    groups = defaultdict(list)
    if "net_field_export_groups" in manifest:
        for path, fields in declaration_groups(manifest, allow_missing_fields=True):
            groups[path].append(fields)
    return groups


def declaration_members(fields, *, partial=False):
    """Yield typed identities. Legacy readers may handle missing keys themselves."""
    for field in fields:
        handle = field.get("handle")
        name = field.get("name")
        checksum = field.get("compatible_checksum")
        if (not partial or "handle" in field) and not is_u32(handle):
            raise ValueError("invalid field declaration handle")
        if (not partial or "name" in field) and not isinstance(name, str):
            raise ValueError("invalid field declaration name")
        if (not partial or "compatible_checksum" in field) and not is_u32(checksum):
            raise ValueError("invalid field declaration checksum")
        yield handle, name, checksum
