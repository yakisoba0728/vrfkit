#!/usr/bin/env python3
"""Report, per game build, whether each name-keyed overlay entry is still declared.

Almost every typed value vrfkit emits is keyed on something the replay
declares. A patch that moves, renames or stops replicating it breaks nothing
loudly: the key stops matching, the rows arrive untyped and `Decode errors: 0`
holds (Cypher's tripwire moved from `.../Gumshoe/S0/Ability_E/` to
`.../Ability_4/` between 13.00 and 13.01). Only declarations are read: the
manifest's `net_field_export_groups` and, when present, the checkpoint
`checkpoint_export_groups` / `checkpoint_export_fields` tables joined on
(`checkpoint_index`, `group_ordinal`). Nothing is decoded; no game install is
read.

Entries, parsed from the Rust sources on every run (a count that disagrees
with the array length its source declares fails):

  table     `OVERLAY_TABLE` (table.rs): (group, field name) -> type
  handle    `OVERLAY_HANDLE_TABLE` (table.rs): (group, handle) -> field name
  scoped    `SCOPED_TYPES` (scoped_types.rs): (name, group, checksum) -> type
  checksum  `CHECKSUM_TYPES` (checksum_table.rs): checksum -> type
  route     the measured array routes: the arms of `measured_array_route`
            (sink/blobs.rs) and the `NetworkedProjectilePath` gate
            (sink/rpc.rs), checked against `MeasuredArrayRoute::ALL`
  remap     the class groups `KNOWN_SUBOBJECT_CLASS_PATHS` (sink/paths.rs)
            routes components to, read through `check_component_remaps`
  alias     the source groups of `GROUP_ALIASES` (overlay.rs)

Not covered: the handle-keyed member tables of the array routes, the
`MulticastRespondToValidMapClick` gate and the life-change schemas in
sink/rpc.rs, the `struct_blob_kind` names, and the effect-blob parameter names
(vrf-decode/src/effect.rs).

`table` entries match in `resolve_entry`'s order (overlay_mirror), so `Role` /
`RemoteRole`, declared as `215` / `216`, count only through a handle entry; a
real name at a mapped handle the table does not know is a conflict, as in
overlay.rs. Per (entry, build) an entry is declared, field-missing (its group
is; for a checksum, a group carrying it anywhere in the input) or not observed.

Each build is compared with its REFERENCE WINDOW: the builds before it, newest
first, until they hold `REFERENCE_REPLAYS` replays (13.00 alone is one replay
without the old tripwire groups). An entry declared there and not in the build
is field-missing (its group still is), moved (the group is gone and a
SUCCESSOR appears: a new group of the same kind whose class name is the same,
differs in one `_` token of at most `SHORT_TOKEN` characters, or declares one
of the old group's (name, checksum) pairs that at most `RARE_PAIR_GROUPS`
reference groups declare), or vanished. A move is `covered` when the
successor's field resolves to the entry's own type, `lost` otherwise. `drift`
(a table or handle entry declared under a checksum its single-checksum
reference never carried) and `conflicts` are reported, never failed.

An absence is EVIDENCE when p <= `ALPHA` -- the chance that the build's `m`
replays all miss the `k` of `c` reference replays declaring it, C(c+m-k, m) /
C(c+m, m) -- and the build has `MIN_CONTEXT` such replays; otherwise it is
weak and never fails. On the 1,018-replay corpus (24 builds) the largest
evidenced p was 1.9e-4 and the smallest weak one 0.0165.

Exit 1 on an evidenced field-missing entry or lost move not listed with its
reason in `tools/fixtures/entry_survival_expected.json`, on a listed item for a
judgeable build that matches nothing (STALE), a checkpoint field joining no one
group, a main-stream field without a name or checksum, and a Rust table that
does not parse. A build is judgeable when it is after the first and has
`MIN_CONTEXT` replays; a listed item naming any other build is not applicable,
and one naming a build of another region is filtered out and counted.
Exit 2 when there is nothing to judge: no export, no declarations, a build with
no version, fewer than two builds, no judgeable build, or no (entry, build)
pair judged. A new build is judged
against the builds before it, so export it into the same --root as they are.

A regional build (`release-china-13.11`) is a separate lineage: it is not
judged against the global builds, and the two cannot be ordered together. A run
judges one region (`--region`, default `global`); exports of any other region
are skipped, counted and listed per build in the report, never dropped quietly.

Usage:
    python tools/check_entry_survival.py --root <exports-root> [--root ...]
    python tools/check_entry_survival.py --root <root> --show 'Gumshoe'
    python tools/check_entry_survival.py --root <root> --json report.json
"""

from __future__ import annotations

import argparse
import collections
import json
import math
import re
import sys
from collections.abc import Iterable
from dataclasses import dataclass, field
from pathlib import Path

import overlay_mirror as mirror
from atomic_io import (atomic_write_text, console, export_inputs, is_dir, is_file, load_manifest,
                       refuse_input_path, strict_json_loads)
from check_component_remaps import remap_entries, table_source, unparsed_entries
from export_scan import (child_exports, declaration_groups, is_generated_sibling,
                         join_checkpoint_declarations, read_checkpoint_declarations)

REPO = Path(__file__).resolve().parents[1]
TABLE_RS = REPO / "crates" / "vrf-decode" / "src" / "table.rs"
SCOPED_RS = REPO / "crates" / "vrf-decode" / "src" / "scoped_types.rs"
CHECKSUM_RS = REPO / "crates" / "vrf-decode" / "src" / "checksum_table.rs"
OVERLAY_RS = REPO / "crates" / "vrf-decode" / "src" / "overlay.rs"
BLOBS_RS = REPO / "crates" / "vrfkit" / "src" / "sink" / "blobs.rs"
RPC_RS = REPO / "crates" / "vrfkit" / "src" / "sink" / "rpc.rs"
ROUTES_RS = REPO / "crates" / "vrfkit" / "src" / "sink" / "measured_routes.rs"
EXPECTED_JSON = REPO / "tools" / "fixtures" / "entry_survival_expected.json"

#: Largest sampling probability that is still evidence (the module docstring
#: gives the corpus numbers either side).
ALPHA = 1e-3
#: Fewest replays (declaring the group, or at all for a move) a build needs
#: before an absence in it can fail. Every legacy build holds at most three.
MIN_CONTEXT = 10
#: Replays the reference window gathers before it stops growing backwards.
REFERENCE_REPLAYS = 30
#: Longest token that may differ between an old and a successor class name.
SHORT_TOKEN = 2
#: Most groups a (name, checksum) pair may be declared by, across the
#: reference, and still nominate a successor.
RARE_PAIR_GROUPS = 3

KINDS = ("table", "handle", "scoped", "checksum", "route", "remap", "alias")
#: Kinds keyed on a group alone: they can be declared or not observed, never
#: field-missing.
GROUP_ONLY = ("remap", "alias")

BUILD_RE = re.compile(r"release-(?:(china)-)?(\d+)\.(\d+)\Z")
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


def parse_routes(blobs: str, rpc: str, routes: str) -> list[Entry]:
    """The (group, parent, checksum) of every measured array route.

    `MeasuredArrayRoute::ALL` is the list both halves must add up to: the
    arms of `measured_array_route` in blobs.rs, the RPC-parameter routes that
    rpc.rs gates on its own, and the nested `ABILITY_EFFECT_LOCATIONS_ROUTE`
    triple in blobs.rs. A route added anywhere else fails here.
    """
    m = re.search(r"const ALL: \[Self; (\d+)\] = \[([^\]]*)\];", routes)
    if m is None:
        raise EntryParseError("MeasuredArrayRoute::ALL: not found")
    variants = re.findall(r"Self::(\w+)", m.group(2))
    mirror.check_count("MeasuredArrayRoute::ALL", int(m.group(1)), len(variants),
                       len(set(variants)))

    start = blobs.find("fn measured_array_route(")
    end = blobs.find("\n}\n", start)
    if start < 0 or end < 0:
        raise EntryParseError("measured_array_route: not found")
    body = blobs[start:end]
    group_pattern = r'(?:"((?:[^"\\]|\\.)*)"|_)'
    arms = re.findall(
        r"\(\s*" + group_pattern + r",\s*" + STR + r",\s*Some\(([\d_]+)\),?\s*\)\s*=>\s*\{?\s*"
        r"MeasuredArrayRoute::(\w+)", body, re.S)
    literal = body.count("MeasuredArrayRoute::")
    mirror.check_count("measured_array_route", literal, literal, len(arms))
    found = {v: Entry("route", unescape(g) if g else "*", unescape(n),
                      int(c.replace("_", "")))
             for g, n, c, v in arms}

    consts = {
        cm.group(1): unescape(cm.group(2))
        for cm in re.finditer(r"const\s+(\w+)\s*:\s*&str\s*=\s*" + STR + r"\s*;", rpc, re.S)
    }

    def extract_rpc_gate(text: str) -> tuple[list[str], list[str], list[str]]:
        groups = [unescape(g) for g in re.findall(
            r"param_group_path(?:_ref)?\s*==\s*Some\(\s*" + STR + r"\s*\)", text, re.S)]
        for const_name in re.findall(
                r"param_group_path(?:_ref)?\s*==\s*Some\(\s*([A-Z][A-Z0-9_]*)\s*\)", text):
            if const_name not in consts:
                raise EntryParseError(f"rpc.rs gate references unknown const {const_name}")
            groups.append(consts[const_name])
        names = [unescape(n) for n in re.findall(
            r"param_name\s*==\s*Some\(\s*" + STR + r"\s*\)", text, re.S)]
        checksums = re.findall(r"param_checksum\s*==\s*Some\(([\d_]+)\)", text)
        return groups, names, checksums

    for gate in re.finditer(r"self\.admits\(MeasuredArrayRoute::(\w+)\)", rpc):
        stmt_start = rpc.rfind(";", 0, gate.start()) + 1
        stmt_end = rpc.find(";", gate.start())
        statement = rpc[stmt_start:stmt_end if stmt_end >= 0 else len(rpc)]
        group, name, checksum = extract_rpc_gate(statement)
        if not (group or name or checksum):
            # Follow a ParamRoute.<field> flag back to ParamRoute::classify.
            route_fields = re.findall(r"\broute\.(\w+)\b", statement)
            c_start = rpc.find("fn classify(")
            c_end = rpc.find("\n    }\n", c_start) if c_start >= 0 else -1
            if len(route_fields) == 1 and c_start >= 0 and c_end >= 0:
                classify_body = rpc[c_start:c_end]
                fm = re.search(
                    r"\b" + re.escape(route_fields[0]) + r"\s*:\s*([^,]+),", classify_body, re.S)
                if fm is not None:
                    group, name, checksum = extract_rpc_gate(fm.group(1))
        if not (len(group) == len(name) == len(checksum) == 1):
            raise EntryParseError(
                f"rpc.rs gate for {gate.group(1)}: expected one group, name and checksum")
        if gate.group(1) in found:
            raise EntryParseError(f"route {gate.group(1)} is gated twice")
        found[gate.group(1)] = Entry("route", group[0], name[0],
                                     int(checksum[0].replace("_", "")))
    # A nested route inside a flattened array has no arm of its own: its
    # identity is the triple blobs.rs declares for it.
    nested = re.search(
        r"const\s+ABILITY_EFFECT_LOCATIONS_ROUTE\s*:\s*\(&str,\s*&str,\s*u32\)\s*=\s*\(\s*"
        + STR + r",\s*" + STR + r",\s*([\d_]+),?\s*\)\s*;", blobs, re.S)
    if nested is not None:
        found["AbilityEffectLocations"] = Entry(
            "route", unescape(nested.group(1)), unescape(nested.group(2)),
            int(nested.group(3).replace("_", "")))
    if sorted(found) != sorted(variants):
        raise EntryParseError(
            f"routes parsed {sorted(found)} but MeasuredArrayRoute::ALL lists "
            f"{sorted(variants)}")
    return [found[v] for v in variants]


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
    blobs: str
    rpc: str
    routes: str
    paths: str

    @classmethod
    def from_repo(cls) -> "Sources":
        read = lambda p: p.read_text(encoding="utf-8")  # noqa: E731
        return cls(read(TABLE_RS), read(SCOPED_RS), read(CHECKSUM_RS), read(OVERLAY_RS),
                   read(BLOBS_RS), read(RPC_RS), read(ROUTES_RS), table_source())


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
               + parse_routes(sources.blobs, sources.rpc, sources.routes)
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


def unfinished_exports(root: Path) -> list[Path]:
    """Child directories holding tables but no `manifest.json` (written last):
    an interrupted export or a partial copy."""
    return sorted(c for c in root.iterdir() if is_dir(c) and not is_generated_sibling(c.name)
                  and not is_file(c / "manifest.json") and any(c.glob("*.parquet")))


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
    return list(dict.fromkeys(path.resolve() for path in found))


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
            if not isinstance(name, str) or type(checksum) is not int:
                # Counted and failed like an orphaned checkpoint field. Kept
                # under None, a nameless field at a mapped handle resolved
                # through the handle alone.
                stats.fields_without_identity += 1
                continue
            handle = f.get("handle")
            if not 0 <= checksum < 1 << 32 or (
                    handle is not None and not (type(handle) is int and 0 <= handle < 1 << 32)):
                raise InputError(f"{directory}: invalid checksum or handle for {path}.{name}")
            fields.add((path, sys.intern(name), checksum, handle))

    group_file = directory / "checkpoint_export_groups.parquet"
    field_file = directory / "checkpoint_export_fields.parquet"
    has_groups = is_file(group_file)
    if has_groups != is_file(field_file):
        raise InputError(f"{directory}: only one of the two checkpoint declaration tables")
    if has_groups:
        import pyarrow as pa
        import pyarrow.compute as pc

        stats.exports_with_checkpoints += 1
        gt, ft = read_checkpoint_declarations(group_file, field_file, path_index=True)
        groups.update(map(_intern, pc.unique(gt["group_path"]).to_pylist()))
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
        fields.update(zip(map(_intern, unique["group_path"].to_pylist()),
                          map(_intern, unique["rendered_name"].to_pylist()),
                          unique["compatible_checksum"].to_pylist(), unique["handle"].to_pylist()))
        stats.checkpoint_fields += ft.num_rows
    stats.exports += 1
    return Replay(str(directory), build, frozenset(groups), frozenset(fields))


def _build_match(build: str) -> re.Match:
    m = BUILD_RE.search(build)
    if m is None:
        raise InputError(
            f"build {build!r} carries no release-MM.mm or release-china-MM.mm version to order it by")
    return m


def build_version(build: str) -> tuple[int, int]:
    m = _build_match(build)
    return int(m.group(2)), int(m.group(3))


def build_region(build: str) -> str:
    """`china` for `release-china-MM.mm`, else `global`."""
    return _build_match(build).group(1) or "global"


def release(build: str) -> str:
    """`MM.mm`, the version alone: a global and a regional build of one release
    share it, which is why `short` must not be used to tell them apart."""
    major, minor = build_version(build)
    return f"{major}.{minor:02d}"


def short(build: str) -> str:
    """`MM.mm` for a global build, `china-MM.mm` for a regional one: the label
    keeps the lineage, so `13.11` and `china-13.11` stay two builds in every
    report line, expected-finding match and `--compare` argument."""
    region = build_region(build)
    return release(build) if region == "global" else f"{region}-{release(build)}"


COMPARE_RELEASE = re.compile(r"(?:(china)-)?([0-9]+\.[0-9]{2})\Z")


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


@dataclass
class Tally:
    """Everything per build the judgement needs, with no replay retained."""
    builds: list[str]
    replays: dict            # build -> replays
    hits: dict               # Entry -> Counter(build -> replays declaring it)
    contexts: dict           # Entry -> Counter(build -> replays declaring its group)
    identities: dict         # Entry -> build -> {(wire name, checksum)}
    conflicts: dict          # handle Entry -> Counter(build -> replays with a conflict)
    group_replays: dict      # build -> Counter(group -> replays), literal groups
    declarations: dict       # build -> Counter((group, name, checksum, handle) -> replays)
    _by_group: dict = field(default_factory=dict)

    def by_group(self, build: str) -> dict:
        """`{group: {(name, checksum, handle)}}` declared in `build`."""
        if build not in self._by_group:
            index = collections.defaultdict(set)
            for (g, n, c, h) in self.declarations[build]:
                index[g].add((n, c, h))
            self._by_group[build] = index
        return self._by_group[build]

    def pairs(self, builds, group: str) -> set:
        """`(name, checksum)` pairs `group` declares in any of `builds`."""
        return {(n, c) for b in builds for (n, c, _) in self.by_group(b).get(group, ())}


def _declared_entries(r: Replay, overlay: Overlay) -> tuple[set, set, list]:
    """One replay's `(declared entries, conflicted handle entries,
    [(entry, wire name, checksum), ...])`."""
    conflicted: set = set()
    notes: list = []
    for group, name, checksum, handle in r.fields:
        resolved = overlay.resolve(group, name, checksum, handle)
        if resolved is not None and resolved.step in ("table", "alias"):
            notes.append((resolved.entry, name, checksum))
        if handle is not None:
            via, state = overlay.handle_state(group, name, handle)
            if state == "hit":
                notes.append((via, name, checksum))
            elif state == "conflict":
                conflicted.add(via)
        if checksum is not None:
            for entry in (overlay.scoped.get((name, group, checksum)), overlay.checksums.get(checksum),
                          overlay.routes.get((group, name, checksum))
                          or overlay.routes.get(("*", name, checksum))):
                if entry is not None:
                    notes.append((entry, name, checksum))
    hit = {entry for entry, _, _ in notes}
    for group in r.groups:
        for table in (overlay.remaps, overlay.alias_entries):
            if group in table:
                hit.add(table[group])
    return hit, conflicted, notes


def _group_contexts(r: Replay, overlay: Overlay, group_keyed: list, literal_keyed: list):
    """The entries whose group this replay declares."""
    effective = set(r.groups)
    effective.update(overlay.aliases[g] for g in r.groups if g in overlay.aliases)
    yield from (entry for entry in group_keyed if entry.group in effective)
    yield from (entry for entry in literal_keyed if entry.group in r.groups)


def _carrier_contexts(entries: list, declarations: dict, groups_by_build: dict, builds: list,
                      contexts: dict) -> None:
    """The context of an entry that names no group (a checksum, or a `*` route's
    name and checksum): replays declaring any group that ever carried it."""
    def key(entry):
        return entry.checksum if entry.kind == "checksum" else (entry.name, entry.checksum)

    carriers = {key(entry): set() for entry in entries}
    for fields in declarations.values():
        for group, name, checksum, _ in fields:
            for carried in (checksum, (name, checksum)):
                if carried in carriers:
                    carriers[carried].add(group)
    for entry in entries:
        paths = carriers[key(entry)]
        if paths:
            for build in builds:
                count = sum(not paths.isdisjoint(groups) for groups in groups_by_build[build])
                if count:
                    contexts[entry][build] = count


def tally(replays: Iterable[Replay], catalog: Catalog, overlay: Overlay) -> Tally:
    kinds = catalog.by_kind()
    # A checksum's carriers can first appear in a later export. Keep only
    # each replay's group set until all carriers are known.
    groups_by_build = collections.defaultdict(list)
    hits = collections.defaultdict(collections.Counter)
    contexts = collections.defaultdict(collections.Counter)
    identities = collections.defaultdict(lambda: collections.defaultdict(set))
    conflicts = collections.defaultdict(collections.Counter)
    group_replays = collections.defaultdict(collections.Counter)
    declarations = collections.defaultdict(collections.Counter)
    group_keyed = kinds["table"] + kinds["handle"]
    literal_keyed = kinds["scoped"] + [e for e in kinds["route"] if e.group != "*"]
    carried = kinds["checksum"] + [e for e in kinds["route"] if e.group == "*"]

    for r in replays:
        build = r.build
        groups_by_build[build].append(r.groups)
        group_replays[build].update(r.groups)
        declarations[build].update(r.fields)
        hit, conflicted, notes = _declared_entries(r, overlay)
        for entry, name, checksum in notes:
            identities[entry][build].add((name, checksum))
        for entry in hit:
            hits[entry][build] += 1
        for entry in conflicted:
            conflicts[entry][build] += 1
        for entry in _group_contexts(r, overlay, group_keyed, literal_keyed):
            contexts[entry][build] += 1
    versions = {b: build_version(b) for b in groups_by_build}
    if len(set(versions.values())) != len(versions):
        raise InputError("two build strings carry the same version; cannot order them")
    builds = sorted(versions, key=versions.get)
    replay_count = {b: len(groups_by_build[b]) for b in builds}
    for entry in kinds["remap"] + kinds["alias"]:
        contexts[entry].update(replay_count)
    _carrier_contexts(carried, declarations, groups_by_build, builds, contexts)
    return Tally(builds, replay_count, hits, contexts, identities, conflicts,
                 {b: group_replays[b] for b in builds}, {b: declarations[b] for b in builds})


def p_absent(total: int, hits: int, drawn: int) -> float:
    """Chance that `drawn` of `total` replays, `hits` of which declare the
    entry, all miss it: C(total - hits, drawn) / C(total, drawn)."""
    if hits <= 0 or drawn <= 0:
        return 1.0
    if drawn > total - hits:
        return 0.0
    return math.comb(total - hits, drawn) / math.comb(total, drawn)


def reference_window(builds: list[str], replays: dict, index: int) -> list[str]:
    """The builds before `builds[index]`, newest first, until they hold at least
    `REFERENCE_REPLAYS` replays (or run out)."""
    window, total = [], 0
    for j in range(index - 1, -1, -1):
        window.append(builds[j])
        total += replays[builds[j]]
        if total >= REFERENCE_REPLAYS:
            break
    return window


def group_kind(group: str) -> tuple[str, str]:
    if ":" in group:
        return ("rpc", group.split(":", 1)[1])
    if group.endswith("_ClassNetCache"):
        return ("cnc", "")
    return ("property", "")


def class_leaf(group: str) -> str:
    """The class name a group path ends in, without its RPC or CNC suffix."""
    base = group.split(":", 1)[0]
    if base.endswith("_ClassNetCache"):
        base = base[: -len("_ClassNetCache")]
    return base.rsplit(".", 1)[-1].rsplit("/", 1)[-1]


def leaf_rule(old: str, new: str) -> str | None:
    """How two class names match, if they do.

    The same name, or the same `_`-separated tokens but one, where both of the
    differing tokens are at most `SHORT_TOKEN` characters -- an ability slot
    (`E` -> `4`) or an index, not a different word.
    """
    a, b = class_leaf(old), class_leaf(new)
    if a == b:
        return "same class name"
    ta, tb = a.split("_"), b.split("_")
    if len(ta) != len(tb):
        return None
    diff = [(x, y) for x, y in zip(ta, tb) if x != y]
    if len(diff) == 1 and len(diff[0][0]) <= SHORT_TOKEN and len(diff[0][1]) <= SHORT_TOKEN:
        return f"one short token {diff[0][0]!r} -> {diff[0][1]!r}"
    return None


@dataclass(frozen=True)
class Successor:
    group: str
    rule: str
    replays: int
    shared: int      # of the old group's reference (name, checksum) pairs


def _rule_rank(rule: str) -> int:
    if rule == "same class name":
        return 0
    return 1 if rule.startswith("one short token") else 2


def _successor_index(tally_: Tally, build: str, window: list[str]):
    """Index new groups and the pairs they could share with a vanished group.

    Rarity counts distinct groups across the entire reference window. A field
    declared on several handles or builds in one group still counts once.
    """
    previous = set().union(*(tally_.group_replays[b] for b in window))
    fresh = collections.defaultdict(dict)
    owners = {}
    for group in tally_.group_replays[build]:
        if group not in previous:
            pairs = tally_.pairs([build], group)
            fresh[group_kind(group)][group] = pairs
            for pair in pairs:
                owners.setdefault(pair, set())
    if owners:
        for b in window:
            for group, declarations in tally_.by_group(b).items():
                for name, checksum, _ in declarations:
                    groups = owners.get((name, checksum))
                    if groups is not None and len(groups) <= RARE_PAIR_GROUPS:
                        groups.add(group)
    rare = {pair for pair, groups in owners.items() if len(groups) <= RARE_PAIR_GROUPS}
    return fresh, rare


def find_successors(tally_: Tally, group: str, build: str, window: list[str],
                    *, index=None) -> list[Successor]:
    """Groups that took over from `group`, which `build` no longer declares:
    the successor rule of the module docstring's `moved` state (`leaf_rule`,
    or one of `group`'s RARE reference pairs)."""
    by_kind, rare = index if index is not None else _successor_index(tally_, build, window)
    fresh = by_kind.get(group_kind(group))
    if not fresh:
        return []
    old_pairs = tally_.pairs(window, group)
    rare = rare & old_pairs
    out = []
    for g, cur_pairs in fresh.items():
        if g == group:
            continue
        rule = leaf_rule(group, g)
        if rule is None and rare & cur_pairs:
            rule = f"shares {len(rare & cur_pairs)} rare field(s)"
        if rule is not None:
            out.append(Successor(g, rule, tally_.group_replays[build][g],
                                 len(old_pairs & cur_pairs)))
    out.sort(key=lambda s: (_rule_rank(s.rule), -s.shared, -s.replays, s.group))
    return out


@dataclass
class Finding:
    build: str
    ref_builds: list
    entry: Entry
    category: str             # field-missing | moved | vanished
    k_ref: int
    c_ref: int
    n_ref: int
    c_cur: int
    n_cur: int
    p: float
    evidenced: bool
    successors: list = field(default_factory=list)
    coverage: str = ""        # covered | lost (moved only)
    coverage_detail: str = ""
    new_fields: list = field(default_factory=list)
    expected: dict | None = None

    @property
    def failing(self) -> bool:
        """Would fail without an expected-list item."""
        if not self.evidenced:
            return False
        return self.category == "field-missing" or (
            self.category == "moved" and self.coverage != "covered")

    @property
    def fails(self) -> bool:
        return self.failing and self.expected is None


UNTYPED = frozenset({normalize_type("FieldType::Raw"), normalize_type("FieldType::Skip")})


def coverage(overlay: Overlay, tally_: Tally, finding: Finding) -> tuple[str, str]:
    """Whether the successor's own declaration of the field still gets the
    entry's type, and how: `covered` when it resolves to the same type, or
    when a `Raw` / `Skip` entry's successor field is untyped too (no typed row
    to lose); anything else is `lost`, including a successor that does not
    declare the field under the same checksum.
    """
    entry, succ = finding.entry, finding.successors[0].group
    if entry.kind in GROUP_ONLY:
        same = (overlay.remaps if entry.kind == "remap" else overlay.alias_entries)
        return ("covered", f"successor is itself a {entry.kind} key") if succ in same \
            else ("lost", f"no {entry.kind} entry names the successor")
    if entry.kind == "route":
        if ((succ, entry.name, entry.checksum) in overlay.routes
                or ("*", entry.name, entry.checksum) in overlay.routes):
            return "covered", "the successor is a route key too"
        return "lost", "no route names the successor"
    wanted = set()
    for b in finding.ref_builds:
        wanted |= tally_.identities[entry].get(b, set())
    succ_fields = tally_.by_group(finding.build).get(succ, ())
    declared = sorted(((n, c, h) for (n, c, h) in succ_fields if (n, c) in wanted),
                      key=lambda t: (str(t[0]), t[1] or 0, t[2] or 0))
    if not declared:
        names = sorted({n for n, _ in wanted}, key=str)
        other = sorted({(n, c) for (n, c, _) in succ_fields if n in names}, key=str)
        if other:
            return "lost", ("the successor declares " + ", ".join(f"{n} {c}" for n, c in other)
                            + " -- not the reference checksum")
        return "lost", f"the successor does not declare {', '.join(map(str, names)) or '?'}"
    results = [(n, c, overlay.resolve(succ, n, c, h)) for n, c, h in declared]
    for n, c, resolved in results:
        if resolved is not None and resolved.ftype == entry.ftype:
            return "covered", f"{n} resolves to the same type ({resolved.step})"
    if entry.ftype in UNTYPED and all(r is None or r.ftype in UNTYPED for _, _, r in results):
        return "covered", f"{entry.ftype.split('::')[-1]} here, untyped under the successor too"
    n, c, resolved = results[0]
    got = "nothing" if resolved is None else f"{resolved.ftype} ({resolved.step})"
    return "lost", f"the successor declares {n} {c}; it resolves to {got}"


@dataclass
class Judgement:
    findings: list
    per_build: dict           # build -> dict of counts
    drift: list               # (build, entry, new identities)
    windows: dict             # build -> reference builds


def _state_counts(tally_: Tally, catalog: Catalog, build: str) -> collections.Counter:
    counts = collections.Counter()
    for entry in catalog.entries:
        k = tally_.hits[entry][build]
        c = tally_.contexts[entry][build] if entry.kind not in GROUP_ONLY else 0
        counts[f"{entry.kind}:" + ("declared" if k else "missing" if c else "unobserved")] += 1
        if entry.kind == "handle":
            counts["conflicts"] += tally_.conflicts[entry][build]
    return counts


def _checksum_drift(tally_: Tally, overlay: Overlay, entry: Entry, build: str, window: list) -> list:
    """The `(name, checksum)` pairs a surviving table or handle entry is newly declared under."""
    if entry.kind not in ("table", "handle"):
        return []
    # One reference checksum only: flattened struct members (`G`, `R` on
    # BombPlayerState, `CurrentValue` on AresAttributeSet) carry several by
    # design and would list every build. A new checksum `checksum_table.rs`
    # types the same way is a second property of that name.
    seen = set().union(*(tally_.identities[entry].get(b, set()) for b in window))
    old = {cs for _, cs in seen}
    if len(old) != 1:
        return []
    new = {(n, cs) for n, cs in tally_.identities[entry].get(build, set())
           if cs not in old and not (cs in overlay.checksums and
                                     overlay.checksums[cs].ftype == entry.ftype)}
    return sorted(new, key=str)


def _successor_finder(tally_: Tally, build: str, window: list):
    """`find_successors` for one build, cached per group."""
    cache: dict = {}
    index = None

    def find(group: str) -> list:
        nonlocal index
        if group not in cache:
            if index is None:
                index = _successor_index(tally_, build, window)
            cache[group] = find_successors(tally_, group, build, window, index=index)
        return cache[group]
    return find


def _judge_absence(tally_: Tally, overlay: Overlay, entry: Entry, build: str, window: list,
                   k_ref: int, successors_of) -> Finding:
    """The finding for an entry the window declares and `build` does not."""
    n_ref = sum(tally_.replays[b] for b in window)
    n_cur = tally_.replays[build]
    contexts = tally_.contexts[entry]
    c_ref = sum(contexts[b] for b in window)
    c = contexts[build]
    if entry.kind in GROUP_ONLY:
        # Keyed on the group alone: its presence IS the entry, so the group's
        # reference count is `k_ref` and it is absent now.
        c_ref, c = k_ref, 0
    if c:
        p = p_absent(c_ref + c, k_ref, c)
        f = Finding(build, window, entry, "field-missing", k_ref, c_ref, n_ref, c,
                    n_cur, p, c >= MIN_CONTEXT and p <= ALPHA)
        if entry.group is not None:
            before = {n for b in window for (n, _, _) in tally_.by_group(b).get(entry.group, ())}
            f.new_fields = sorted({str(n) for (n, _, _) in tally_.by_group(build).get(entry.group, ())
                                   if n not in before})
        return f
    p = p_absent(n_ref + n_cur, c_ref, n_cur)
    evidenced = n_cur >= MIN_CONTEXT and p <= ALPHA
    successors = [] if entry.group is None else successors_of(entry.group)
    f = Finding(build, window, entry, "moved" if successors else "vanished", k_ref,
                c_ref, n_ref, c, n_cur, p, evidenced, successors)
    if successors:
        f.coverage, f.coverage_detail = coverage(overlay, tally_, f)
    return f


def judge(tally_: Tally, catalog: Catalog, overlay: Overlay) -> Judgement:
    findings, drift, windows, per_build = [], [], {}, {}
    builds = tally_.builds
    for i, build in enumerate(builds):
        counts = per_build[build] = _state_counts(tally_, catalog, build)
        if i == 0:
            continue
        window = windows[build] = reference_window(builds, tally_.replays, i)
        successors_of = _successor_finder(tally_, build, window)
        for entry in catalog.entries:
            hits = tally_.hits[entry]
            k_ref = sum(hits[b] for b in window)
            if k_ref == 0:
                continue
            counts["judged"] += 1
            if hits[build]:
                counts["survived"] += 1
                new = _checksum_drift(tally_, overlay, entry, build, window)
                if new:
                    drift.append((build, entry, new))
                continue
            findings.append(_judge_absence(tally_, overlay, entry, build, window, k_ref, successors_of))
    return Judgement(findings, per_build, drift, windows)


EXPECTED_KEYS = {"entry", "build", "finding", "reason", "evidence"}


def load_expected(path: Path) -> list[dict]:
    """The reasoned exceptions. Malformed items are a failure, not a skip."""
    data = strict_json_loads(path.read_text(encoding="utf-8"))
    items = data.get("expected") if isinstance(data, dict) else None
    if not isinstance(items, list):
        raise ValueError(f"{path}: no `expected` list")
    seen = set()
    for i, item in enumerate(items):
        if not isinstance(item, dict) or set(item) != EXPECTED_KEYS:
            raise ValueError(f"{path}: item {i} must have exactly {sorted(EXPECTED_KEYS)}")
        if item["finding"] not in ("field-missing", "moved"):
            raise ValueError(f"{path}: item {i}: finding must be field-missing or moved")
        for k in ("entry", "build", "reason", "evidence"):
            if not isinstance(item[k], str) or not item[k].strip():
                raise ValueError(f"{path}: item {i} has no {k}")
        key = (item["entry"], item["build"], item["finding"])
        if key in seen:
            raise ValueError(f"{path}: item {i} repeats {key}")
        seen.add(key)
    return items


def apply_expected(findings: list, items: list[dict], judgeable: set | None = None) -> list[dict]:
    """Attach each item to the failing finding it names; return the stale ones.
    Given `judgeable` releases, an item naming any other is not applicable, not stale."""
    index = {(f.entry.key, short(f.build), f.category): f for f in findings if f.failing}
    stale = []
    for item in items:
        f = index.get((item["entry"], item["build"], item["finding"]))
        if f is None:
            if judgeable is None or item["build"] in judgeable:
                stale.append(item)
        else:
            f.expected = item
    return stale


def _span(builds: list[str]) -> str:
    if not builds:
        return "--"
    ordered = sorted(builds, key=build_version)
    first, last = short(ordered[0]), short(ordered[-1])
    return first if first == last else f"{first}-{last}"


def summary_lines(tally_: Tally, judgement: Judgement) -> list[str]:
    lines = ["states per build: declared / field-missing / not observed"]
    head = f"{'build':<6} {'replays':>7}  " + "  ".join(f"{k:>16}" for k in KINDS)
    lines.append(head)
    for b in tally_.builds:
        c = judgement.per_build[b]
        cells = []
        for k in KINDS:
            cell = f"{c[k + ':declared']}/{c[k + ':missing']}/{c[k + ':unobserved']}"
            cells.append(f"{cell:>16}")
        lines.append(f"{short(b):<6} {tally_.replays[b]:>7}  " + "  ".join(cells))

    lines.append("")
    lines.append("against the reference window: entries it declared, and what became of them")
    lines.append(f"{'build':<6} {'reference':>17} {'judged':>6} {'survived':>8} "
                 f"{'missing ev/weak':>15} {'moved lost/cov/weak':>19} "
                 f"{'vanished ev/weak':>16} {'drift':>5} {'conflicts':>9} {'failing':>7} "
                 f"{'listed':>6}")
    by_build = collections.defaultdict(list)
    for f in judgement.findings:
        by_build[f.build].append(f)
    drift = collections.Counter(b for b, _, _ in judgement.drift)
    for b in tally_.builds[1:]:
        c = judgement.per_build[b]
        fs = by_build[b]
        window = judgement.windows[b]
        ref = f"{_span(window)} ({sum(tally_.replays[x] for x in window)})"
        miss = [f for f in fs if f.category == "field-missing"]
        moved = [f for f in fs if f.category == "moved"]
        van = [f for f in fs if f.category == "vanished"]
        mv = (f"{sum(f.evidenced and f.coverage != 'covered' for f in moved)}/"
              f"{sum(f.evidenced and f.coverage == 'covered' for f in moved)}/"
              f"{sum(not f.evidenced for f in moved)}")
        lines.append(
            f"{short(b):<6} {ref:>17} {c['judged']:>6} {c['survived']:>8} "
            f"{sum(f.evidenced for f in miss):>7}/{sum(not f.evidenced for f in miss):<7} "
            f"{mv:>19} "
            f"{sum(f.evidenced for f in van):>8}/{sum(not f.evidenced for f in van):<7} "
            f"{drift[b]:>5} {c['conflicts']:>9} {sum(f.fails for f in fs):>7} "
            f"{sum(f.expected is not None for f in fs):>6}")
    return lines


def _counts(f: Finding) -> str:
    if f.category == "field-missing":
        return (f"{f.k_ref}/{f.c_ref} group replays -> 0/{f.c_cur}, p={f.p:.1e}")
    return f"group in {f.c_ref}/{f.n_ref} replays -> 0/{f.n_cur}, p={f.p:.1e}"


def _verdict(f: Finding) -> str:
    if f.expected is not None:
        return "expected"
    return "FAIL" if f.fails else "reported"


def finding_lines(judgement: Judgement, verbose: bool) -> list[str]:
    lines = []
    evidenced = [f for f in judgement.findings if f.evidenced]
    missing = [f for f in evidenced if f.category == "field-missing"]
    lines.append(f"structural findings (field-missing with evidence): {len(missing)}")
    for f in missing:
        lines.append(f"  {short(f.build)}  {_verdict(f):<8} {f.entry.label}")
        lines.append(f"         {_counts(f)}; new in the group this build: "
                     + (", ".join(f.new_fields[:8]) + (" ..." if len(f.new_fields) > 8 else "")
                        if f.new_fields else "none"))
        if f.expected is not None:
            lines.append(f"         listed: {f.expected['reason']}")

    moved = [f for f in evidenced if f.category == "moved"]
    groups = collections.OrderedDict()
    for f in moved:
        groups.setdefault((f.build, f.entry.group), []).append(f)
    lost = sum(f.coverage != "covered" for f in moved)
    lines.append("")
    lines.append(f"moves with evidence: {len(groups)} group(s), {len(moved)} entr(y/ies): "
                 f"{lost} lost, {len(moved) - lost} covered")
    for (build, group), fs in groups.items():
        f0 = fs[0]
        best = f0.successors[0]
        lines.append(f"  {short(build)}  {group}")
        lines.append(f"         {_counts(f0)}")
        lines.append(f"         successor: {best.group}")
        lines.append(f"           [{best.rule}; declared in {best.replays}/{f0.n_cur} replays; "
                     f"shares {best.shared} reference field(s)]"
                     + (f" (+{len(f0.successors) - 1} other candidate(s))"
                        if len(f0.successors) > 1 else ""))
        for f in fs:
            lines.append(f"         {_verdict(f):<8} {f.coverage:<7} {f.entry.kind:<8} "
                         f"{f.entry.name or '-'}: {f.coverage_detail}")

    vanished = [f for f in evidenced if f.category == "vanished"]
    vgroups = collections.OrderedDict()
    for f in vanished:
        vgroups.setdefault((f.build, f.entry.group), []).append(f)
    lines.append("")
    lines.append(f"vanished with evidence, no successor found (reported, never failed): "
                 f"{len(vgroups)} group(s), {len(vanished)} entr(y/ies)")
    for (build, group), fs in vgroups.items():
        lines.append(f"  {short(build)}  {group or fs[0].entry.label}: {_counts(fs[0])}, "
                     f"{len(fs)} entr(y/ies)")

    weak = [f for f in judgement.findings if not f.evidenced]
    wc = collections.Counter(f.category for f in weak)
    lines.append("")
    lines.append(f"weak findings (too few replays, or p > {ALPHA:g}; never failed): "
                 f"field-missing {wc['field-missing']}, moved {wc['moved']}, "
                 f"vanished {wc['vanished']}")
    if verbose:
        for f in weak:
            lines.append(f"  {short(f.build)}  {f.category:<13} {f.entry.label}: {_counts(f)}")

    lines.append("")
    lines.append(f"checksum drift (declared, under a checksum the reference never carried; "
                 f"reported): {len(judgement.drift)}")
    for build, entry, new in judgement.drift[: None if verbose else 20]:
        lines.append(f"  {short(build)}  {entry.label}: "
                     + ", ".join(f"{n} {c}" for n, c in new))
    if not verbose and len(judgement.drift) > 20:
        lines.append(f"  ... and {len(judgement.drift) - 20} more (--verbose)")
    return lines


def never_declared(tally_: Tally, catalog: Catalog) -> list[Entry]:
    return [e for e in catalog.entries if not any(tally_.hits[e][b] for b in tally_.builds)]


def show_lines(tally_: Tally, catalog: Catalog, pattern: str) -> list[str]:
    rx = re.compile(pattern)
    chosen = [e for e in catalog.entries if rx.search(e.key)]
    lines = [f"entries matching {pattern!r}: {len(chosen)} -- per build, replays declaring "
             f"the entry / replays declaring its group (of all replays)"]
    lines.append("builds: " + " ".join(f"{short(b)}({tally_.replays[b]})" for b in tally_.builds))
    for e in chosen:
        cells = " ".join(f"{tally_.hits[e][b]}/{tally_.contexts[e][b]}" for b in tally_.builds)
        lines.append(f"  {e.label}")
        lines.append(f"    {cells}")
    return lines


def to_json(tally_: Tally, catalog: Catalog, judgement: Judgement, stale: list) -> dict:
    def fjson(f: Finding) -> dict:
        return {
            "build": short(f.build), "reference": [short(b) for b in f.ref_builds],
            "entry": f.entry.key, "kind": f.entry.kind, "type": f.entry.ftype,
            "category": f.category, "evidenced": f.evidenced, "p": f.p,
            "declared_in_reference": f.k_ref, "group_in_reference": f.c_ref,
            "reference_replays": f.n_ref, "group_in_build": f.c_cur, "build_replays": f.n_cur,
            "successors": [s.__dict__ for s in f.successors],
            "coverage": f.coverage, "coverage_detail": f.coverage_detail,
            "new_fields": f.new_fields, "fails": f.fails,
            "expected": f.expected is not None,
        }
    return {
        "builds": [{"build": short(b), "replays": tally_.replays[b],
                    "reference": [short(x) for x in judgement.windows.get(b, [])],
                    "states": dict(judgement.per_build[b])} for b in tally_.builds],
        "entries": {k: len(v) for k, v in catalog.by_kind().items()},
        "thresholds": {"alpha": ALPHA, "min_context": MIN_CONTEXT,
                       "reference_replays": REFERENCE_REPLAYS, "short_token": SHORT_TOKEN,
                       "rare_pair_groups": RARE_PAIR_GROUPS},
        "findings": [fjson(f) for f in judgement.findings],
        "checksum_drift": [{"build": short(b), "entry": e.key, "new": [list(x) for x in n]}
                           for b, e, n in judgement.drift],
        "never_declared": [e.key for e in never_declared(tally_, catalog)],
        "stale_expected": stale,
    }


def run(replays: Iterable[Replay], catalog: Catalog, expected: list[dict], stats: LoadStats,
        verbose: bool = False, show: str | None = None,
        json_path: Path | None = None, expected_name: str = EXPECTED_JSON.name) -> int:
    overlay = Overlay(catalog)
    t = tally(replays, catalog, overlay)
    if len(t.builds) < 2:
        print(f"FAILED: {len(t.builds)} build(s) in the input -- survival is a comparison "
              f"between builds, so nothing was judged", file=sys.stderr)
        return 2
    judgement = judge(t, catalog, overlay)
    judgeable = {short(b) for b in t.builds[1:] if t.replays[b] >= MIN_CONTEXT}
    listed = len(expected)
    expected = [item for item in expected
                if ("china" if item["build"].startswith("china-") else "global") == stats.region]
    stale = apply_expected(judgement.findings, expected, judgeable)
    matched = sum(f.expected is not None for f in judgement.findings)

    kinds = catalog.by_kind()
    print(f"entry survival: {stats.exports} export(s), {len(t.builds)} builds; "
          f"reference window >= {REFERENCE_REPLAYS} replays, alpha {ALPHA:g}, "
          f"at least {MIN_CONTEXT} replays to judge an absence")
    print(f"judgeable builds (>= {MIN_CONTEXT} replays, after the first): {len(judgeable)}")
    print("entries: " + ", ".join(f"{len(kinds[k])} {k}" for k in KINDS)
          + f" = {len(catalog.entries)}")
    print(f"declarations: {stats.main_groups} main-stream group(s) with {stats.main_fields} "
          f"field(s) ({stats.fields_without_identity} without a name or checksum); "
          f"{stats.exports_with_checkpoints} export(s) with checkpoint tables, "
          f"{stats.checkpoint_groups} group row(s), {stats.checkpoint_fields} field row(s); "
          f"{stats.orphan_checkpoint_fields} field row(s) joining no group, "
          f"{stats.path_index_mismatches} path-index mismatch(es), "
          f"{stats.repeated_checkpoint_groups} repeated group key(s)")
    print(f"skipped generated directories: {len(stats.skipped)}")
    for s in stats.skipped:
        console(f"  {s}")
    print(f"unfinished (tables without manifest.json): {len(stats.unfinished)}")
    for s in stats.unfinished:
        console(f"  {s}")
    print(f"region: {stats.region}; exports skipped as another region: "
          f"{sum(stats.other_region.values())}")
    for build, count in sorted(stats.other_region.items()):
        print(f"  {build}: {count}")
    print()
    for line in summary_lines(t, judgement):
        print(line)
    print()
    for line in finding_lines(judgement, verbose):
        print(line)
    dead = never_declared(t, catalog)
    dc = collections.Counter(e.kind for e in dead)
    print()
    print("never declared in any build of the input: "
          + ", ".join(f"{dc[k]} {k}" for k in KINDS))
    if verbose:
        for e in dead:
            print(f"  {e.label}")
    if show:
        print()
        for line in show_lines(t, catalog, show):
            print(line)
    if json_path is not None:
        atomic_write_text(json_path, json.dumps(to_json(t, catalog, judgement, stale), indent=1))

    print()
    print(f"expected list: {len(expected)} item(s): matched {matched}, stale {len(stale)}, "
          f"not applicable {len(expected) - matched - len(stale)}; "
          f"{listed - len(expected)} of another region filtered")
    failing = [f for f in judgement.findings if f.fails]
    problems = []
    if failing:
        problems.append(f"{len(failing)} entr(y/ies) declared in their reference window lost "
                        f"their declaration with evidence (field-missing, or moved with the "
                        f"typing lost) and are not in {expected_name}")
    if stale:
        problems.append(f"{len(stale)} item(s) of {expected_name} match no failing "
                        f"finding (STALE): " + "; ".join(
                            f"{i['entry']} {i['build']} {i['finding']}" for i in stale))
    if (stats.orphan_checkpoint_fields or stats.path_index_mismatches
            or stats.repeated_checkpoint_groups):
        problems.append("checkpoint field declarations that join no group, or no one group -- "
                        "the input is inconsistent, so what it declares is not known")
    if stats.fields_without_identity:
        problems.append("main-stream field declarations without a name or checksum -- the "
                        "input is inconsistent, so what it declares is not known")
    if problems:
        print()
        for p in problems:
            print(f"FAILED: {p}", file=sys.stderr)
        return 1
    if not judgeable:
        print(f"\nFAILED: nothing to judge: no build after the first has {MIN_CONTEXT} replays",
              file=sys.stderr)
        return 2
    judged = sum(judgement.per_build[b]["judged"] for b in t.builds[1:])
    if not judged:
        print("\nFAILED: nothing to judge: no (entry, build) pair was judged", file=sys.stderr)
        return 2
    print()
    print(f"OK: {judged} (entry, build) pair(s) judged against their reference windows; "
          f"every evidenced loss is covered or listed with its reason")
    return 0


def _replays(dirs, stats, compare):
    """Stream selected exports, checking the requested build set after discovery."""
    wanted = parse_compare(compare, stats.region)[1] if compare else None
    builds = set()
    for directory in dirs:
        try:
            manifest = load_manifest(directory)
            if wanted:
                build = manifest.get("replay_build")
                if not isinstance(build, str):
                    raise InputError(f"{directory}: manifest has no replay_build")
                # Keep other regions in the same release for load_export to count.
                if release(build) not in wanted:
                    continue
            replay = load_export(directory, stats, manifest, region=stats.region)
        except InputError:
            raise
        except ValueError as exc:
            raise InputError(f"{directory}: {exc}") from exc
        if replay is not None:
            builds.add(replay.build)
            yield replay
    if compare:
        if len(builds) != 2 or {short(b) for b in builds} != set(compare):
            raise InputError("--compare requires one distinct build per requested release")
        print(f"focused comparison {compare[0]} -> {compare[1]}, "
              f"{len(dirs)-stats.exports} other exports excluded")


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--root", type=Path, action="append", default=[],
                    help="directory whose child directories are exports (repeatable)")
    ap.add_argument("--export", type=Path, action="append", default=[],
                    help="one export directory (repeatable)")
    ap.add_argument("--region", choices=REGIONS, default="global",
                    help="judge this build lineage only; exports of another region are "
                         "skipped and reported (default: global)")
    ap.add_argument("--expected", type=Path, default=EXPECTED_JSON,
                    help="the reasoned expected-findings list")
    ap.add_argument("--compare", nargs=2, metavar=("FROM", "TO"),
                    help="compare only these two releases (e.g. 13.10 13.11), checking TO exceptions")
    ap.add_argument("--show", metavar="REGEX",
                    help="print the per-build counts of every entry whose key matches")
    ap.add_argument("--json", type=Path, help="also write the complete result here")
    ap.add_argument("--verbose", action="store_true",
                    help="list weak findings, all drift and every never-declared entry")
    args = ap.parse_args(argv)

    try:
        catalog = load_catalog(Sources.from_repo())
    except EntryParseError as exc:
        print(f"FAILED: {exc}", file=sys.stderr)
        return 1
    try:
        expected = load_expected(args.expected)
    except (OSError, ValueError) as exc:
        print(f"FAILED: expected list: {exc}", file=sys.stderr)
        return 1
    stats = LoadStats(region=args.region)
    try:
        dirs = discover(args.root, args.export, stats)
        if not dirs:
            print("FAILED: no export (a directory holding manifest.json) under "
                  + ", ".join(map(str, args.root + args.export)) if args.root + args.export
                  else "FAILED: name exports with --root or --export", file=sys.stderr)
            return 2
        if args.json:
            refuse_input_path(args.json, [args.expected, Path(__file__), *(
                p for d in dirs for p in export_inputs(d))])
        if args.compare:
            expected = [item for item in expected if item["build"] == args.compare[1]]
        return run(_replays(dirs, stats, args.compare), catalog, expected, stats,
                   args.verbose, args.show, args.json, expected_name=args.expected.name)
    except (InputError, OSError, ValueError) as exc:
        print(f"FAILED: {exc}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
