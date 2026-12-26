"""Resolve the overlay catalog against main and checkpoint declarations by build."""
from __future__ import annotations

import collections
import re
import sys
from dataclasses import dataclass, field
from pathlib import Path

import overlay_mirror as mirror
from atomic_io import is_dir, is_file, load_manifest
from check_component_remaps import PATHS_RS, remap_entries, table_source, unparsed_entries
from export_scan import (child_exports, declaration_groups, is_u32, join_checkpoint_declarations,
                         read_checkpoint_declarations, unfinished_exports, unique_exports)
from overlay_mirror import CHECKSUM_RS, OVERLAY_RS, REPO, SCOPED_RS, TABLE_RS

ROUTES_RS = REPO / "crates" / "vrfkit" / "src" / "sink" / "measured_routes.rs"


KINDS = ("table", "handle", "scoped", "checksum", "route", "remap", "alias")
#: Kinds keyed on a group alone: they can be declared or not observed, never
#: field-missing.
GROUP_ONLY = ("remap", "alias")

_RELEASE = r"(?:(china)-)?((?:0|[1-9][0-9]*)\.[0-9]{2})\Z"
BUILD_RE = re.compile(r"(?:^|\+)release-" + _RELEASE)
COMPARE_RELEASE = re.compile(_RELEASE)
#: The lineages a run may judge; `global` is every unprefixed `release-MM.mm`.
REGIONS = ("global", "china")
STR, unescape, is_fname_index = mirror.STR, mirror.unescape, mirror.is_fname_index
#: A Rust table did not parse completely: fail rather than check fewer.
EntryParseError = mirror.ParseError


class InputError(ValueError):
    """An export that cannot be judged, or no export at all."""


def normalize_type(text: str) -> str:
    """One spelling for a `FieldType` expression, whatever rustfmt did to it."""
    return "".join(text.split()).replace(",}", "}")


OBJECT_NET_GUID = normalize_type("FieldType::ObjectNetGuid")


@dataclass(frozen=True)
class Entry:
    kind: str
    group: str | None = None
    name: str | None = None
    checksum: int | None = None
    handle: int | None = None
    ftype: str | None = None

    @property
    def key(self) -> str:
        if self.kind == "table":
            return f"table|{self.group}|{self.name}"
        if self.kind == "handle":
            return f"handle|{self.group}|{self.handle}"
        if self.kind in ("scoped", "route"):
            return f"{self.kind}|{self.group}|{self.name}|{self.checksum}"
        if self.kind == "checksum":
            return f"checksum|{self.checksum}"
        return f"{self.kind}|{self.group}"

    @property
    def label(self) -> str:
        """The entry as a report line names it."""
        if self.kind == "checksum":
            return f"checksum {self.checksum}"
        if self.kind in GROUP_ONLY:
            return f"{self.kind} {self.group}"
        tail = f"@{self.handle}" if self.kind == "handle" else ""
        extra = f" ({self.checksum})" if self.kind in ("scoped", "route") else ""
        return f"{self.kind} {self.group} . {self.name}{tail}{extra}"


def parse_overlay_table(src: str) -> list[Entry]:
    return [Entry("table", g, n, ftype=normalize_type(t))
            for g, n, t in mirror.overlay_entries(src)]


parse_group_aliases = mirror.group_aliases


def parse_routes(routes: str) -> list[Entry]:
    """Read the same property, RPC and nested identities as the decoder."""
    blocks = re.findall(r"^measured_routes!\s*\{\s*(\d+);(.*?)^[ \t]*\}", routes, re.S | re.M)
    if len(blocks) != 1:
        raise EntryParseError("expected one measured_routes! declaration")
    declared, body = blocks[0]
    row = re.compile(
        r'\s*(\w+)\s*=>\s*(route_children_\w+),\s*"([^"]+)",\s*'
        r'(?:Property|Rpc|Nested)\(\s*' + STR + r',\s*' + STR + r',\s*([0-9][0-9_]*)\s*\);',
        re.S)
    entries = []
    seen = set()
    cursor = 0
    while body[cursor:].strip():
        match = row.match(body, cursor)
        if match is None:
            raise EntryParseError(f"unreadable measured route at entry {len(entries) + 1}")
        variant, counter, label, group, name, checksum = match.groups()
        crc = mirror.u32_literal(checksum.replace("_", ""))
        group, name = unescape(group), unescape(name)
        if not group or not name:
            raise EntryParseError("empty measured route group or name")
        for field, value in (("route", variant), ("counter", counter), ("label", label),
                             ("checksum", crc)):
            if (field, value) in seen:
                raise EntryParseError(f"duplicate measured {field}: {value!r}")
            seen.add((field, value))
        entries.append(Entry("route", group, name, crc))
        cursor = match.end()
    mirror.check_count("measured_routes!", int(declared), body.count("=>"), len(entries))
    return entries


def parse_remap_targets(src: str) -> list[Entry]:
    pairs = remap_entries(src)
    missing = unparsed_entries(src, pairs)
    if missing or not pairs:
        raise EntryParseError(
            f"KNOWN_SUBOBJECT_CLASS_PATHS: {missing} entr(y/ies) did not parse "
            f"({len(pairs)} did)")
    targets = sorted({path + ("_ClassNetCache" if kind == "ClassNetCache" else "")
                      for _, path, kind in pairs})
    return [Entry("remap", t) for t in targets]


@dataclass
class Sources:
    table: str
    scoped: str
    checksum: str
    overlay: str
    routes: str
    paths: str

    @classmethod
    def from_repo(cls) -> "Sources":
        read = lambda p: p.read_text(encoding="utf-8")  # noqa: E731
        return cls(read(TABLE_RS), read(SCOPED_RS), read(CHECKSUM_RS), read(OVERLAY_RS),
                   read(ROUTES_RS), table_source())


@dataclass
class Catalog:
    """Every entry, plus what the resolution order needs besides them."""
    entries: list[Entry]
    aliases: list[tuple[str, str]]
    engine_refs: list[str]

    def by_kind(self) -> dict[str, list[Entry]]:
        out = {k: [] for k in KINDS}
        for e in self.entries:
            out[e.kind].append(e)
        return out


def load_catalog(sources: Sources) -> Catalog:
    table = parse_overlay_table(sources.table)
    types = {(e.group, e.name): e.ftype for e in table}
    aliases = parse_group_aliases(sources.overlay)
    entries = (table
               + [Entry("handle", g, n, handle=h, ftype=types.get((g, n)))
                  for g, h, n in mirror.handle_entries(sources.table)]
               + [Entry("scoped", g, n, c, ftype=normalize_type(t))
                  for n, g, c, t in mirror.scoped_entries(sources.scoped)]
               + [Entry("checksum", checksum=c, ftype=normalize_type(t))
                  for c, t in mirror.checksum_entries(sources.checksum)]
               + parse_routes(sources.routes)
               + parse_remap_targets(sources.paths)
               + [Entry("alias", src) for src, _ in aliases])
    seen = collections.Counter(e.key for e in entries)
    dupes = [k for k, n in seen.items() if n > 1]
    if dupes:
        raise EntryParseError(f"{len(dupes)} duplicate entry key(s), e.g. {dupes[0]}")
    return Catalog(entries, aliases, mirror.engine_object_refs(sources.overlay))


@dataclass(frozen=True)
class Resolution:
    step: str               # table | alias | scoped | engine | checksum
    entry: Entry | None     # the table / scoped / checksum entry that typed it
    ftype: str


#: overlay_mirror's resolution steps, as the kinds this report counts.
STEP_KINDS = {"name": "table", "b-prefix": "table", "handle": "table", "scoped": "scoped",
              "checksum table": "checksum"}


class Overlay:
    """`resolve_entry` in overlay.rs (overlay_mirror.Resolver), over the parsed entries."""

    def __init__(self, catalog: Catalog):
        kinds = catalog.by_kind()
        self.table = {(e.group, e.name): e for e in kinds["table"]}
        self.handles = {(e.group, e.handle): e for e in kinds["handle"]}
        self.aliases = dict(catalog.aliases)
        self.scoped = {(e.name, e.group, e.checksum): e for e in kinds["scoped"]}
        self.checksums = {e.checksum: e for e in kinds["checksum"]}
        self.routes = {(e.group, e.name, e.checksum): e for e in kinds["route"]}
        self.remaps = {e.group: e for e in kinds["remap"]}
        self.alias_entries = {e.group: e for e in kinds["alias"]}
        self.engine_refs = frozenset(catalog.engine_refs)
        self.mirror = mirror.Resolver(
            self.table, {key: e.name for key, e in self.handles.items()}, self.scoped,
            self.checksums, self.aliases, self.engine_refs)

    def resolve(self, group, name, checksum, handle) -> Resolution | None:
        hit, step = self.mirror.resolve(group, name, handle, checksum)
        if step is None:
            return None
        if step == "engine reference":
            return Resolution("engine", None, OBJECT_NET_GUID)
        return Resolution("alias" if step.startswith("alias ") else STEP_KINDS[step], hit,
                          hit.ftype)

    def handle_state(self, group, name, handle) -> tuple[Entry | None, str]:
        """`(handle entry, state)` for a declaration at an explicit handle.

        `hit`: the replay names that handle with a bare decimal (the case the
        fallback exists for), with the descriptor's own name, or with a
        spelling the direct lookups resolve to that same property
        (`DeathMontageEffectOverrideIsQueued` for the descriptor's
        `bDeathMontageEffectOverrideIsQueued`) -- the entry is declared.
        `conflict`: a different real name the direct lookups miss, which
        `resolve_in_group` refuses. `other`: a different real name the table
        knows as another property -- the handle holds something else in this
        build, which is not a declaration of this entry either.
        """
        for g in (group, self.aliases.get(group)):
            if g is None:
                continue
            via = self.handles.get((g, handle))
            if via is None:
                continue
            if name is None or is_fname_index(name) or name == via.name:
                return via, "hit"
            direct = self.mirror.in_group(g, name, None)[0]
            if direct is None:
                return via, "conflict"
            return via, "hit" if direct.name == via.name else "other"
        return None, ""


@dataclass
class LoadStats:
    exports: int = 0
    main_groups: int = 0
    main_fields: int = 0
    fields_without_identity: int = 0
    exports_with_checkpoints: int = 0
    checkpoint_groups: int = 0
    checkpoint_fields: int = 0
    orphan_checkpoint_fields: int = 0
    path_index_mismatches: int = 0
    repeated_checkpoint_groups: int = 0
    skipped: list = field(default_factory=list)
    unfinished: list = field(default_factory=list)
    region: str = "global"
    #: build -> exports left out because they belong to another region
    other_region: collections.Counter = field(default_factory=collections.Counter)


@dataclass
class Replay:
    source: str
    build: str
    groups: frozenset
    fields: frozenset   # (group, name, checksum, handle)


def discover(roots: list[Path], exports: list[Path], stats: LoadStats) -> list[Path]:
    """Children of each root holding `manifest.json`, then the named exports.
    Staging and backup siblings are skipped and listed (export_scan.py); a
    directory named explicitly is always read."""
    found: list[Path] = []
    for root in roots:
        if not is_dir(root):
            raise InputError(f"--root {root} is not a directory")
        children, skipped = child_exports(root, "manifest.json")
        found += children
        stats.skipped += skipped
        stats.unfinished += unfinished_exports(root)
    for export in exports:
        if not is_file(export / "manifest.json"):
            raise InputError(f"--export {export} holds no manifest.json")
        found.append(export)
    # Repeating --root or naming an export twice must not inflate the sample.
    return unique_exports(found)


def _intern(value):
    return sys.intern(value) if isinstance(value, str) else value


def load_export(directory: Path, stats: LoadStats, manifest=None,
                region: str | None = None) -> Replay | None:
    """One export, or None (counted in `stats.other_region`) when `region` is
    given and the export's build belongs to another one."""
    if manifest is None:
        manifest = load_manifest(directory)
    elif not isinstance(manifest, dict):
        raise InputError(f"{directory}: manifest must contain a JSON object")
    build = manifest.get("replay_build")
    if not isinstance(build, str) or not build:
        raise InputError(f"{directory}: manifest has no replay_build")
    if region is not None and build_region(build) != region:
        stats.other_region[build] += 1
        return None
    groups: set = set()
    fields: set = set()
    for path, members in declaration_groups(manifest, allow_missing_fields=True):
        path = sys.intern(path)
        groups.add(path)
        stats.main_groups += 1
        for f in members:
            stats.main_fields += 1
            name, checksum = f.get("name"), f.get("compatible_checksum")
            if not isinstance(name, str) or not name or type(checksum) is not int:
                # Counted and failed like an orphaned checkpoint field. Kept
                # under None, a nameless field at a mapped handle resolved
                # through the handle alone.
                stats.fields_without_identity += 1
                continue
            handle = f.get("handle")
            if not is_u32(checksum) or (handle is not None and not is_u32(handle)):
                raise InputError(f"{directory}: invalid checksum or handle for {path}.{name}")
            fields.add((path, sys.intern(name), checksum, handle))

    group_file = directory / "checkpoint_export_groups.parquet"
    field_file = directory / "checkpoint_export_fields.parquet"
    has_groups = is_file(group_file)
    if has_groups != is_file(field_file):
        raise InputError(f"{directory}: only one of the two checkpoint declaration tables")
    if has_groups:
        _read_checkpoint(group_file, field_file, stats, groups, fields)
    stats.exports += 1
    return Replay(str(directory), build, frozenset(groups), frozenset(fields))


def _read_checkpoint(group_file, field_file, stats, groups, fields):
    """Add only declarations joined by scope, group ordinal and path index."""
    import pyarrow as pa
    import pyarrow.compute as pc
    from wire_bits import column_rows, column_values

    stats.exports_with_checkpoints += 1
    gt, ft = read_checkpoint_declarations(group_file, field_file, path_index=True)
    if gt["group_path"].null_count:
        raise InputError(f"{group_file}: invalid group_path")
    groups.update(map(_intern, column_values(pc.unique(gt["group_path"]))))
    stats.checkpoint_groups += gt.num_rows
    joined, repeated = join_checkpoint_declarations(
        gt.append_column("declared", pa.repeat(True, gt.num_rows)), ft, allow_repeated=True)
    stats.repeated_checkpoint_groups += repeated
    declared = pc.is_valid(joined["declared"])
    mine, theirs = joined["path_name_index"], joined["group_path_index"]
    same = pc.or_(pc.fill_null(pc.equal(mine, theirs), False),
                  pc.and_(pc.is_null(mine), pc.is_null(theirs)))
    stats.orphan_checkpoint_fields += joined["declared"].null_count
    mismatches = pc.sum(pc.and_(declared, pc.invert(same))).as_py() or 0
    stats.path_index_mismatches += mismatches
    if joined["declared"].null_count or mismatches:
        joined = joined.filter(pc.and_(declared, same))
    identity = ["group_path", "rendered_name", "compatible_checksum", "handle"]
    unique = joined.group_by(identity, use_threads=False).aggregate([])
    fields.update((_intern(g), _intern(n), c, h) for g, n, c, h in column_rows(unique))
    stats.checkpoint_fields += ft.num_rows


def _build_match(build: str) -> re.Match:
    m = BUILD_RE.search(build)
    if m is None:
        raise InputError(
            f"build {build!r} carries no release-MM.mm or release-china-MM.mm version to order it by")
    return m


def build_version(build: str) -> tuple[int, int]:
    major, minor = release(build).split(".")
    return int(major), int(minor)


def build_region(build: str) -> str:
    """`china` for `release-china-MM.mm`, else `global`."""
    return _build_match(build).group(1) or "global"


def release(build: str) -> str:
    """`MM.mm`, the version alone: a global and a regional build of one release
    share it, which is why `short` must not be used to tell them apart."""
    return _build_match(build)[2]


def short(build: str) -> str:
    """`MM.mm` for a global build, `china-MM.mm` for a regional one: the label
    keeps the lineage, so `13.11` and `china-13.11` stay two builds in every
    report line, expected-finding match and `--compare` argument."""
    region, version = _build_match(build).groups()
    return f"{region}-{version}" if region else version


def parse_compare(values: list[str], region: str) -> tuple[str, list[str]]:
    """`(region, [release, release])` of `--compare FROM TO`, each `MM.mm` or
    `<region>-MM.mm`. InputError unless both name the same lineage, that
    lineage is the `--region` being judged, and the releases increase."""
    matches = [COMPARE_RELEASE.match(v) for v in values]
    if not all(matches):
        raise InputError("--compare requires two increasing releases, e.g. 13.10 13.11 "
                         "or china-13.10 china-13.11")
    regions = {m.group(1) or "global" for m in matches}
    if len(regions) != 1:
        raise InputError("--compare names releases of two build lineages; "
                         "give both the same region prefix")
    [named] = regions
    if named != region:
        raise InputError(f"--compare names {named} releases but --region is {region}")
    releases = [m.group(2) for m in matches]
    if build_version("release-" + releases[0]) >= build_version("release-" + releases[1]):
        raise InputError("--compare requires two increasing releases, e.g. 13.10 13.11")
    return named, releases
