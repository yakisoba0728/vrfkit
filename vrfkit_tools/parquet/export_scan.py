"""Explicit export discovery and bounded scans of independent main/snapshot inputs."""
from __future__ import annotations

import re
import stat
from pathlib import Path

from ..wire import InputError, is_u32
from ._io import exists

RELEASE_LABEL = r"(?:(china)-)?((?:0|[1-9][0-9]*)\.[0-9]{2})"
RELEASE_PREFIX = "++Ares-Core+release-"
GENERATED_INFIX = ".vrfkit-"
GENERATED_KINDS = ("staging", "previous")
WORKING_PREFIX = ".working-"
FIELD_TABLES = ("fields", "checkpoint_fields")
_GENERATED = re.compile(r"\..+\.vrfkit-(?:previous|staging)-[0-9]+-[0-9]+", re.DOTALL)


def release_builds(labels: str) -> frozenset[str]:
    return frozenset(RELEASE_PREFIX + version for version in labels.split())


SAMPLED_THROUGH_12_09 = release_builds(" ".join(
    f"{major}.{minor:02}" for major, start, end in ((11, 6, 12), (12, 0, 10)) for minor in range(start, end)))
SAMPLED_12_10_TO_13_00 = release_builds("12.10 12.11 13.00")
SAMPLED_26 = SAMPLED_THROUGH_12_09 | release_builds(
    "13.01 13.02 13.04 13.05 13.06 13.08 13.09 13.10 13.11 china-13.11")
SAMPLED_29 = SAMPLED_26 | SAMPLED_12_10_TO_13_00


def is_generated_sibling(name: str) -> bool:
    return _GENERATED.fullmatch(name) is not None


def generated_ancestor(path: Path, root: Path) -> Path | None:
    current = root
    for component in path.relative_to(root).parts[:-1]:
        current /= component
        if is_generated_sibling(component) or re.fullmatch(r"\.working-[a-z0-9_]{8}", component):
            return current
    return None


def _file(path: Path) -> bool:
    try:
        return stat.S_ISREG(path.stat().st_mode)
    except FileNotFoundError:
        return False


def child_exports(parent: Path, marker: str = "fields.parquet", *, include_manifest=False):
    selected, skipped = [], []
    for path in sorted(Path(parent).iterdir()):
        if not stat.S_ISDIR(path.stat().st_mode):
            continue
        if is_generated_sibling(path.name):
            skipped.append(path)
        elif _file(path / marker) or (include_manifest and _file(path / "manifest.json")):
            selected.append(path)
    return selected, skipped


def unfinished_exports(root):
    return sorted(p for p in Path(root).iterdir() if stat.S_ISDIR(p.stat().st_mode)
                  and not is_generated_sibling(p.name) and not _file(p / "manifest.json")
                  and any(f.suffix == ".parquet" for f in p.iterdir()))


def unique_exports(directories):
    return list(dict.fromkeys(Path(p).resolve() for p in directories))


def skipped_report(skipped):
    return sorted(map(str, unique_exports(skipped)))


def leftover_note(skipped):
    found = skipped_report(skipped)
    if not found:
        return ""
    noun = "directory" if len(found) == 1 else "directories"
    return f" (skipped {len(found)} vrfkit export staging/backup {noun}, which are never exports: {', '.join(found)})"


def discover_exports(inputs, skipped=None, *, include_manifest=False, error=ValueError,
                     no_children="no direct child exports in"):
    selected = []
    for path in map(Path, inputs):
        if not path.is_dir():
            raise error(f"not an export directory or parent: {path}")
        if _file(path / "fields.parquet") or (include_manifest and _file(path / "manifest.json")):
            selected.append(path)
        else:
            children, pending = child_exports(path, include_manifest=include_manifest)
            if skipped is not None:
                skipped.extend(pending)
            if not children:
                raise error(f"{no_children} {path}{leftover_note(pending)}")
            selected.extend(children)
    return sorted(unique_exports(selected))


def field_sources(directory: Path) -> dict:
    result = {}
    for name in ("manifest.json", "fields.parquet", "checkpoint_fields.parquet"):
        path = directory / name
        if not exists(path):
            result[name] = None
            continue
        info = path.stat()
        result[name] = dict(size=info.st_size, device=info.st_dev, inode=info.st_ino,
                            mtime_ns=info.st_mtime_ns, ctime_ns=info.st_ctime_ns)
    return result


def scan_field_exports(scan, jobs, exports, *extra):
    import pyarrow as pa

    def one(args):
        path, *params = args
        try:
            stamp = field_sources(path)
            result = scan(path, stamp, *params)
            if field_sources(path) != stamp:
                raise InputError("export changed during scan")
            return result, None
        except (OSError, ValueError, pa.ArrowException) as exc:
            return None, {"export": str(path), "error": str(exc)}

    work = zip(exports, *extra, strict=True)
    if jobs == 1:
        return list(map(one, work))
    from concurrent.futures import ThreadPoolExecutor

    pool = ThreadPoolExecutor(max_workers=jobs)
    try:
        return list(pool.map(one, work))
    finally:
        pool.shutdown(cancel_futures=True)


def character_asset(package: str) -> str:
    return "/Game/Characters/" + package + "." + package.split("/")[-1] + "_C"


def ordered_round_starts(items):
    data = list(items)
    for time, number in data:
        if not is_u32(time) or (number is not None and not is_u32(number)):
            raise InputError("invalid roundStarted time or number")
    return sorted(data, key=lambda item: (item[0], -1 if item[1] is None else item[1]))


def read_round_starts(export):
    from .reader import Export

    source = export if isinstance(export, Export) else Export.open(export, optional=True)
    events = source.events(["roundStarted"], ["group", "time1", "word0"])
    ordered = ordered_round_starts((row["time1"], row["word0"]) for _, row in events)
    return [x[0] for x in ordered], [x[1] for x in ordered]


CHECKPOINT_KEYS = ("checkpoint_index", "group_ordinal")


def checkpoint_pair(directory, incomplete, *, present=exists):
    pair = tuple(Path(directory) / f"checkpoint_export_{name}.parquet" for name in ("groups", "fields"))
    left, right = map(present, pair)
    if left != right:
        raise incomplete
    return pair if left else None


def read_checkpoint_declarations(groups_pq, fields_pq, *, path_index=False):
    """Read only join coordinates and declarations, preserving missing group references."""
    import pyarrow as pa
    import pyarrow.compute as pc

    from .reader import plain, read_parquet, u32_column

    extra = ("path_name_index",) if path_index else ()
    group = read_parquet(groups_pq, columns=["checkpoint_index", "ordinal", *extra, "group_path"])
    group = group.rename_columns([*CHECKPOINT_KEYS, *(("group_path_index",) if path_index else ()), "group_path"])
    member = read_parquet(fields_pq, columns=[*CHECKPOINT_KEYS, *extra, "handle", "compatible_checksum", "rendered_name"])

    def normalize(table, label):
        columns = {}
        for name in table.column_names:
            values = plain(table[name])
            if name == label:
                if (len(values) and not (label == "group_path" and values.null_count == len(values))
                        and (values.type not in (pa.string(), pa.large_string())
                             or label == "rendered_name" and values.null_count
                             or pc.any(pc.equal(values, "")).as_py())):
                    raise InputError("missing or invalid declaration label")
            elif name in ("handle", "compatible_checksum"):
                if len(values):
                    u32_column(table, name, source="checkpoint_export_fields")
            else:
                values = u32_column(table, name, source="declarations", nullable=True)
            columns[name] = values
        return pa.table(columns)

    return normalize(group, "group_path"), normalize(member, "rendered_name")


def join_checkpoint_declarations(groups, fields, *, allow_repeated=False):
    """Join a member to its group within the same checkpoint, retaining orphan rows."""
    import pyarrow as pa
    import pyarrow.compute as pc

    keys = list(CHECKPOINT_KEYS)

    def packed(table):
        high = pc.multiply(table[keys[0]], pa.scalar(1 << 32, type=pa.uint64()))
        return pc.add(high, table[keys[1]])

    simple = (all(table[key].type == pa.uint32() for table in (groups, fields) for key in keys)
              and not any(groups[key].null_count for key in keys))
    if simple:
        coordinates = packed(groups).combine_chunks()
        distinct = len(pc.unique(coordinates))
    else:
        distinct = groups.group_by(keys, use_threads=False).aggregate([]).num_rows
    duplicates = len(groups) - distinct
    if duplicates and not allow_repeated:
        raise InputError("checkpoint group coordinate is not unique")
    if not simple or duplicates:
        return fields.join(groups, keys, join_type="left outer", use_threads=False), duplicates
    lookup = pc.index_in(packed(fields), value_set=coordinates, skip_nulls=True)
    joined = fields
    for key in groups.column_names:
        if key not in keys:
            joined = joined.append_column(key, pc.take(groups[key], lookup))
    return joined, duplicates


def projected_batches(path, columns, *, batch_size=8192, text_columns=()):
    from ._io import check_cancel
    from .reader import projected_file

    with projected_file(path, columns, text_columns=text_columns) as source:
        for batch in source.iter_batches(columns=list(columns), batch_size=batch_size, use_threads=False):
            check_cancel()
            yield batch.select(columns)


def read_actor_rows(export, columns, consume, *, text_columns=()):
    from contextlib import closing

    from .reader import rows

    with closing(rows(Path(export) / "actors.parquet", columns, text=text_columns)) as records:
        return consume(row for _, row in records)


def read_events(path, groups, columns=("group", "time1"), *, layouts=None, all_columns=False, consume=list):
    """An unexpected group must not hide contradictory payload evidence."""
    from contextlib import closing

    import pyarrow as pa
    import pyarrow.compute as pc

    from .events import EVENT_FIELDS
    from .reader import match_labels, plain, rows

    labels = tuple(groups)
    select = match_labels("group", labels)
    text = ("group",)
    projection = columns
    if layouts is not None:
        names = match_labels("payload_name", (layouts[key][2] for key in labels))
        candidate, tags = select, [layouts[key][1] for key in labels]
        text = ("group", "payload_name")
        columns, projection = EVENT_FIELDS, (*EVENT_FIELDS, "time2")

        def select(batch):
            matched = pc.or_kleene(candidate(batch), names(batch))
            raw = plain(batch["payload_tag"])
            if pa.types.is_integer(raw.type):
                matched = pc.or_kleene(matched, pc.is_in(raw, value_set=pa.array(tags, type=raw.type)))
            return matched

    with closing(rows(path, None if all_columns else projection, required=columns, select=select,
                      text=text, batch_size=8192)) as records:
        return consume(records)
