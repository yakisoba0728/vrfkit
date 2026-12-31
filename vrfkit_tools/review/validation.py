"""Resolve a closed coverage vocabulary and admit complete families in dependency order."""

from __future__ import annotations

from collections.abc import Callable

from ..core.errors import UsageError
from . import families, match, spatial
from .checks import check
from .core import Core
from .links import Family
from .models import (
    AUTO,
    CORE_KEYS,
    DIAGNOSTICS,
    MAX_SAFE,
    NESTED,
    V1_16,
    V1_20_BRIDGE,
    Bundle,
    Coverage,
    Invalid,
    Mode,
    Profile,
    ReviewResult,
)

_READERS: dict[str, Callable] = {
    "wallPaths": spatial.walls,
    "gunRequests": families.requests,
    "weaponDrops": lambda c, data: c.rows(data, "t p gun", "at"),
    "weaponPickups": families.pickups,
    "transfers": families.transfers,
    "ultSteps": families.steps,
    "ultUses": families.uses,
    "orbPickups": lambda c, data: c.rows(data, "t p", "at"),
    "skillLineage": lambda c, data: families.effects(c, data, lineage=True),
    "activeEffects": lambda c, data: families.effects(c, data, lineage=False),
    "transitions": match.transitions,
    "votes": match.votes,
    "timeouts": match.timeouts,
    "timerPauses": match.pauses,
    "matchEnd": match.completion,
    "spikeClocks": match.clocks,
    "deathSpots": spatial.death_spots,
    "lastSeen": spatial.last_seen,
    "forecasts": spatial.forecasts,
}


def _resolve(p: dict, requested: Profile, *, strict: bool, present: bool) -> Profile:
    layers = p["layers"].keys() - CORE_KEYS
    counts = p["counts"].keys() - CORE_KEYS - set(NESTED.values())
    if not layers and not counts and not present:
        if strict:
            check(not p["counts"].keys() & set(NESTED.values()), "coverage")
        return AUTO
    for profile in (V1_16, V1_20_BRIDGE):
        if layers == counts == set(profile.families):
            if strict:
                check(requested in (AUTO, profile), "profile")
                if profile == V1_16:
                    check(not p["counts"].keys() & {"spottedTargets", "forecastPoints"}, "coverage")
            return profile if requested == AUTO else requested
    check(not strict, "coverage")
    # A legacy viewer import can lack counts. Never infer the extension from a payload.
    if requested != AUTO:
        return requested
    return V1_16


def _diagnostics(p: dict, profile: Profile) -> None:
    for name, count in p["diagnostics"].items():
        if name.startswith("review_"):
            family = DIAGNOSTICS.get(name)
            check(family in profile.families, "unsupported")
            if (
                type(count) is not int
                or not 0 <= count <= MAX_SAFE
                or count
                and p["layers"][family] not in ("partial", "unavailable")
            ):
                raise Invalid("coverage", family)


def _coverage(p: dict, selected: Profile, core: Core) -> tuple[Coverage, ...]:
    result = []
    for key in selected.families:
        n = p["counts"].get(key)
        try:
            count = core.integer(n)
        except Invalid:
            if not core.numbers.inspect:
                raise Invalid("coverage", key) from None
            count = None
        result.append(Coverage(key, p["layers"].get(key), count))
    return tuple(result)


def _consistent(
    entry: Coverage, rows: dict | list | None, counts: dict, samples: int, *, strict: bool
) -> bool:
    key, layer, claimed = entry.family, entry.layer, entry.count
    size = 0 if rows is None else 1 if key == "matchEnd" else len(rows)
    if (strict or claimed is not None) and claimed != size:
        return False
    if layer == "present" and not size or size and layer in ("empty", "unavailable"):
        return False
    if strict:
        if rows is None and layer == "empty" and key != "matchEnd":
            return False
        if rows is not None and layer == "unavailable":
            return False
        if key == "ultSteps" and layer != "partial" and any("interrupted" in item for item in rows or ()):
            return False
    if key in NESTED:
        nested = NESTED[key]
        if nested not in counts:
            return rows is None or not strict
        if counts[nested] != samples or strict and type(counts[nested]) is not int:
            return False
    return True


def _parse(c: Family, family: str, source: dict, counts: dict) -> dict | list:
    if family == "projectileRuns":
        count: int | None
        forecasts = source.get("forecasts")
        # Even when the predictions are quarantined their occupied positions stay reserved.
        if type(forecasts) is list:
            count = len(forecasts)
        elif forecasts is None and "forecasts" not in source:
            count = 0
        else:
            count = counts.get("forecasts")
            if type(count) is not int or not 0 <= count <= MAX_SAFE:
                count = None
        return list(spatial.runs(c, source[family], forecast_count=count))
    result = _READERS[family](c, source[family])
    return result if family == "matchEnd" else list(result)


def validate_review(
    bundle: Bundle,
    *,
    profile: Profile | str = AUTO,
    mode: Mode | str = Mode.STRICT,
    require_review: bool = False,
    inspect: bool | None = None,
) -> ReviewResult:
    """Verify strict producer data, or import checked families into detached viewer data."""
    try:
        requested = Profile(profile)
        policy = Mode(mode)
    except (TypeError, ValueError):
        raise UsageError from None
    if type(require_review) is not bool or inspect is not None and type(inspect) is not bool:
        raise UsageError
    if inspect is not None and policy == Mode.INSPECT and not inspect:
        raise UsageError
    strict = not (inspect or policy == Mode.INSPECT)
    if not strict and require_review:
        raise UsageError
    core = Core(bundle, inspect=not strict)
    p = bundle["provenance"]
    present = "review" in bundle
    selected = _resolve(p, requested, strict=strict, present=present)
    if strict:
        check("reviewWarnings" not in bundle, "unsupported")
        _diagnostics(p, selected)
    coverage = _coverage(p, selected, core)
    if not present:
        check(not require_review, "missing")
        if strict:
            for entry in coverage:
                if entry.layer not in ("partial", "unavailable") or entry.count != 0:
                    raise Invalid("coverage", entry.family)
                if not _consistent(entry, None, p["counts"], 0, strict=True):
                    raise Invalid("coverage", entry.family)
        return ReviewResult(None, (), profile=selected, coverage=coverage)
    source = bundle["review"]
    revision = source.get("revision") if type(source) is dict else None
    if (type(revision) is not int and (strict or type(revision) is not float)) or revision != 1:
        check(not strict, "revision")
        return ReviewResult(None, ((None, "revision"),))
    if strict:
        check(source.keys() <= {"revision", *selected.families}, "unsupported")
    accepted: dict[str, object] = {"revision": 1}
    quarantined, warnings = [], []
    records = samples = 0
    for entry in coverage:
        key = entry.family
        batch = Family(core, accepted, records, samples)
        rows = None
        if key in source:
            try:
                rows = _parse(batch, key, source, p["counts"])
            except (ValueError, TypeError, LookupError, AttributeError, OverflowError, RecursionError) as exc:
                reason = exc.reason if isinstance(exc, Invalid) else "invalid"
                if strict:
                    raise Invalid(reason, key) from None
                quarantined.append(key)
                warnings.append((key, reason))
                continue
            accepted[key] = rows
        if not _consistent(entry, rows, p["counts"], batch.samples - samples, strict=strict):
            warnings.append((key, "coverage"))
        if batch.lost_link:
            warnings.append((key, "link"))
        if strict and warnings:
            raise Invalid(warnings[0][1], key)
        records, samples = batch.records, batch.samples
    return ReviewResult(accepted, tuple(warnings), records, samples, selected, coverage, tuple(quarantined))


def read_review(bundle: Bundle, *, profile: Profile | str = AUTO) -> ReviewResult:
    """Inspect a bundle, quarantining complete families with malformed data."""
    return validate_review(bundle, profile=profile, mode=Mode.INSPECT)
