#!/usr/bin/env python3
"""Check vrfkit's overlay types against the replay's own `compatible_checksum`.

Unreal hashes each replicated property's NAME and C++ TYPE into its
declaration (UE 5.3 `GetRepLayoutCmdCompatibleChecksum`); `StrCrc32` and
`MemCrc32` are zlib's CRC-32, each TCHAR fed as four little-endian bytes:

    crc = StrCrc32(lower(name), parent)       # 0, or the containing struct's
    crc = StrCrc32(lower(cpp_type), crc)      # e.g. "int32", "fvector", "aactor*"
    crc = MemCrc32(<u32 LE static index>, crc)

Every declared identity vrfkit types (resolved as `overlay::resolve_entry`
does, through overlay_mirror) is recomputed from the C++ spellings its
`FieldType` stands for (`CPP_TYPES`): tier 1 under seed 0 and `PARENT_CHAINS`,
tier 2 under the parent seeds a group's own members agree on (`SiblingSeeds`),
which never sees the chains and so cross-checks them. Each lands in one bucket:

    match       vrfkit's type reproduces the declared checksum
    mismatch    it does not, but another spelling (`ALTERNATIVE_TYPES` or an
                object pointer) does under the same seeds
    untestable  nothing reproduces it; never counted as a match

`checksum_table.rs` entries are checked under every name that declares their
checksum. Every counter prints with its zeros, beside the chance
reproductions to expect (trials / 2^32). A mismatch kept on purpose is listed
by its exact shape in `tools/fixtures/checksum_types_expected.json`; an item
whose checksum the input declares but that covers no mismatch is STALE.

Exit status: 0 when every mismatch is listed and no item is STALE; 1 on an
unlisted mismatch, a STALE item, nothing checked, or a chain seed the sibling
tier contradicts; 2 when an input, an overlay table or the expected list
cannot be read whole. Design, limits and corpus figures: docs/CHECKSUM_TYPES.md.

Usage:
    python tools/check_checksum_types.py --export out/probe [--export ...]
    python tools/check_checksum_types.py --corpus DIR [--json report.json] [--expected other.json]
"""
from __future__ import annotations

import argparse
import collections
import json
import re
import sys
from dataclasses import dataclass, field
from pathlib import Path
from typing import NamedTuple

import overlay_mirror
from atomic_io import (atomic_write_text, console, export_inputs, is_dir, is_file, refuse_input_path,
                       strict_json_loads)
import export_scan
from checksum_model import (ALTERNATIVE_TYPES as ALTERNATIVE_TYPES, CLASS_NET_CACHE, CPP_TYPES, Checker,
                            ENUM_CAPABLE as ENUM_CAPABLE, HARDCODED_FNAMES, Hit,
                            MAX_STATIC_INDEX as MAX_STATIC_INDEX, NOT_REPRODUCED as NOT_REPRODUCED,
                            PARENT_CHAINS as PARENT_CHAINS, QUANTIZE_SPELLINGS as QUANTIZE_SPELLINGS,
                            SERIALIZED_INT_SPELLINGS as SERIALIZED_INT_SPELLINGS, Seeds, SiblingSeeds,
                            UNTYPED_VARIANTS, VERDICTS, canonical_type, chain_checksum as chain_checksum,
                            class_candidates, compatible_checksum as compatible_checksum, deviation as deviation,
                            hashable_name, implied_parent as implied_parent, object_spellings, parse_field_type,
                            spec_for, spelling_universe)
from overlay_mirror import CHECKSUM_RS, DECODE_SRC, OVERLAY_RS, REPO, SCOPED_RS, TABLE_RS

DECODE_RS = DECODE_SRC / "decode.rs"
EXPECTED_JSON = REPO / "tools" / "fixtures" / "checksum_types_expected.json"

#: An overlay table, a resolution constant or an input that cannot be read
#: whole (exit 2). overlay_mirror raises it for the tables.
TableError = overlay_mirror.ParseError


def parse_overlay_table(src: str):
    """`({(group, name): type}, {(group, handle): name})` from `table.rs`."""
    return ({(g, n): canonical_type(t) for g, n, t in overlay_mirror.overlay_entries(src)},
            {(g, h): n for g, h, n in overlay_mirror.handle_entries(src)})


def parse_resolution_constants(src: str):
    """`(GROUP_ALIASES, ENGINE_OBJECT_REFS)` from `overlay.rs`."""
    return (dict(overlay_mirror.group_aliases(src)),
            tuple(overlay_mirror.engine_object_refs(src)))


def parse_field_type_variants(src: str) -> tuple:
    """The variant names of `pub enum FieldType` in `decode.rs`."""
    m = re.search(r"pub enum FieldType \{(.*?)\n\}", src, re.S)
    if not m:
        raise TableError("decode.rs: `pub enum FieldType` not found")
    body = re.sub(r"//[^\n]*", "", m.group(1))
    declaration = re.compile(r"\s*([^\W\d]\w*)(?:\s*(?:\{[^{}]*\}|\([^()]*\)))?\s*(?:,|$)")
    names = []
    cursor = 0
    body = body.rstrip()
    while cursor < len(body):
        item = declaration.match(body, cursor)
        if item is None or item[1] in names:
            raise TableError("decode.rs: ambiguous or unsupported FieldType declaration")
        names.append(item[1])
        cursor = item.end()
    variants = tuple(names)
    if not set(UNTYPED_VARIANTS) <= set(variants):
        # An empty or partial read would make "every variant is classified"
        # true of nothing.
        raise TableError(f"decode.rs: read FieldType as {variants!r}, without Raw and Skip")
    return variants


class Resolver(overlay_mirror.Resolver):
    """`overlay::resolve_entry` over the parsed tables, in canonical type
    spellings: `resolve` gives `(FieldType, source)` or `(None, None)`."""

    engine_value = "ObjectNetGuid"

    @classmethod
    def from_repo(cls) -> "Resolver":
        read = lambda path: path.read_text(encoding="utf-8")  # noqa: E731
        entries, handles = parse_overlay_table(read(TABLE_RS))
        aliases, refs = parse_resolution_constants(read(OVERLAY_RS))
        scoped = {(n, g, c): canonical_type(t)
                  for n, g, c, t in overlay_mirror.scoped_entries(read(SCOPED_RS))}
        checksums = {c: canonical_type(t)
                     for c, t in overlay_mirror.checksum_entries(read(CHECKSUM_RS))}
        return cls(entries, handles, scoped, checksums, aliases, refs)


@dataclass
class Identity:
    """One declared `(group, name, handle, checksum)` and where it was seen."""
    group: str
    name: str
    handle: int
    checksum: int
    builds: set = field(default_factory=set)


def export_dirs(corpus: Path | None, exports) -> tuple[list[Path], list[Path]]:
    """`(export directories, skipped generated siblings)`.

    A `--corpus` child counts when it holds `manifest.json` (a declaration
    corpus keeps only that and the checkpoint declaration tables); staging and
    backup siblings an interrupted export leaves are skipped and listed.
    """
    found = [Path(e) for e in exports or ()]
    children, skipped = ([], []) if corpus is None else export_scan.child_exports(corpus, "manifest.json")
    return export_scan.unique_exports(found + children), skipped


def load_declarations(dirs) -> tuple[dict, collections.Counter]:
    """`{(group, name, handle, checksum): Identity}` and per-source counts."""
    ids: dict = {}
    counts = collections.Counter()

    def add(build, group, name, handle, checksum):
        key = (group, name, handle, checksum)
        ident = ids.get(key)
        if ident is None:
            ident = ids[key] = Identity(group, name, handle, checksum)
        ident.builds.add(build)

    for d in dirs:
        build, main_declared = manifest_declarations(d / "manifest.json")
        counts["exports"] += 1
        counts["main declarations"] += len(main_declared)
        for group, name, handle, checksum in main_declared:
            add(build, group, name, handle, checksum)
        groups_pq, fields_pq = d / "checkpoint_export_groups.parquet", d / "checkpoint_export_fields.parquet"
        has_groups = is_file(groups_pq)
        if has_groups != is_file(fields_pq):
            raise TableError(f"{d}: incomplete checkpoint declaration table pair")
        if has_groups:
            counts["exports with checkpoint declarations"] += 1
            declared, orphans, unique = checkpoint_declarations(groups_pq, fields_pq)
            counts["checkpoint declarations"] += declared
            counts["checkpoint declarations without a group"] += orphans
            for group, name, handle, checksum in unique:
                add(build, group, name, handle, checksum)
    return ids, counts


def _require_identities(source, identities) -> None:
    """Refuse any `(group, name, handle, checksum)` not typed as the export
    writes it (two strings, two u32), rather than a traceback on a null name
    or `untestable` for a checksum written as text."""
    for identity in identities:
        group, name, handle, checksum = identity
        if not (isinstance(group, str) and group and isinstance(name, str) and name
                and export_scan.is_u32(handle) and export_scan.is_u32(checksum)):
            raise TableError(f"{source}: declaration {identity!r} is not (path, name, u32 "
                             f"handle, u32 checksum)")


def manifest_declarations(path: Path) -> tuple[str, list]:
    """`(build, [(group, name, handle, checksum), ...])` from one manifest.json.
    A manifest not shaped as manifest.rs writes it raises TableError (exit 2),
    not a traceback with a mismatch's exit code."""
    try:
        manifest = strict_json_loads(path.read_text(encoding="utf-8"))
        if not isinstance(manifest, dict):
            raise ValueError("manifest must contain a JSON object")
        build = manifest.get("replay_build", "?")  # Absent in the checksum fixture.
        if not isinstance(build, str) or not build:
            raise ValueError("invalid replay_build")
        build = build.removeprefix("++Ares-Core+release-")
        declared = [(group, f["name"], f["handle"], f["compatible_checksum"])
                    for group, fields in export_scan.declaration_groups(manifest)
                    for f in fields]
    except (OSError, ValueError, KeyError) as exc:
        raise TableError(f"{path}: {type(exc).__name__}: {exc}") from exc
    _require_identities(path, declared)
    return build, declared


def checkpoint_declarations(groups_pq: Path, fields_pq: Path):
    """`(declarations, declarations without a group, unique identities)`,
    joined and de-duplicated in Arrow: every checkpoint re-declares the schema.
    """
    import pyarrow as pa
    import pyarrow.compute as pc

    keys = export_scan.CHECKPOINT_KEYS
    try:
        groups, fields = export_scan.read_checkpoint_declarations(groups_pq, fields_pq)
    except (pa.ArrowException, OSError, ValueError) as exc:
        raise TableError(f"{groups_pq.parent}: checkpoint declarations cannot be read: "
                         f"{exc}") from exc
    for source, table in ((groups_pq, groups), (fields_pq, fields)):
        nulls = [key for key in keys if table.column(key).null_count]
        if nulls:
            raise TableError(f"{source}: null checkpoint declaration key(s) {', '.join(nulls)}; "
                             f"the export schema writes them as non-null u32")
    try:
        joined, _ = export_scan.join_checkpoint_declarations(groups, fields)
        orphans = joined["group_path"].null_count
        if orphans:
            joined = joined.filter(pc.is_valid(joined["group_path"]))
        keys = ["group_path", "rendered_name", "handle", "compatible_checksum"]
        unique = joined.group_by(keys, use_threads=False).aggregate([])
    except (pa.ArrowException, ValueError) as exc:
        raise TableError(f"{groups_pq}: {exc}") from exc
    return fields.num_rows, orphans, list(zip(*(unique[k].to_pylist() for k in keys)))


SEED_SOURCES = ("top level", "parent chain", "sibling seed")
DISAGREE = "DISAGREE: a sibling seed other than the chain's"
CHAIN_CROSS_CHECK = (
    "re-derived",
    "not re-derived: fewer than two hashable members",
    "not re-derived: fewer than two members agree",
    "not re-derived: agreement refused as ambiguous",
    DISAGREE,
)


@dataclass
class Report:
    identities: int = 0
    #: `(group, name, checksum)` that resolve to more than one FieldType,
    #: depending on the handle it was declared at (the handle fallback).
    handle_dependent: int = 0
    by_verdict: collections.Counter = field(default_factory=collections.Counter)
    by_reason: collections.Counter = field(default_factory=collections.Counter)
    match_rules: collections.Counter = field(default_factory=collections.Counter)
    not_checked: collections.Counter = field(default_factory=collections.Counter)
    by_build: dict = field(default_factory=lambda: collections.defaultdict(collections.Counter))
    by_source: collections.Counter = field(default_factory=collections.Counter)
    by_seed_source: collections.Counter = field(default_factory=collections.Counter)
    chain_hits: collections.Counter = field(default_factory=collections.Counter)
    #: Groups the sibling tier examined, and each group's established seeds.
    sibling_groups: int = 0
    sibling_seeds: dict = field(default_factory=dict)
    #: Parent-chain seeds in use in a group, against the seeds the sibling
    #: tier recovered for the same group without ever seeing the chains.
    chain_rederived: collections.Counter = field(default_factory=collections.Counter)
    mismatches: list = field(default_factory=list)
    rows: list = field(default_factory=list)


def match_rule(field_type: str, hit: Hit) -> str:
    variant = parse_field_type(field_type)[0]
    if variant == "Bool" and hit.cpp_type == "uint8":
        return "Bool as uint8 (bitfield bool or byte; the width decides)"
    if variant == "ObjectNetGuid":
        return "ObjectNetGuid with its class" if hit.cpp_type != "UClass*" else "ObjectNetGuid as UClass*"
    if hit.static_index:
        return "static-array element (index > 0)"
    return "exact spelling"


def seed_source(label):
    """`top level`, `parent chain` or `sibling seed` for a seed label."""
    if label is None:
        return None
    if label == "top level":
        return "top level"
    return "sibling seed" if label.startswith("sibling seed") else "parent chain"


def _row(ident, field_type, source, verdict):
    return {"group": ident.group, "name": ident.name, "checksum": ident.checksum,
            "handle": ident.handle, "field_type": field_type, "source": source,
            "verdict": verdict.verdict, "detail": verdict.detail,
            "seed": verdict.hit.seed if verdict.hit else None,
            "static_index": verdict.hit.static_index if verdict.hit else None,
            "builds": set(ident.builds)}


def sibling_members(rows):
    """`(hashed name, checksum, spellings)` a group offers `SiblingSeeds`:
    vrfkit's own non-object spellings of every typed member it can hash."""
    members = collections.defaultdict(set)
    for row in rows:
        hashed, early = hashable_name(row["name"], row["checksum"])
        spellings = spec_for(row["field_type"]).expected
        if early is None and spellings:
            members[(hashed, row["checksum"])].update(spellings)
    return [(name, checksum, tuple(sorted(spellings)))
            for (name, checksum), spellings in sorted(members.items())]


def apply_sibling_seeds(report: Report, checker: Checker, siblings) -> None:
    """Tier 2: recover parent seeds from each group's own members, re-test
    what the known seeds left untestable, and set the result beside the
    parent chains. It runs on every typed member, chain-decided ones
    included, so its seeds owe nothing to `PARENT_CHAINS`: re-deriving a
    chain's seed is evidence for the chain.
    """
    by_group = collections.defaultdict(list)
    for row in report.rows:
        by_group[row["group"]].append(row)
    chain_value = dict(checker.seeds.named)
    for group, rows in sorted(by_group.items()):
        members = sibling_members(rows)
        facts = collections.defaultdict(set)  # chain seed -> (name, checksum) it decided
        for row in rows:
            if seed_source(row["seed"]) == "parent chain":
                hashed = HARDCODED_FNAMES.get(row["name"], row["name"])
                facts[chain_value[row["seed"]]].add((hashed, row["checksum"]))
        if len({name for name, _, _ in members}) < 2:
            report.chain_rederived["not re-derived: fewer than two hashable members"] += len(facts)
            continue
        report.sibling_groups += 1
        found = siblings.establish(members)
        established = found.established
        for seed, names in facts.items():
            # A sibling seed that one of the chain's own members implies, other
            # than the chain's: the two tiers disagree about that member.
            if any(other != seed and found.implied_by[other] & names
                   for other in established):
                report.chain_rederived[DISAGREE] += 1
            elif seed in established:
                report.chain_rederived["re-derived"] += 1
            elif seed in found.refused:
                report.chain_rederived["not re-derived: agreement refused as ambiguous"] += 1
            else:
                report.chain_rederived["not re-derived: fewer than two members agree"] += 1
        if not established:
            continue
        seeds = [(f"sibling seed {seed} ({a}:{ta} + {b}:{tb})", seed)
                 for seed, (a, ta, b, tb) in sorted(established.items())]
        report.sibling_seeds[group] = seeds
        for row in rows:
            if row["verdict"] != "untestable":
                continue
            verdict = checker.reclassify(row["field_type"], row["name"], row["checksum"], seeds)
            if verdict.verdict != "untestable":
                row.update(verdict=verdict.verdict, detail=verdict.detail, seed=verdict.hit.seed,
                           static_index=verdict.hit.static_index)


def check_identities(ids: dict, resolver: Resolver, checker: Checker, siblings=None) -> Report:
    """Resolve and classify every declared identity: tier 1 under the known
    seeds, then -- given `siblings` -- tier 2 under each group's own."""
    report = Report()
    seen: dict = {}
    for key in sorted(ids):
        ident = ids[key]
        if ident.group.endswith(CLASS_NET_CACHE):
            # A ClassNetCache group declares functions, not properties: the
            # overlay never types one of its fields, and its checksum is a
            # different hash.
            report.not_checked["function slots (ClassNetCache groups)"] += 1
            continue
        field_type, source = resolver.resolve(ident.group, ident.name, ident.handle, ident.checksum)
        if field_type is None:
            report.not_checked["not typed by vrfkit (no resolution)"] += 1
            continue
        field_type = canonical_type(field_type)
        variant = parse_field_type(field_type)[0]
        if variant in UNTYPED_VARIANTS:
            report.not_checked[f"not typed by vrfkit ({variant})"] += 1
            continue
        identity = (ident.group, ident.name, ident.checksum, field_type)
        if identity in seen:
            seen[identity]["builds"] |= ident.builds
            continue
        row = seen[identity] = _row(ident, field_type, source,
                                    checker.classify(field_type, ident.name, ident.checksum))
        report.rows.append(row)
    if siblings is not None:
        apply_sibling_seeds(report, checker, siblings)
    types_of = collections.defaultdict(set)
    for row in report.rows:
        types_of[(row["group"], row["name"], row["checksum"])].add(row["field_type"])
    report.handle_dependent = sum(1 for types in types_of.values() if len(types) > 1)
    for row in report.rows:
        report.identities += 1
        report.by_verdict[row["verdict"]] += 1
        report.by_source[(row["source"], row["verdict"])] += 1
        for build in row["builds"]:
            report.by_build[build][row["verdict"]] += 1
        if row["verdict"] == "untestable":
            report.by_reason[row["detail"]] += 1
        else:
            report.by_seed_source[(seed_source(row["seed"]), row["verdict"])] += 1
        if row["verdict"] == "match":
            hit = Hit(row["detail"], row["seed"], row["static_index"])
            report.match_rules[match_rule(row["field_type"], hit)] += 1
        if seed_source(row["seed"]) == "parent chain":
            report.chain_hits[row["seed"]] += 1
        if row["verdict"] == "mismatch":
            report.mismatches.append(row)
    return report


def check_checksum_table(ids: dict, resolver: Resolver, checker: Checker, sibling_seeds=None):
    """`(counts, mismatch rows)` for every `checksum_table.rs` entry, each
    recomputed under every name that declares its checksum in the input (known
    seeds, then the carrying groups' sibling seeds). A mismatch if any carrier
    reproduces a different spelling, a match if any reproduces the entry's
    own, else untestable; entries nothing declares are counted apart.
    """
    carriers = collections.defaultdict(lambda: collections.defaultdict(set))
    for ident in ids.values():
        if not ident.group.endswith(CLASS_NET_CACHE):
            carriers[ident.checksum][ident.name].add(ident.group)
    sibling_seeds = sibling_seeds or {}
    counts = collections.Counter()
    bad = []
    for checksum, field_type in sorted(resolver.checksums.items()):
        names = carriers.get(checksum, {})
        if not names:
            counts["no carrier in the input"] += 1
            continue
        if len(names) > 1:
            counts["of which carried by more than one name"] += 1
        verdicts = []
        for name, groups in sorted(names.items()):
            verdict = checker.classify(field_type, name, checksum)
            seeds = [s for g in sorted(groups) for s in sibling_seeds.get(g, ())]
            if verdict.verdict == "untestable" and seeds:
                verdict = checker.reclassify(field_type, name, checksum, seeds)
            verdicts.append((name, verdict))
        kinds = {v.verdict for _, v in verdicts}
        verdict = "mismatch" if "mismatch" in kinds else "match" if "match" in kinds else "untestable"
        counts[verdict] += 1
        if verdict == "mismatch":
            bad.extend((checksum, field_type, n, v.detail, v.hit.seed) for n, v in verdicts
                       if v.verdict == "mismatch")
    return counts, bad


#: What an item keys on, in `ExpectedItem.shape` order, then why and what
#: showed it. An item with any other key set is refused.
EXPECTED_SHAPE = ("checksum", "name", "parent", "vrfkit_type", "declared_type")
EXPECTED_KEYS = frozenset(EXPECTED_SHAPE + ("reason", "evidence"))
#: Every state an item can end a run in, each printed with its count.
EXPECTED_STATES = {
    "matched": "covers at least one mismatch of exactly its shape",
    "STALE": "the input declares the checksum, and no mismatch has the listed shape",
    "not applicable": "the input does not declare the checksum",
}


class ExpectedListError(Exception):
    """The expected-mismatch list cannot be read whole."""


class ExpectedItem(NamedTuple):
    """One listed mismatch shape, with its reason and evidence."""
    checksum: int
    name: str
    parent: str
    vrfkit_type: str
    declared_type: str
    reason: str
    evidence: str

    @property
    def shape(self) -> tuple:
        return (self.checksum, self.name, self.parent, self.vrfkit_type, self.declared_type)

    def describe(self) -> str:
        return (f"{self.checksum} {self.name}: vrfkit {self.vrfkit_type}, the checksum "
                f"reproduces {self.declared_type} under {self.parent}")


def load_expected(path: Path, parents) -> list:
    """The reasoned expected mismatches, as `ExpectedItem`s. `parents` are the
    labels an item may name (`top level` and the `PARENT_CHAINS` labels).
    Anything malformed refuses the whole list: a dropped item would fail its
    mismatch with no word why, and a mistyped one would read STALE forever.
    """
    raw_items = overlay_mirror.expected_records(path, EXPECTED_KEYS, error=ExpectedListError)
    items, seen = [], set()
    for i, raw in enumerate(raw_items):
        where = f"{path}: item {i}"
        checksum = raw["checksum"]
        if type(checksum) is not int or not 0 < checksum < 2 ** 32:
            raise ExpectedListError(f"{where}: checksum must be an integer in 1..2^32-1")
        if raw["parent"] not in parents:
            raise ExpectedListError(
                f"{where}: parent {raw['parent']!r} is neither `top level` nor a PARENT_CHAINS "
                f"label (a mismatch a sibling seed decided needs its chain named first)")
        try:
            vrfkit_type = canonical_type(raw["vrfkit_type"])
        except ValueError as exc:
            raise ExpectedListError(f"{where}: {exc}") from exc
        if parse_field_type(vrfkit_type)[0] not in CPP_TYPES:
            raise ExpectedListError(f"{where}: vrfkit_type {vrfkit_type!r} is not a FieldType "
                                    f"this tool checks")
        item = ExpectedItem(checksum, raw["name"], raw["parent"], vrfkit_type,
                            raw["declared_type"], raw["reason"], raw["evidence"])
        if item.shape in seen:
            raise ExpectedListError(f"{where} repeats the shape {item.shape}")
        seen.add(item.shape)
        items.append(item)
    return items


class ItemResult(NamedTuple):
    """What one run made of one item."""
    item: ExpectedItem
    state: str                   # a key of EXPECTED_STATES
    identities: list             # the mismatch rows it covers
    carriers: list               # the checksum_table.rs carriers it covers
    why: str                     # for STALE: what the input has at that checksum


@dataclass
class ExpectedOutcome:
    """The mismatches sorted into expected and unexpected, and every item's state."""
    results: list = field(default_factory=list)
    expected_rows: list = field(default_factory=list)
    unexpected_rows: list = field(default_factory=list)
    expected_carriers: list = field(default_factory=list)
    unexpected_carriers: list = field(default_factory=list)

    def count(self, state: str) -> int:
        return sum(1 for r in self.results if r.state == state)

    @classmethod
    def unlisted(cls, report, table_bad) -> "ExpectedOutcome":
        """No list applied: every mismatch is unexpected."""
        return cls(unexpected_rows=list(report.mismatches),
                   unexpected_carriers=list(table_bad))


def row_shape(row) -> tuple:
    """A mismatch row's shape, in `ExpectedItem.shape` order."""
    return (row["checksum"], row["name"], row["seed"], row["field_type"], row["detail"])


def carrier_shape(carrier) -> tuple:
    """A `checksum_table.rs` carrier's shape, in `ExpectedItem.shape` order."""
    checksum, field_type, name, spelling, seed = carrier
    return (checksum, name, seed, field_type, spelling)


def _stale_why(item, rows) -> str:
    same = collections.Counter(
        f"{r['verdict']} as {r['field_type']}"
        + (f" (reproduces {r['detail']} under {r['seed']})" if r["verdict"] == "mismatch" else "")
        for r in rows if r["checksum"] == item.checksum)
    if not same:
        return "vrfkit types none of its declarations"
    return "its typed identities: " + "; ".join(f"{n} {what}" for what, n in sorted(same.items()))


def apply_expected(items, rows, mismatches, table_bad, declared_checksums) -> ExpectedOutcome:
    """Sort the mismatches by the list, and give every item its state.

    A mismatch is expected only when an item names its whole shape. An item
    applies where `declared_checksums` -- every checksum the input declares
    outside ClassNetCache groups -- holds its checksum; applying and covering
    nothing is STALE. `rows` (every typed identity) only explain a STALE item.
    """
    by_shape = {item.shape: ([], []) for item in items}
    outcome = ExpectedOutcome()
    for row in mismatches:
        covered = by_shape.get(row_shape(row))
        (outcome.unexpected_rows if covered is None else outcome.expected_rows).append(row)
        if covered is not None:
            covered[0].append(row)
    for carrier in table_bad:
        covered = by_shape.get(carrier_shape(carrier))
        (outcome.unexpected_carriers if covered is None else outcome.expected_carriers).append(carrier)
        if covered is not None:
            covered[1].append(carrier)
    for item in items:
        identities, carriers = by_shape[item.shape]
        if identities or carriers:
            state, why = "matched", ""
        elif item.checksum in declared_checksums:
            state, why = "STALE", _stale_why(item, rows)
        else:
            state, why = "not applicable", ""
        outcome.results.append(ItemResult(item, state, identities, carriers, why))
    return outcome


def declared_checksums(ids: dict) -> set:
    """Every checksum the input declares outside ClassNetCache groups."""
    return {ident.checksum for ident in ids.values() if not ident.group.endswith(CLASS_NET_CACHE)}


def print_report(report: Report, table_counts, table_bad, checker: Checker, declared_counts,
                 skipped, n_ids, siblings=None, outcome=None, expected_path=EXPECTED_JSON) -> None:
    """Every counter, zeros included. Without an `outcome` (no list applied)
    every mismatch is unexpected."""
    if outcome is None:
        outcome = ExpectedOutcome.unlisted(report, table_bad)
    p = console
    p(f"inputs: {declared_counts['exports']} export(s), {declared_counts['main declarations']} main "
      f"declarations, {declared_counts['checkpoint declarations']} checkpoint declarations "
      f"({declared_counts['exports with checkpoint declarations']} exports carry them, "
      f"{declared_counts['checkpoint declarations without a group']} without a group), "
      f"{len(skipped)} generated sibling dir(s) skipped")
    p(f"declared identities (group, name, handle, checksum): {n_ids}")
    _print_verdicts(report)
    _print_seeds(report, checker, siblings)
    partition = ("match", "mismatch", "untestable", "no carrier in the input")
    p(f"\nchecksum_table.rs: {sum(table_counts[k] for k in partition)} checksums")
    for key in partition + ("of which carried by more than one name",):
        p(f"  {table_counts[key]:>7}  {key}")
    p(f"\nchecksum trials: {checker.trials}; expected chance reproductions "
      f"{checker.trials / 2 ** 32:.4f} (trials / 2^32)")
    _print_mismatches(report, table_bad, outcome, expected_path)


def _print_verdicts(report):
    p = console
    p("not checked:")
    for reason in ("function slots (ClassNetCache groups)", "not typed by vrfkit (no resolution)",
                   "not typed by vrfkit (Raw)", "not typed by vrfkit (Skip)"):
        p(f"  {report.not_checked[reason]:>7}  {reason}")
    p(f"\ntyped identities (group, name, checksum, FieldType): {report.identities}")
    for verdict in VERDICTS:
        p(f"  {report.by_verdict[verdict]:>7}  {verdict}")
    p(f"  {report.handle_dependent:>7}  (group, name, checksum) typed differently at different "
      f"handles, each counted once per type")
    p("match / mismatch, by the seed that decided it:")
    for source in SEED_SOURCES:
        p(f"  {report.by_seed_source[(source, 'match')]:>7} / "
          f"{report.by_seed_source[(source, 'mismatch')]:<5} {source}")
    p("match, by rule:")
    for rule in ("exact spelling", "Bool as uint8 (bitfield bool or byte; the width decides)",
                 "ObjectNetGuid with its class", "ObjectNetGuid as UClass*",
                 "static-array element (index > 0)"):
        p(f"  {report.match_rules[rule]:>7}  {rule}")
    p("untestable, by reason:")
    reasons = sorted(set(report.by_reason) | {spec.unreproduced for spec in CPP_TYPES.values()},
                     key=lambda r: (-report.by_reason[r], r))
    for reason in reasons:
        p(f"  {report.by_reason[reason]:>7}  {reason}")
    p("by resolution source (match / mismatch / untestable):")
    for source in sorted({s for s, _ in report.by_source} | set(overlay_mirror.RESOLUTION_STEPS)):
        cells = " / ".join(str(report.by_source[(source, v)]) for v in VERDICTS)
        p(f"  {cells:>17}  {source}")
    p("by build (identities declared in that build; match / mismatch / untestable):")
    for build in sorted(report.by_build):
        cells = " / ".join(str(report.by_build[build][v]) for v in VERDICTS)
        p(f"  {build:>6}  {cells}")


def _print_seeds(report, checker, siblings):
    p = console
    p("parent chains (typed identities whose verdict came from that seed):")
    for label, _ in checker.seeds.named[1:]:
        p(f"  {report.chain_hits[label]:>7}  {label}")
    if siblings is not None:
        stats = siblings.stats
        p("sibling seeds (a parent checksum two differently named members imply):")
        p(f"  {report.sibling_groups:>7}  groups with two or more hashable members")
        for key in ("candidate agreements", "established", "refused",
                    "refused: same name length, same spelling",
                    "refused: an alternative pair deviates identically"):
            p(f"  {stats[key]:>7}  {key}")
        p(f"  {siblings.comparisons / 2 ** 32:>7.4f}  expected chance agreements "
          f"({siblings.comparisons} implied-parent comparisons / 2^32)")
        p("parent-chain seeds in use, one per group, against the sibling tier's (which never "
          "sees the chains):")
        p(f"  {sum(report.chain_rederived.values()):>7}  in use")
        for key in CHAIN_CROSS_CHECK:
            p(f"  {report.chain_rederived[key]:>7}  {key}")


def _print_mismatches(report, table_bad, outcome, expected_path):
    p = console
    p(f"\nmismatches: {len(report.mismatches)} identities, {len(table_bad)} checksum_table.rs carriers")
    p(f"  {len(outcome.unexpected_rows):>7} / {len(outcome.unexpected_carriers):<5} unexpected "
      f"(identities / carriers): no item lists the shape, so each fails the run")
    p(f"  {len(outcome.expected_rows):>7} / {len(outcome.expected_carriers):<5} expected "
      f"(identities / carriers): an item of {expected_path.name} lists the exact shape")
    for row in outcome.unexpected_rows:
        p(f"  MISMATCH {_row_line(row)}")
    for carrier in outcome.unexpected_carriers:
        p(f"  MISMATCH {_carrier_line(carrier)}")
    p(f"\nexpected mismatches ({_display(expected_path)}): {len(outcome.results)} item(s)")
    for state, meaning in EXPECTED_STATES.items():
        p(f"  {outcome.count(state):>7}  {state}: {meaning}")
    for result in outcome.results:
        item = result.item
        p(f"  {result.state:<14} {item.describe()} -- {len(result.identities)} identities, "
          f"{len(result.carriers)} checksum_table.rs carriers")
        if result.state == "STALE":
            p(f"  {'':<14} the input declares {item.checksum}; {result.why}")
        p(f"  {'':<14} reason: {item.reason}")
        for row in result.identities:
            p(f"    EXPECTED {_row_line(row)}")
        for carrier in result.carriers:
            p(f"    EXPECTED {_carrier_line(carrier)}")


def _display(path: Path) -> str:
    """`path` relative to the repository when it lies inside it."""
    try:
        return Path(path).resolve().relative_to(REPO).as_posix()
    except ValueError:
        return str(path)


def _row_line(row) -> str:
    return (f"{row['group']} | {row['name']} | {row['checksum']}: vrfkit {row['field_type']} "
            f"({row['source']}), checksum reproduces {row['detail']} under {row['seed']}; "
            f"builds {','.join(sorted(row['builds']))}")


def _carrier_line(carrier) -> str:
    checksum, field_type, name, spelling, seed = carrier
    return (f"checksum_table.rs {checksum} -> {field_type}: carrier {name} reproduces "
            f"{spelling} under {seed}")


def exit_status(report: Report, table_bad, outcome=None,
                expected_name=EXPECTED_JSON.name) -> tuple[int, str]:
    """`(exit code, closing line)`: 1 for nothing checked, a tier disagreement,
    an unlisted mismatch or a STALE item, else 0; without an `outcome` (no
    list applied) every mismatch is unexpected."""
    if outcome is None:
        outcome = ExpectedOutcome.unlisted(report, table_bad)
    if report.identities == 0:
        return 1, ("\nFAILED: nothing checked -- no declared identity is typed by vrfkit, so "
                   "this input is empty or not an export")
    disagreements = report.chain_rederived[DISAGREE]
    if disagreements:
        return 1, (f"\nFAILED: {disagreements} parent-chain seed(s) disagree with the seed the "
                   f"group's own members imply. One of the two tiers is wrong about those "
                   f"members, and no verdict resting on either can be trusted until it is found.")
    problems = []
    rows, carriers = outcome.unexpected_rows, outcome.unexpected_carriers
    if rows or carriers:
        problems.append(f"{len(rows)} typed identit{'y' if len(rows) == 1 else 'ies'} and "
                        f"{len(carriers)} checksum_table.rs carrier(s) hash as a different C++ "
                        f"type than vrfkit decodes, and no item of {expected_name} lists that "
                        f"shape. Each MISMATCH line above names the spelling that reproduces "
                        f"the replay's own checksum.")
    stale = outcome.count("STALE")
    if stale:
        problems.append(f"{stale} item(s) of {expected_name} are STALE: the input declares "
                        f"the checksum, and no mismatch has the listed shape any more. Correct "
                        f"or remove each STALE item above.")
    if problems:
        return 1, "\n" + "\n".join(f"FAILED: {problem}" for problem in problems)
    return 0, (f"\nOK: {report.by_verdict['match']} typed identities reproduce their checksum; "
               f"{len(outcome.expected_rows)} identities and {len(outcome.expected_carriers)} "
               f"checksum_table.rs carriers reproduce a different type exactly as an item of "
               f"{expected_name} lists it ({outcome.count('matched')} item(s) matched, "
               f"{outcome.count('not applicable')} not applicable), and no other does; "
               f"{report.by_verdict['untestable']} are untestable and say nothing either way.")


def _resolver():
    resolver = Resolver.from_repo()
    variants = set(parse_field_type_variants(DECODE_RS.read_text(encoding="utf-8")))
    unknown = sorted(variants - set(CPP_TYPES) - set(UNTYPED_VARIANTS))
    if unknown:
        raise TableError(f"FieldType variant(s) {unknown} are not classified in CPP_TYPES; "
                         "add their C++ spelling (or an untestable reason) first")
    tabled = {parse_field_type(t)[0] for table in (resolver.entries, resolver.scoped, resolver.checksums)
              for t in table.values()}
    stray = sorted(tabled - variants)
    if stray:
        raise TableError(f"the tables use FieldType variant(s) {stray} that decode.rs does not declare")
    return resolver


def _document(report, table_bad, outcome, tested, orphans):
    listed = {id(row) for row in outcome.expected_rows}
    rows = [{**r, "builds": sorted(r["builds"]), "expected": id(r) in listed}
            for r in report.rows]
    listed = {id(carrier) for carrier in outcome.expected_carriers}
    carriers = []
    for carrier in table_bad:
        checksum, field_type, name, spelling, seed = carrier
        carriers.append({"checksum": checksum, "field_type": field_type, "name": name,
                         "reproduces": spelling, "seed": seed,
                         "expected": id(carrier) in listed})
    items = [{**r.item._asdict(), "state": r.state, "identities": len(r.identities),
              "carriers": len(r.carriers), "why": r.why} for r in outcome.results]
    return {"identities": rows, "checksum_table_mismatches": carriers,
            "expected_items": items, "tested_identities": tested, "orphan_checkpoint_fields": orphans}


def _inputs(args):
    if args.corpus is not None and not is_dir(args.corpus):
        raise ValueError(f"--corpus {args.corpus} is not a directory")
    dirs, skipped = export_dirs(args.corpus, args.export)
    unfinished = export_scan.unfinished_exports(args.corpus) if args.corpus is not None else []
    if args.json:
        refuse_input_path(args.json, [args.expected, Path(__file__), TABLE_RS, SCOPED_RS,
                                     CHECKSUM_RS, OVERLAY_RS, DECODE_RS,
                                     *(p for d in dirs for p in export_inputs(d))])
    if not dirs:
        raise ValueError("no export to read (give --export or --corpus)")
    for directory in dirs:
        if not is_file(directory / "manifest.json"):
            raise ValueError(f"no manifest.json in {directory}")
    return dirs, skipped, unfinished


def _arguments(argv):
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n", 1)[0],
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--export", type=Path, action="append", default=[],
                    help="directory written by `vrfkit export` (repeatable)")
    ap.add_argument("--corpus", type=Path,
                    help="directory whose children are exports (manifest.json each)")
    ap.add_argument("--json", type=Path, help="also write every classified identity here")
    ap.add_argument("--expected", type=Path, default=EXPECTED_JSON,
                    help="the reasoned expected-mismatch list (default: %(default)s)")
    ap.add_argument("--require-complete", action="store_true",
                    help="fail for orphan checkpoint fields or no testable identities")
    return ap.parse_args(argv)


def _report(args, ids, resolver, seeds, expected, declared_counts, skipped, unfinished):
    checker = Checker(seeds, object_spellings(class_candidates({i.group for i in ids.values()})))
    siblings = SiblingSeeds(spelling_universe(checker.objects))
    report = check_identities(ids, resolver, checker, siblings)
    table_counts, table_bad = check_checksum_table(ids, resolver, checker, report.sibling_seeds)
    outcome = apply_expected(expected, report.rows, report.mismatches, table_bad,
                             declared_checksums(ids))
    print_report(report, table_counts, table_bad, checker, declared_counts, skipped, len(ids),
                 siblings, outcome, args.expected)
    print(f"unfinished (tables without manifest.json): {len(unfinished)}")
    for directory in unfinished:
        console(f"  {directory}")

    orphans = declared_counts["checkpoint declarations without a group"]
    tested = report.by_verdict["match"] + len(report.mismatches)
    if args.json is not None:
        document = _document(report, table_bad, outcome, tested, orphans)
        atomic_write_text(args.json, json.dumps(document, indent=1))

    code, message = exit_status(report, table_bad, outcome, args.expected.name)
    if args.require_complete and (orphans or not tested):
        print(f"FAILED: {orphans} orphan checkpoint fields, {tested} testable identities", file=sys.stderr)
        return 1
    console(message, file=sys.stderr if code else sys.stdout)
    return code


def main(argv=None) -> int:
    args = _arguments(argv)
    try:
        dirs, skipped, unfinished = _inputs(args)
        resolver = _resolver()
        seeds = Seeds()
        expected = load_expected(args.expected, {label for label, _ in seeds.named})
        ids, declared_counts = load_declarations(dirs)
        return _report(args, ids, resolver, seeds, expected, declared_counts, skipped, unfinished)
    except ExpectedListError as exc:
        console(f"FAILED: expected list: {exc}", file=sys.stderr)
        return 2
    except (OSError, ValueError) as exc:
        console(f"FAILED: {exc}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
