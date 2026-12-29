"""Opt-in patch audits. Every proposal is disabled, including on a known release."""

from __future__ import annotations

import hashlib
import json
import re
import subprocess
from collections import Counter, defaultdict
from collections.abc import Callable, Iterable, Iterator, Mapping, Sequence
from concurrent.futures import FIRST_COMPLETED, Future, ThreadPoolExecutor, wait
from pathlib import Path
from tempfile import TemporaryDirectory
from types import MappingProxyType
from typing import Any, Literal, TypedDict

from ..core import atomic_io as io
from ..core.builds import (
    CNC,
    GAME_STATES,
    INVENTORY,
    PLAYER_STATES,
    SHOOTER,
    TEAM_COMPONENT,
)
from ..core.catalog import Catalog, CatalogUnavailable, Declaration, load_catalog
from ..core.declarations import (
    STREAMS,
    generated,
)
from ..core.equipment import ARMOR, EQUIPPABLE_LABELS
from ..core.errors import InvalidInput, UsageError, require, service
from ..core.json_io import (
    RECEIPT_BYTES,
    PathArg,
    read_object,
    strict_json_loads,
)
from ..core.observations import (
    BRANCH,
    MOVE,
    MOVE_PARAMS,
    OBSERVATIONS,
    Evidence,
    from_document,
    from_export,
)
from ..core.requirements import Targets
from ..core.routing import (
    Change,
    changes,
    outside_observed,
    profiles,
    verdicts,
    verify_ready,
)

OWNER = SHOOTER + "OwnerExclusivePlayerInfo"
MONEY = SHOOTER + "MoneyManagementComponent"
_ARRAYS = frozenset(
    [
        "ItemSlots",
        "MultiContents",
        "SlotModifiers",
        "TrackedRewards",
        "ActiveBlinds",
        "NetworkedProjectilePath",
        "RoundInfos",
        "TeamEconomy",
        "RoundResults",
        "LifeChangeEvents",
    ]
)
_KNOWN = _ARRAYS.union(
    [
        "Float",
        "Int32",
        "Bool",
        "Raw",
        "ObjectNetGuid",
        "RemoteCharacterUpdates",
        "ComponentDataStream",
        "ShooterCharacterNetGuidValue",
        "bIsReplayFastForwardImportant",
        "MulticastSetPath",
        "MulticastResetForRespawn",
        "MulticastReceivePlayerResurrectEvent",
        "FragmentInfo",
        "MulticastNotifySetLife",
        "MulticastSetNewDamageOwner",
        "MulticastClearDamageOwner",
        "__vrfkit_unresolved_class_net_cache_payload__",
        "__vrfkit_unparsed_rep_layout_tail__",
    ],
    (MOVE, MOVE_PARAMS),
)
_PRIVATE = re.compile(r"(?i)[a-f0-9]{24,}|[a-f0-9]{8}-(?:[a-f0-9]{4}-){3}|[\r\n#]|\.vrf")
_HEADERS = ("branch", "changelists", "engine_versions", "protocols", "modes")


class PatchReport(TypedDict):
    schema: Literal["vrfkit.patch_onboard"]
    version: Literal[1]
    decision: Literal["HOLD"]
    baseline: dict[str, Any]
    target: dict[str, Any]
    routes: dict[str, dict[str, Any]]
    changes: list[dict[str, Any]]
    groups: list[dict[str, Any]]
    schema_counts: dict[str, dict[str, int]]
    header_changes: list[str]
    discoveries: list[dict[str, Any]]
    enum_codes: list[dict[str, Any]]
    new_unparsed: list[dict[str, Any]]
    scaffold: dict[str, Any]


class DriftMatrix(TypedDict):
    schema: Literal["vrfkit.patch_drift_matrix"]
    version: Literal[1]
    samples: int
    builds: list[dict[str, Any]]
    ready_cross_checks: int
    missing_historical: list[str]
    transitions: list[dict[str, Any]]


def _catalog(catalog: Catalog | None) -> Catalog:
    if catalog is not None:
        require(isinstance(catalog, Catalog))
        return catalog
    try:
        return load_catalog()
    except CatalogUnavailable:
        # Without an installed snapshot we can still report literal declaration deltas.
        # Every build stays unregistered and no gate can produce a READY verdict.
        empty: Mapping[Any, Any] = MappingProxyType({})
        return Catalog((), empty, (), empty, empty, empty, empty, empty, empty, frozenset(), empty)


def _replay(source: Path, executable: PathArg | None, catalog: Catalog) -> Evidence:
    if executable is None:
        raise UsageError
    program = Path(executable)
    if io.is_file(program):
        program = program.resolve(strict=True)
    replay = source.resolve(strict=True)
    stamp = io.file_stamp(replay)
    with TemporaryDirectory(prefix="patch-") as tmp:
        output = Path(tmp) / "export"
        try:
            inspected = subprocess.run(
                [program, "inspect", replay, "--json", "--redact-identifiers"],
                capture_output=True,
                check=True,
                stdin=subprocess.DEVNULL,
            )
            header = Evidence(strict_json_loads(inspected.stdout))
            native = subprocess.run(
                [program, "export", replay, "--out", output, "--checkpoints", "--low-resource"],
                check=False,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                stdin=subprocess.DEVNULL,
            )
        except subprocess.SubprocessError:
            raise InvalidInput("inspection failed") from None
        require(io.file_stamp(replay) == stamp, "changed input")
        if native.returncode:
            header.missing.update(("main_declarations", "checkpoint_declarations", *OBSERVATIONS))
            header.issues.add("export_unavailable")
            if not catalog.builds:
                header.missing.add("route_catalog")
            return header
        value = from_export(output, catalog)
        require(
            all(
                getattr(header, key) == getattr(value, key)
                for key in ("branch", "versions", "changelists", "protocols")
            ),
            "inconsistent export",
        )
        return value


def _read(source: PathArg | Mapping[str, Any], executable: PathArg | None, catalog: Catalog) -> Evidence:
    if isinstance(source, Mapping):
        return from_document(dict(source), None, catalog)
    path = Path(source)
    if io.is_dir(path):
        return from_export(path, catalog)
    if path.suffix.casefold() == ".vrf":
        return _replay(path, executable, catalog)
    stamp = io.file_stamp(path)
    document = read_object(path, limit=RECEIPT_BYTES, compressed=False)
    require(io.file_stamp(path) == stamp, "changed input")
    return from_document(document, None, catalog)


def _tag(word: str) -> str:
    return "ref-" + hashlib.sha256(word.encode()).hexdigest()[:20]


def _raw_kind(group: str, name: str) -> str:
    if not name:
        return "unnamed"
    if name.startswith("__vrfkit_"):
        return "preserved"
    if group.endswith(CNC):
        return "rpc"
    return "array_candidate" if name in _ARRAYS else "raw_candidate"


def _discover(a: Evidence, b: Evidence, catalog: Catalog) -> Iterator[dict]:
    known = set(EQUIPPABLE_LABELS).union(
        ARMOR, GAME_STATES, (g for g, _ in catalog.entries if g.endswith("_C"))
    )
    try:
        from ..parquet.ability_classes import ABILITY_CLASSES, CHARACTER_CLASSES
    except ModuleNotFoundError as exc:
        if exc.name != "vrfkit_tools.parquet.ability_classes":
            raise
    else:
        known.update(ABILITY_CLASSES, CHARACTER_CLASSES)
    for path in sorted(b.classes - known):
        parts = path.split("/")
        if (
            len(parts) >= 6
            and parts[:3] == ["", "Game", "Characters"]
            and not parts[3].startswith("_")
            and all(parts[3:])
            and any(v.lower() == "abilities" or v.lower().startswith("ability_") for v in parts[4:-1])
        ):
            kind = "ability"
        elif path.startswith("/Game/Characters/") and path.endswith("_PC_C"):
            kind = "agent"
        elif path.startswith(("/Game/Weapons/", "/Game/Equippables/")):
            kind = "weapon"
        else:
            kind = "actor"
        yield {
            "status": "NEW_CLASS",
            "reference": _tag(path),
            "category": kind,
            "new_to_sample": path not in a.classes,
        }
    for name in sorted(b.maps):
        yield {
            "status": "NEW_MAP",
            "reference": _tag(name),
            "category": "map",
            "new_to_sample": name not in a.maps,
        }


class _Projection:
    def __init__(self, catalog: Catalog) -> None:
        self.catalog = catalog
        self.words = set(_KNOWN).union(
            catalog.field_types,
            catalog.entries.values(),
            catalog.checksums.values(),
            catalog.scoped.values(),
            (e.property for e in catalog.enums.values()),
        )
        for group, name in catalog.entries:
            self.words.update((group, name))
        for spec in catalog.routes.values():
            for field in spec.required:
                self.words.update((field.group, field.name))

    def public(self, value: str) -> str:
        if (
            value in self.words
            and not _PRIVATE.search(value)
            and (not value.startswith("/") or value.startswith(("/Game/", "/Script/")))
        ):
            return value
        return _tag(value)

    def describe(self, field: Declaration | None) -> dict | None:
        if field is None:
            return None
        resolved, _ = self.catalog.resolve(field.group, field.name, field.handle, field.crc)
        return {
            "handle": field.handle,
            "compatible_checksum": field.crc,
            "field_type": self.public(field.kind) if field.kind else None,
            "overlay_type": self.public(resolved) if resolved else None,
        }

    def compare(self, a: Evidence, b: Evidence) -> PatchReport:
        delta = list(changes(a, b))
        changed = [
            {
                "stream": entry.stream,
                "group_path": self.public(entry.group),
                "field_name": self.public(entry.name),
                "status": entry.status,
                "before": self.describe(entry.before),
                "after": self.describe(entry.after),
            }
            for entry in delta
        ]
        groups = []
        for status, items in (("NEW_GROUP", b.groups - a.groups), ("REMOVED_GROUP", a.groups - b.groups)):
            for stream, group, size in sorted(
                items, key=lambda it: (*it[:2], -1 if it[2] is None else it[2])
            ):
                if stream + "_declarations" not in a.missing | b.missing:
                    groups.append(
                        {
                            "status": status,
                            "stream": stream,
                            "group_path": self.public(group),
                            "declared_slots": size,
                        }
                    )
        codes = []
        for crc, code in sorted(b.codes):
            outside = outside_observed(self.catalog, crc, code)
            fresh = (crc, code) not in a.codes
            if outside or fresh:
                codes.append(
                    {"checksum": crc, "code": code, "new_to_sample": fresh, "outside_observed": outside}
                )
        raw = [
            {
                "stream": stream,
                "group_path": self.public(group),
                "field_name": self.public(name),
                "handle": handle,
                "compatible_checksum": crc if crc >= 0 else None,
                "kind": _raw_kind(group, name),
            }
            for stream, group, name, handle, crc in sorted(b.raw - a.raw)
        ]
        stats = {}
        for stream in STREAMS:
            counts = Counter(item.status for item in delta if item.stream == stream)
            counts["EXACT"] = sum(scope == stream for scope, _ in a.fields & b.fields)
            stats[stream] = dict(sorted(counts.items()))
        before, after = a.describe(self.catalog), b.describe(self.catalog)
        routes = verdicts(a, b, delta, self.catalog)
        return PatchReport(
            schema="vrfkit.patch_onboard",
            version=1,
            decision="HOLD",
            baseline=before,
            target=after,
            changes=changed,
            groups=groups,
            schema_counts=stats,
            routes=routes,
            new_unparsed=raw,
            header_changes=sorted(k for k in _HEADERS if before[k] != after[k]),
            enum_codes=codes,
            discoveries=list(_discover(a, b, self.catalog)),
            scaffold=self.scaffold(a, b, routes, delta),
        )

    def scaffold(self, a: Evidence, b: Evidence, routes: dict, delta: list[Change]) -> dict:
        baseline = profiles(self.catalog, a.branch)
        paths = {path for _, path, _ in a.groups | b.groups}
        proposals = {}
        for key, route in sorted(routes.items()):
            if route["verdict"] == "READY":
                continue
            old = baseline[key]
            targets = Targets((old,), paths)
            scopes = self.catalog.report_scopes(a.branch, key)
            indices = [
                i
                for i, entry in enumerate(delta)
                if entry.stream in scopes and targets.covers(entry.group, entry.name)
            ]
            proposals[key] = {
                "enabled": False,
                "reviewed_profile": None,
                "baseline_profile": old.profile,
                "change_indices": indices,
            }
        return {
            "branch": b.branch or None,
            "admit": False,
            "review_routes": list(proposals),
            "proposed_routes": proposals,
            "checks": [
                "verify_header",
                "verify_main_and_checkpoint_layouts",
                "review_catalogs",
                "verify_payloads",
                "run_regressions",
            ],
        }


@service
def compare_patch(
    baseline: PathArg | Mapping[str, Any],
    candidate: PathArg | Mapping[str, Any],
    *,
    executable: PathArg | None = None,
    catalog: Catalog | None = None,
) -> PatchReport:
    """Compare two explicit snapshots, export directories or native replay inputs."""
    verified = _catalog(catalog)
    return _Projection(verified).compare(
        _read(baseline, executable, verified), _read(candidate, executable, verified)
    )


patch_onboard = compare_patch


@service
def sources(inputs: Iterable[PathArg]) -> list[Path]:
    """Stop discovery at each export. Snapshots are accepted only when explicitly named."""
    if isinstance(inputs, (str, bytes, Path)):
        raise UsageError
    found = set()
    for value in inputs:
        path = Path(value)
        require(not any(generated(part) for part in path.parts), "unpublished input")
        if io.is_file(path):
            found.add(path.resolve(strict=True))
            continue
        require(io.is_dir(path), "missing input")
        pending = [path]
        while pending:
            directory = pending.pop()
            if io.is_file(directory / "manifest.json"):
                found.add(directory.resolve(strict=True))
                continue
            for child in directory.iterdir():
                if io.is_link(child) or generated(child.name):
                    continue
                if io.is_dir(child):
                    pending.append(child)
                elif child.suffix.casefold() == ".vrf" and io.is_file(child):
                    found.add(child.resolve(strict=True))
    require(found, "no samples")
    return sorted(found)


def _collect(
    files: Sequence[Path], executable: PathArg | None, jobs: int, progress: Callable | None, catalog: Catalog
) -> dict[str, Evidence]:
    summaries: dict[str, Evidence] = {}
    pending: set[Future[Evidence]] = set()
    finished = 0
    todo = iter(files)
    with ThreadPoolExecutor(max_workers=jobs) as pool:
        while True:
            while len(pending) < jobs and (source := next(todo, None)) is not None:
                pending.add(pool.submit(_read, source, executable, catalog))
            if not pending:
                return summaries
            completed, pending = wait(pending, return_when=FIRST_COMPLETED)
            for future in completed:
                result = future.result()
                require(result.branch, "unknown release")
                if result.branch in summaries:
                    summaries[result.branch].merge(result)
                else:
                    summaries[result.branch] = result
                finished += 1
                if progress is not None:
                    progress(finished, tuple(sorted(summaries)))


def _order(branch: str) -> tuple[int, int, bool]:
    match = BRANCH.fullmatch(branch)
    if match is None:
        raise InvalidInput("unknown release")
    major, minor = match[2].split(".")
    return int(major), int(minor), bool(match[1])


def pairs(branches: Iterable[str]) -> Iterator[tuple[str, str, str]]:
    """Compare adjacent observations per region and matched global/regional releases."""
    prior: dict[bool, str] = {}
    global_keys: dict[tuple[int, int], str] = {}
    for branch in sorted(branches, key=_order):
        major, minor, regional = _order(branch)
        if regional in prior:
            yield "adjacent", prior[regional], branch
        prior[regional] = branch
        if not regional:
            global_keys[major, minor] = branch
        elif (major, minor) in global_keys:
            yield "regional", global_keys[major, minor], branch


def _handles(sample: Evidence) -> dict[str, list[int]]:
    observed = defaultdict(set)
    owners = {
        MONEY: {"TotalMoneyGranted"},
        OWNER: {"TrackedRewards", "RoundInfos"},
        INVENTORY: {"ItemSlots", "SlotModifiers"},
        TEAM_COMPONENT: {"241"},
        **{path: {"PlayerScoreComponent", "SpawnedCharacter"} for path in PLAYER_STATES},
        **{
            path: {"TeamEconomy", "TeamStates", "RoundResults", "RoundParticipantsInfos", "Phase"}
            for path in GAME_STATES
        },
    }
    special = {MOVE, "ClientGamePhaseBegin", "ClientGamePhaseEnded", "MulticastSetPhase"}
    for stream, f in sample.fields:
        if stream != "main" or f.name == "TeamStates" and f.crc != 929598027:
            continue
        if f.name in owners.get(f.group, ()) or f.group.endswith(CNC) and f.name in special:
            label = {MOVE: "movement", "241": "team_code"}.get(f.name, f.name)
            observed[label].add(f.handle)
    return {key: sorted(values) for key, values in sorted(observed.items())}


def _transition(projection: _Projection, kind: str, a: Evidence, b: Evidence) -> dict:
    report = projection.compare(a, b)
    routes = report["routes"]
    verify_ready(kind, a, b, routes, projection.catalog)
    canonical = json.dumps(report, sort_keys=True, allow_nan=False, separators=(",", ":"))
    return {
        "kind": kind,
        "baseline": a.branch,
        "target": b.branch,
        "schema_counts": report["schema_counts"],
        "report_sha256": hashlib.sha256(canonical.encode("utf-8")).hexdigest(),
        "header_changes": report["header_changes"],
        "groups": dict(Counter(r["status"] for r in report["groups"])),
        "catalog_candidates": dict(
            Counter(r["category"] for r in report["discoveries"] if r["new_to_sample"])
        ),
        "new_unparsed": len(report["new_unparsed"]),
        "new_enum_codes": sum(r["new_to_sample"] for r in report["enum_codes"]),
        "outside_observed": sum(r["outside_observed"] for r in report["enum_codes"]),
        "verdict_counts": dict(Counter(r["verdict"] for r in routes.values())),
        "changed_profiles": sorted(key for key, route in routes.items() if route["profile_changed"]),
        "routes": routes,
    }


def _matrix(summaries: Mapping[str, Evidence], catalog: Catalog, *, require_historical: bool) -> DriftMatrix:
    from ..core.builds import SAMPLED_29

    require(
        len(summaries) >= 2 and all(key == value.branch for key, value in summaries.items()),
        "expected at least two distinct release keys",
    )
    missing = SAMPLED_29 - summaries.keys()
    if require_historical:
        require(
            not missing
            and all(
                not sample.missing
                and "export_unavailable" not in sample.issues
                and {stream for stream, _ in sample.fields} == set(STREAMS)
                for sample in summaries.values()
            ),
            "historical coverage incomplete",
        )
    projection = _Projection(catalog)
    edges = [
        _transition(projection, kind, summaries[old], summaries[new]) for kind, old, new in pairs(summaries)
    ]
    require(edges, "no comparable releases")
    builds = [
        dict(summaries[key].describe(catalog), main_handles=_handles(summaries[key]))
        for key in sorted(summaries, key=_order)
    ]
    return DriftMatrix(
        schema="vrfkit.patch_drift_matrix",
        version=1,
        samples=sum(s.count for s in summaries.values()),
        builds=builds,
        ready_cross_checks=sum(edge["verdict_counts"].get("READY", 0) for edge in edges),
        missing_historical=sorted(missing, key=_order),
        transitions=edges,
    )


@service
def patch_drift_matrix(
    inputs: Sequence[PathArg],
    *,
    executable: PathArg | None = None,
    jobs: int = 1,
    require_historical: bool = False,
    progress: Callable[[int, tuple[str, ...]], None] | None = None,
    catalog: Catalog | None = None,
) -> DriftMatrix:
    """Group explicit inputs by exact branch without borrowing a witness across recordings."""
    if type(jobs) is not int or not 1 <= jobs <= 4 or type(require_historical) is not bool:
        raise UsageError
    verified = _catalog(catalog)
    data = _collect(sources(inputs), executable, jobs, progress, verified)
    return _matrix(data, verified, require_historical=require_historical)


patch_drift = patch_drift_matrix
