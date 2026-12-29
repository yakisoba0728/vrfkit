"""Deterministic matching of declarations and conservative route admission evidence."""

from __future__ import annotations

from collections import defaultdict
from collections.abc import Iterator
from dataclasses import dataclass
from operator import attrgetter

from .catalog import Catalog, Declaration, Route
from .declarations import STREAMS
from .errors import require
from .observations import Evidence
from .requirements import Binding, Targets

_CLOSED = Route(False, "unregistered")
_LOCAL_ISSUES = {"blind_shape", "bookmark_layout"}


@dataclass(frozen=True, slots=True)
class Change:
    stream: str
    group: str
    name: str
    status: str
    before: Declaration | None
    after: Declaration | None


def _pair(left: list, right: list) -> Iterator[tuple]:
    """Prefer identity, then checksum, then slot, with deterministic ties."""
    old, new = sorted(left), sorted(right)
    for key in (attrgetter("crc", "kind"), attrgetter("crc"), attrgetter("handle"), lambda _: None):
        buckets, remainder = defaultdict(list), []
        for declaration in reversed(new):
            buckets[key(declaration)].append(declaration)
        for prior in old:
            candidates = buckets[key(prior)]
            if candidates:
                yield prior, candidates.pop()
            else:
                remainder.append(prior)
        old = remainder
        new = sorted(item for items in buckets.values() for item in items)
    for prior in old:
        yield prior, None
    for current in new:
        yield None, current


def changes(a: Evidence, b: Evidence) -> Iterator[Change]:
    from .builds import CNC

    groups: defaultdict[tuple[str, str, str], tuple[list[Declaration], list[Declaration]]] = defaultdict(
        lambda: ([], [])
    )
    for side, difference in enumerate((a.fields - b.fields, b.fields - a.fields)):
        for stream, item in difference:
            key = stream + "_declarations"
            if key not in a.missing and key not in b.missing:
                groups[stream, item.group, item.name][side].append(item)
    for (stream, group, name), sides in sorted(groups.items()):
        kind = "RPC" if group.endswith(CNC) else "FIELD"
        for old, new in _pair(*sides):
            if old is None:
                status = "NEW_" + kind
            elif new is None:
                status = "REMOVED_" + kind
            else:
                status = "HANDLE_SHIFTED" if (old.crc, old.kind) == (new.crc, new.kind) else "CRC_CHANGED"
            yield Change(stream, group, name, status, old, new)


def profiles(catalog: Catalog, branch: str) -> dict[str, Route]:
    combined: dict[str, Route] = {}
    for stream in STREAMS:
        for key, route in catalog.profiles(branch, scope=stream, report=True).items():
            require(combined.setdefault(key, route) == route, "inconsistent route across scopes")
    return {key: combined.get(key, _CLOSED) for key in sorted(catalog.report_names)}


def outside_observed(catalog: Catalog, checksum: int, code: int) -> bool:
    known = catalog.enums.get(checksum)
    return known is None or code not in known.observed


def _conclusion(reasons: set[str], *, enabled: bool, observed: list[str]) -> str:
    if reasons & {"UNKNOWN_FUTURE_BUILD_HOLD", "unknown_branch"}:
        return "HOLD"
    for decisive in ("CRC_CHANGED", "HANDLE_SHIFTED"):
        if decisive in reasons:
            return decisive
    if not observed and enabled and reasons <= {"missing_stream"}:
        reasons.add("no_complete_witness")
        return "UNOBSERVED"
    return "HOLD" if reasons else "READY"


def _bindings(sample: Evidence) -> dict[tuple[str, str], set[Binding]]:
    by_route: dict[tuple[str, str], set[Binding]] = defaultdict(set)
    for stream, key, match in sample.bindings:
        by_route[stream, key].add(match)
    return by_route


def _slot_conflicts(
    route: Route, paths: set[str], stream: str, bindings: set[Binding], slots: dict, names: dict
) -> set[str]:
    issues: set[str] = set()
    choices = {witness.alternative for witness in bindings}
    expected: defaultdict[tuple[str, int], list[Declaration]] = defaultdict(list)
    for field in (*route.required, *route.watched_fields):
        if choices and field.alternative and field.alternative not in choices:
            continue
        for path in Targets.paths(field, paths):
            expected[path, field.handle].append(field)
    for (path, handle), rules in expected.items():
        for actual in slots.get((stream, path, handle), ()):
            if any(rule.matches(actual, exported=True) for rule in rules):
                continue
            if any(rule.accepts_name(actual.name) for rule in rules):
                issues.add("CRC_CHANGED")
            else:
                issues.add("slot_conflict")
        for rule in rules:
            if handle < 0 or rule.spelling:
                continue
            if any(
                f.handle != handle and f.crc == rule.crc for f in names.get((stream, path, rule.name), ())
            ):
                issues.add("HANDLE_SHIFTED")
    return issues


def verdicts(a: Evidence, b: Evidence, delta: list[Change], catalog: Catalog) -> dict[str, dict]:
    previous, current = profiles(catalog, a.branch), profiles(catalog, b.branch)
    old_matches, new_matches = _bindings(a), _bindings(b)
    paths = {path for _, path, _ in a.groups | b.groups}
    slots, names = defaultdict(set), defaultdict(set)
    for stream, f in b.fields:
        slots[stream, f.group, f.handle].add(f)
        names[stream, f.group, f.name].add(f)
    changes_by_owner = {(stream, path) for stream, path, _ in a.groups ^ b.groups}
    raw = b.raw - a.raw
    unknown = {key for key, code in b.codes if outside_observed(catalog, key, code)}
    common = set()
    if a.branch not in catalog.builds:
        common.add("unverified_baseline")
    if b.branch not in catalog.builds:
        common.add("UNKNOWN_FUTURE_BUILD_HOLD" if b.branch else "unknown_branch")
    if {sample.describe(catalog)["region"] for sample in (a, b)} == {"china", "global"}:
        common.add("CHINA_VS_GLOBAL_GATE")
    if a.branch == b.branch and a.changelists != b.changelists:
        common.add("same_branch_changelist_changed")
    if a.versions != b.versions or a.protocols != b.protocols:
        common.add("header_changed")
    issues = a.issues | b.issues
    if issues - _LOCAL_ISSUES:
        common.add("observation_issue")
    missing = {stream for stream in STREAMS if stream + "_declarations" in a.missing | b.missing}
    answer = {}
    for name, route in current.items():
        old = previous[name]
        before = catalog.report_scopes(a.branch, name)
        after = catalog.report_scopes(b.branch, name)
        relevant = before | after or frozenset(STREAMS)
        changed = old != route or before != after
        reasons = common.copy()
        if not route.enabled:
            reasons.add("gate_closed")
        if changed:
            reasons.add("profile_changed")
        if name in a.conflicts or name in b.conflicts:
            reasons.add("layout_conflict")
        loss = {"ActiveBlinds": "blind_shape", "bookmarks": "bookmark_layout"}.get(name)
        if loss is not None and loss in issues:
            reasons.add(loss)
        targets = Targets((old, route), paths)
        reasons.update(
            row.status for row in delta if row.stream in relevant and targets.covers(row.group, row.name)
        )
        if any(
            s in relevant
            and g in targets.owners
            and (not n or n.startswith("__vrfkit_") or targets.required(g, n))
            for s, g, n, _, _ in raw
        ):
            reasons.add("new_raw_signature")
        if any(f.crc in unknown for f in route.required):
            reasons.add("unseen_enum_code")
        if name in a.invalid_codes or name in b.invalid_codes:
            reasons.add("route_code_outside_domain")
        observed = sorted(s for s in STREAMS if (s, name) in b.witnesses)
        if name == "bookmarks":
            observed = ["events"] if b.bookmarks else []
            if b.bookmarks:
                reasons.add("verify_container_framing")
        else:
            if missing & relevant:
                reasons.add("missing_stream")
            if any((s, group) in changes_by_owner for s in relevant for group in targets.owners):
                reasons.add("group_changed")
            if any(old_matches[s, name] != new_matches[s, name] for s in STREAMS):
                reasons.add("witness_coverage_changed")
            for stream in after:
                reasons.update(_slot_conflicts(route, paths, stream, new_matches[stream, name], slots, names))
        status = _conclusion(reasons, enabled=route.enabled, observed=observed)
        answer[name] = {
            "verdict": status,
            "reasons": sorted(reasons),
            "witnesses": observed,
            "baseline_enabled": old.enabled,
            "target_enabled": route.enabled,
            "baseline_profile": old.profile,
            "target_profile": route.profile,
            "profile_changed": changed,
        }
    return answer


def verify_ready(kind: str, a: Evidence, b: Evidence, routes: dict, catalog: Catalog) -> None:
    """Recheck READY independently, directly against declarations shared by both exports."""
    old, new = profiles(catalog, a.branch), profiles(catalog, b.branch)
    changed = {
        s: {(item.group, item.name) for stream, item in a.fields ^ b.fields if s == stream} for s in STREAMS
    }
    owners = {s: {g for stream, g, _ in a.groups ^ b.groups if stream == s} for s in STREAMS}
    shared = a.fields & b.fields
    paths = {path for _, path, _ in a.groups | b.groups}
    old_matches, new_matches = _bindings(a), _bindings(b)
    issues = a.issues | b.issues
    for name, row in routes.items():
        if row["verdict"] != "READY":
            continue
        route = new[name]
        scopes = catalog.report_scopes(b.branch, name)
        require(scopes == catalog.report_scopes(a.branch, name) and set(row["witnesses"]) <= scopes)
        require(
            kind != "regional"
            and not row["reasons"]
            and route.enabled
            and route == old[name]
            and row["witnesses"]
            and route.required
            and name not in a.conflicts | b.conflicts
            and name not in a.invalid_codes | b.invalid_codes
            and not issues - _LOCAL_ISSUES
            and not (name == "ActiveBlinds" and "blind_shape" in issues)
            and all(s + "_declarations" not in a.missing | b.missing for s in scopes),
            "inconsistent ready verdict",
        )
        targets = Targets((route,), paths)
        for scope in scopes:
            require(
                not owners[scope].intersection(targets.owners)
                and not any(targets.covers(g, n) for g, n in changed[scope]),
                "changed declaration on ready route",
            )
        expected = dict(route.choices())
        for stream in row["witnesses"]:
            witnesses = new_matches[stream, name]
            require(
                (stream, name) in a.witnesses & b.witnesses
                and witnesses
                and witnesses == old_matches[stream, name]
                and all(
                    m.alternative in expected
                    and m.proves(expected[m.alternative])
                    and all((stream, field) in shared for field in m.fields)
                    for m in witnesses
                ),
                "missing route witness",
            )
