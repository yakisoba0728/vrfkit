"""Compare measured overlay types with property declarations in independent export scopes."""
from __future__ import annotations

from collections import Counter, defaultdict
from dataclasses import dataclass, field
from pathlib import Path
from typing import NamedTuple

from ..wire import InputError, is_u32
from . import _catalog, export_scan
from ._io import check_path, read_document
from .declaration_types import (
    ALTERNATIVE_TYPES, CLASS_NET_CACHE, CPP_TYPES, ENUM_CAPABLE, HARDCODED_FNAMES, MAX_STATIC_INDEX,
    NOT_REPRODUCED, PARENT_CHAINS, QUANTIZE_SPELLINGS, SERIALIZED_INT_SPELLINGS, UNTYPED_VARIANTS, VERDICTS,
    Checker, EnumSignature, Hit, Seeds, SiblingSeeds, canonical_type, class_candidates, deviation, hashable_name,
    object_spellings, parse_field_type, spec_for, spelling_universe,
)
from .property_ids import (
    chain_checksum, compatible_checksum, compatible_enum_checksum, implied_parent, repeated_array_element,
)
from .replication_schema import declaration_groups, declaration_members

TableError = InputError
DISAGREE = "DISAGREE: a sibling seed other than the chain's"
SEED_SOURCES = ("top level", "parent chain", "sibling seed")
CHAIN_CROSS_CHECK = ("re-derived", "not re-derived: fewer than two hashable members",
                     "not re-derived: fewer than two members agree", "not re-derived: agreement refused as ambiguous",
                     DISAGREE)


@dataclass(frozen=True, slots=True)
class Resolver:
    entries: dict
    handles: dict
    scoped: dict
    checksums: dict
    aliases: dict
    engine_refs: tuple
    engine_value = "ObjectNetGuid"

    @classmethod
    def from_repo(cls):
        """Read only packaged contract data, including installed-wheel operation."""
        catalog = _catalog.load()
        for label in catalog.types:
            variant, _ = parse_field_type(label)
            if variant not in UNTYPED_VARIANTS and variant not in CPP_TYPES:
                raise TableError("unclassified overlay field type")
        return cls(*catalog.overlay)

    def in_group(self, group, name, handle):
        if name is not None:
            for label, source in ((name, "name"), ("b" + name, "b-prefix")):
                if (group, label) in self.entries:
                    return self.entries[group, label], source
        bound = self.handles.get((group, handle)) if handle is not None else None
        if (bound and (group, bound) in self.entries
                and (name is None or name == bound or name.isascii() and name.isdigit())):
            return self.entries[group, bound], "handle"
        return None, None

    def resolve(self, group, name, handle, checksum):
        for source, key in (("", group), ("alias ", self.aliases.get(group))):
            if key is not None:
                result, rule = self.in_group(key, name, handle)
                if result is not None:
                    return result, source + rule
        if name is not None:
            if checksum is not None and (name, group, checksum) in self.scoped:
                return self.scoped[name, group, checksum], "scoped"
            if name in self.engine_refs:
                return self.engine_value, "engine reference"
            if checksum is not None and checksum in self.checksums:
                return self.checksums[checksum], "checksum table"
        return None, None


@dataclass(slots=True)
class Identity:
    group: str
    name: str
    handle: int
    checksum: int
    builds: set[str] = field(default_factory=set)


def export_dirs(corpus, exports):
    extra, ignored = ([], []) if corpus is None else export_scan.child_exports(Path(corpus), "manifest.json")
    return export_scan.unique_exports([*(exports or ()), *extra]), ignored


def manifest_declarations(path):
    document = read_document(Path(path))
    build = document.get("replay_build", "?")
    if not isinstance(build, str) or not build:
        raise TableError("invalid replay build")
    result = []
    for group, columns in declaration_groups(document):
        for handle, name, checksum in declaration_members(columns):
            if not name:
                raise TableError("empty property declaration")
            result.append((group, name, handle, checksum))
    return build.removeprefix(export_scan.RELEASE_PREFIX), result


def checkpoint_declarations(groups_pq, fields_pq):
    import pyarrow.compute as pc

    groups, members = export_scan.read_checkpoint_declarations(groups_pq, fields_pq)
    if any(table[key].null_count for table in (groups, members) for key in export_scan.CHECKPOINT_KEYS):
        raise TableError("missing checkpoint join key")
    joined, _ = export_scan.join_checkpoint_declarations(groups, members)
    orphans = joined["group_path"].null_count
    if orphans:
        joined = joined.filter(pc.is_valid(joined["group_path"]))
    selected = ["group_path", "rendered_name", "handle", "compatible_checksum"]
    identities = joined.group_by(selected, use_threads=False).aggregate([])
    return len(members), orphans, list(zip(*(identities[key].to_pylist() for key in selected), strict=True))


def load_declarations(dirs):
    identities, totals = {}, Counter()

    def accept(rows):
        for key in rows:
            if key not in identities:
                identities[key] = Identity(*key)
            identities[key].builds.add(build)

    for root in dirs:
        base = check_path(Path(root))
        build, main = manifest_declarations(base / "manifest.json")
        totals.update({"exports": 1, "main declarations": len(main)})
        accept(main)
        pair = export_scan.checkpoint_pair(base, TableError("incomplete checkpoint declarations"))
        if pair is not None:
            count, orphans, saved = checkpoint_declarations(*pair)
            totals.update({"exports with checkpoint declarations": 1, "checkpoint declarations": count,
                           "checkpoint declarations without a group": orphans})
            accept(saved)
    return identities, totals


@dataclass(slots=True)
class Report:
    identities: int = 0
    handle_dependent: int = 0
    sibling_groups: int = 0
    by_verdict: Counter = field(default_factory=Counter)
    by_reason: Counter = field(default_factory=Counter)
    by_build: dict = field(default_factory=lambda: defaultdict(Counter))
    by_source: Counter = field(default_factory=Counter)
    by_seed_source: Counter = field(default_factory=Counter)
    match_rules: Counter = field(default_factory=Counter)
    not_checked: Counter = field(default_factory=Counter)
    chain_hits: Counter = field(default_factory=Counter)
    chain_rederived: Counter = field(default_factory=Counter)
    sibling_seeds: dict = field(default_factory=dict)
    rows: list = field(default_factory=list)
    mismatches: list = field(default_factory=list)

    def summarize(self):
        types = defaultdict(set)
        self.identities = len(self.rows)
        for row in self.rows:
            status, seed = row["verdict"], row["seed"]
            types[row["group"], row["name"], row["checksum"]].add(row["field_type"])
            self.by_source[row["source"], status] += 1
            self.by_verdict[status] += 1
            for release in row["builds"]:
                self.by_build[release][status] += 1
            if status == "untestable":
                self.by_reason[row["detail"]] += 1
                continue
            source = seed_source(seed)
            self.by_seed_source[source, status] += 1
            if source == "parent chain":
                self.chain_hits[seed] += 1
            if status == "mismatch":
                self.mismatches.append(row)
            else:
                hit = Hit(row["detail"], seed, row["static_index"])
                self.match_rules[match_rule(row["field_type"], hit)] += 1
        self.handle_dependent = sum(len(labels) > 1 for labels in types.values())


def match_rule(field_type, hit):
    variant, _ = parse_field_type(field_type)
    if variant == "Bool" and hit.cpp_type == "uint8":
        return "Bool as uint8 (bitfield bool or byte; the width decides)"
    if variant == "ObjectNetGuid":
        return "ObjectNetGuid as UClass*" if hit.cpp_type == "UClass*" else "ObjectNetGuid with its class"
    return "static-array element (index > 0)" if hit.static_index else "exact spelling"


def seed_source(label):
    if label is None or label == "top level":
        return label
    return "sibling seed" if label.startswith("sibling seed") else "parent chain"


def _classification(verdict):
    hit = verdict.hit
    return dict(verdict=verdict.verdict, detail=verdict.detail, seed=hit.seed if hit else None,
                static_index=hit.static_index if hit else None)


def sibling_members(rows):
    labels = defaultdict(set)
    for row in rows:
        checksum = row["checksum"]
        name, error = hashable_name(row["name"], checksum)
        expected = spec_for(row["field_type"]).expected
        if not error and expected:
            labels[name, checksum].update(expected)
    return [(*key, tuple(sorted(options))) for key, options in sorted(labels.items())]


def apply_sibling_seeds(report, checker, siblings):
    grouped = defaultdict(list)
    for row in report.rows:
        grouped[row["group"]].append(row)
    known = dict(checker.seeds.named)
    for group, rows in sorted(grouped.items()):
        candidates = sibling_members(rows)
        chains = defaultdict(set)
        for row in rows:
            if seed_source(row["seed"]) == "parent chain":
                label = HARDCODED_FNAMES.get(row["name"], row["name"])
                chains[known[row["seed"]]].add((label, row["checksum"]))
        if len({key[0] for key in candidates}) < 2:
            report.chain_rederived[CHAIN_CROSS_CHECK[1]] += len(chains)
            continue
        report.sibling_groups += 1
        agreement = siblings.establish(candidates)
        for seed, names in chains.items():
            if any(seed != other and not names.isdisjoint(agreement.implied_by[other]) for other in agreement.established):
                rule = DISAGREE
            elif seed in agreement.established:
                rule = CHAIN_CROSS_CHECK[0]
            else:
                rule = CHAIN_CROSS_CHECK[3 if seed in agreement.refused else 2]
            report.chain_rederived[rule] += 1
        if agreement.established:
            labels = [(f"sibling seed {key} ({a}:{ta} + {b}:{tb})", key)
                      for key, (a, ta, b, tb) in sorted(agreement.established.items())]
            report.sibling_seeds[group] = labels
            for row in rows:
                if row["verdict"] == "untestable":
                    retry = checker.reclassify(row["field_type"], row["name"], row["checksum"], labels)
                    if retry.hit:
                        row.update(_classification(retry))


def check_identities(ids, resolver, checker, siblings=None):
    report = Report()
    by_identity = {}
    for group, label, handle, checksum in sorted(ids):
        if group.endswith(CLASS_NET_CACHE):
            report.not_checked["function slots (ClassNetCache groups)"] += 1
            continue
        result, source = resolver.resolve(group, label, handle, checksum)
        if result is None:
            report.not_checked["not typed by vrfkit (no resolution)"] += 1
            continue
        canonical = canonical_type(result)
        kind, _ = parse_field_type(canonical)
        if kind in UNTYPED_VARIANTS:
            report.not_checked[f"not typed by vrfkit ({kind})"] += 1
            continue
        builds = ids[group, label, handle, checksum].builds
        key = group, label, checksum, canonical
        if key not in by_identity:
            verdict = checker.classify(canonical, label, checksum)
            by_identity[key] = dict(group=group, name=label, handle=handle, checksum=checksum, field_type=canonical,
                                    source=source, builds=set(), **_classification(verdict))
        by_identity[key]["builds"].update(builds)
    report.rows.extend(by_identity.values())
    if siblings is not None:
        apply_sibling_seeds(report, checker, siblings)
    report.summarize()
    return report


def check_checksum_table(ids, resolver, checker, sibling_seeds=None):
    """A mismatch from any declared name overrides a matching carrier."""
    by_value = defaultdict(lambda: defaultdict(set))
    for identity in ids.values():
        if not identity.group.endswith(CLASS_NET_CACHE):
            by_value[identity.checksum][identity.name].add(identity.group)
    extra = sibling_seeds or {}
    counts, failures = Counter(), []
    for checksum, kind in sorted(resolver.checksums.items()):
        terms = by_value.get(checksum)
        if not terms:
            counts["no carrier in the input"] += 1
            continue
        if len(terms) > 1:
            counts["of which carried by more than one name"] += 1
        verdicts = set()
        for name, groups in sorted(terms.items()):
            result = checker.classify(kind, name, checksum)
            if result.hit is None:
                seeds = [seed for group in sorted(groups) for seed in extra.get(group, ())]
                if seeds:
                    result = checker.reclassify(kind, name, checksum, seeds)
            verdicts.add(result.verdict)
            if result.verdict == "mismatch":
                failures.append((checksum, kind, name, result.detail, result.hit.seed))
        counts[next(v for v in ("mismatch", "match", "untestable") if v in verdicts)] += 1
    return counts, failures


def declared_checksums(ids):
    return {i.checksum for i in ids.values() if not i.group.endswith(CLASS_NET_CACHE)}


class ExpectedListError(InputError):
    """A missing, ambiguous or incomplete exception list."""


class ExpectedItem(NamedTuple):
    checksum: int
    name: str
    parent: str
    vrfkit_type: str
    declared_type: str
    reason: str
    evidence: str

    @property
    def shape(self):
        return self[:5]


EXPECTED = (
    ExpectedItem(747197698, "249", "Transform:FTransform", "VectorDouble", "FQuat",
                 "Rotation carries a quaternion XYZ triple.", "Translation and Scale3D confirm the Transform parent."),
    ExpectedItem(1874998526, "249", "SpawnTransform:FTransform", "VectorDouble", "FQuat",
                 "Spawn rotation uses the same 192-bit XYZ layout.", "The SpawnTransform parent reproduces Rotation as FQuat."),
)
_VALVE_ROTATION = ExpectedItem(
    177696787, "249", "ValveSetTransform:FTransform", "VectorDouble", "FQuat",
    "Smoke wall rotation stores quaternion XYZ as three doubles.",
    "The following Translation and Scale3D reproduce the same ValveSetTransform parent.",
)
EXPECTED_SHAPE = ExpectedItem._fields[:5]
EXPECTED_KEYS = frozenset(ExpectedItem._fields)


def load_expected(path, parents):
    """Require full exception shapes with rationale and an independently named parent."""
    try:
        records = read_document(Path(path)).get("expected")
        if not isinstance(records, list):
            raise ExpectedListError("missing expected differences")
        seen, result = set(), []
        for item in records:
            if (not isinstance(item, dict) or item.keys() != EXPECTED_KEYS
                    or not is_u32(item["checksum"]) or not item["checksum"]
                    or not all(isinstance(item[k], str) and item[k].strip() for k in EXPECTED_KEYS - {"checksum"})
                    or item["parent"] not in parents):
                raise ExpectedListError("invalid expected difference")
            kind = canonical_type(item["vrfkit_type"])
            entry = ExpectedItem(**dict(item, vrfkit_type=kind))
            if entry.shape in seen or parse_field_type(kind)[0] not in CPP_TYPES:
                raise ExpectedListError("duplicate expected difference or unknown field type")
            result.append(entry)
            seen.add(entry.shape)
        return result
    except (ValueError, OSError) as exc:
        raise ExpectedListError("invalid expected difference list") from exc


class ItemResult(NamedTuple):
    item: ExpectedItem
    state: str
    identities: list
    carriers: list
    why: str


@dataclass(slots=True)
class ExpectedOutcome:
    results: list = field(default_factory=list)
    expected_rows: list = field(default_factory=list)
    unexpected_rows: list = field(default_factory=list)
    expected_carriers: list = field(default_factory=list)
    unexpected_carriers: list = field(default_factory=list)

    def count(self, state):
        return sum(item.state == state for item in self.results)

    @classmethod
    def unlisted(cls, report, table_bad):
        return cls(unexpected_rows=list(report.mismatches), unexpected_carriers=list(table_bad))


def row_shape(row):
    return tuple(row[key] for key in ("checksum", "name", "seed", "field_type", "detail"))


def carrier_shape(carrier):
    checksum, field_type, name, declared_type, parent = carrier
    return checksum, name, parent, field_type, declared_type


def _stale(item, rows):
    facts = Counter()
    for row in rows:
        if row["checksum"] == item.checksum:
            label = f"{row['verdict']} as {row['field_type']}"
            if row["verdict"] == "mismatch":
                label += f" (reproduces {row['detail']} under {row['seed']})"
            facts[label] += 1
    if not facts:
        return "vrfkit types none of its declarations"
    return "its typed identities: " + "; ".join(f"{count} {fact}" for fact, count in sorted(facts.items()))


def apply_expected(items, rows, mismatches, table_bad, declared_checksums):
    index = {key.shape: ([], []) for key in items}
    outcome = ExpectedOutcome()
    for position, (candidates, signature, known, unexpected) in enumerate((
        (mismatches, row_shape, outcome.expected_rows, outcome.unexpected_rows),
        (table_bad, carrier_shape, outcome.expected_carriers, outcome.unexpected_carriers),
    )):
        for record in candidates:
            result = index.get(signature(record))
            if result is None:
                unexpected.append(record)
            else:
                result[position].append(record)
                known.append(record)
    for entry in items:
        identities, carriers = index[entry.shape]
        if any((identities, carriers)):
            state, reason = "matched", ""
        elif entry.checksum not in declared_checksums:
            state, reason = "not applicable", ""
        else:
            state, reason = "STALE", _stale(entry, rows)
        outcome.results.append(ItemResult(entry, state, identities, carriers, reason))
    return outcome


def exit_status(report, table_bad, outcome=None, expected_name=None):
    result = outcome if outcome is not None else ExpectedOutcome.unlisted(report, table_bad)
    if not report.identities:
        return 1, "no typed identities"
    if report.chain_rederived[DISAGREE]:
        return 1, "parent disagreement"
    if result.unexpected_rows or result.unexpected_carriers:
        return 1, "unexpected type mismatch"
    if result.count("STALE"):
        return 1, "stale expected difference"
    return 0, "declarations checked"


def _document(report, table_bad, outcome, tested, orphans):
    covered = {row_shape(row) for row in outcome.expected_rows}
    identities = [dict(row, builds=sorted(row["builds"]), expected=row_shape(row) in covered) for row in report.rows]
    carriers = [dict(checksum=crc, field_type=kind, name=name, reproduces=cpp, seed=seed,
                     expected=(crc, kind, name, cpp, seed) in outcome.expected_carriers)
                for crc, kind, name, cpp, seed in table_bad]
    exceptions = [dict(entry.item._asdict(), state=entry.state, identities=len(entry.identities),
                       carriers=len(entry.carriers), why=entry.why) for entry in outcome.results]
    return dict(identities=identities, checksum_table_mismatches=carriers, expected_items=exceptions,
                tested_identities=tested, orphan_checkpoint_fields=orphans)


@dataclass(frozen=True, slots=True)
class Audit:
    status: int
    reason: str
    document: dict
    report: Report
    declarations: Counter
    carriers: Counter
    trials: int
    sibling_comparisons: int
    skipped: int
    unfinished: int


def check(exports=(), *, corpus=None, expected=None, resolver=None, require_complete=False):
    """Audit a declaration corpus. Incomplete inputs raise an error before any result is returned."""
    selected = (exports,) if isinstance(exports, (str, Path)) else exports
    directories, skipped = export_dirs(corpus, selected)
    if not directories:
        raise InputError("no input exports")
    resolver = resolver or Resolver.from_repo()
    seeds = Seeds()
    exceptions = EXPECTED if expected is None else load_expected(expected, dict(seeds.named))
    ids, totals = load_declarations(directories)
    classes = class_candidates({item.group for item in ids.values()})
    checker = Checker(seeds, object_spellings(classes))
    siblings = SiblingSeeds(spelling_universe(checker.objects))
    report = check_identities(ids, resolver, checker, siblings)
    # MulticastAddAnchor shares this checksum. Only the scoped smoke wall
    # argument has a measured VectorDouble projection in the overlay.
    rotations = [row for row in report.rows if row["checksum"] == _VALVE_ROTATION.checksum]
    if expected is None and rotations and all(
        row["source"] == "scoped" and row["handle"] == 0
        and row["group"].endswith(":MulticastAddSmokeScreenPoint")
        for row in rotations
    ):
        exceptions = (*exceptions, _VALVE_ROTATION)
    counts, bad = check_checksum_table(ids, resolver, checker, report.sibling_seeds)
    outcome = apply_expected(exceptions, report.rows, report.mismatches, bad, declared_checksums(ids))
    orphans = totals["checkpoint declarations without a group"]
    tested = report.by_verdict["match"] + len(report.mismatches)
    status, message = exit_status(report, bad, outcome)
    if require_complete and (orphans or not tested):
        status, message = 1, "incomplete declaration coverage"
    document = _document(report, bad, outcome, tested, orphans)
    unfinished = len(export_scan.unfinished_exports(Path(corpus))) if corpus is not None else 0
    return Audit(status, message, document, report, totals, counts, checker.trials, siblings.comparisons,
                 len(skipped), unfinished)
