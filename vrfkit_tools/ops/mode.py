"""Audit scoped mode evidence. Successful verification leaves activation manual."""

from __future__ import annotations

from collections import Counter
from dataclasses import replace
from pathlib import Path
from typing import Literal, TypedDict, cast

from ..core.errors import LimitError, MissingDependency
from ..core.json_io import PathArg, read_bytes, strict_json_loads
from ..core.mode_evidence import (
    CANDIDATES,
    NEGATIVES,
    GameMode,
    Lifetime,
    Refusal,
    authority,
    declarations,
    ensure,
    fields,
    identity,
    items,
    lifetimes,
    number,
    same,
    window,
)
from ..core.mode_timeline import Timeline

MAX_TRACE_BYTES = 64 << 20
_ROLES = ("discovery", "holdout", "control")
_COHORT = ("build", "region", "ruleset", "variant", "settings", "unit", "rules", "identity")
_NEEDS = {
    "Team Deathmatch": ("kills", "assists", "simultaneous", "respawn", "advance"),
    "Deathmatch": ("warmup_reset", "explicit_zero", "kills", "self_or_environment", "respawn"),
    "Escalation": ("kills", "credit", "advance", "weapon_change", "delayed_equip"),
    "Custom": ("modifiers",),
    "Skirmish": ("death",),
}
_BAD_INPUT = (ValueError, KeyError, TypeError, AttributeError, IndexError, OverflowError, RecursionError)


class Population(TypedDict):
    main: Counter[str]
    checkpoints: Counter[str]


class ModeReport(Population):
    status: Literal["observed"]
    mode: str
    build: str
    checkpoints_enabled: bool
    profile_enabled: Literal[False]


class ModeVerdict(Population):
    status: Literal["ready_for_review"]
    candidate: str
    profile_enabled: Literal[False]
    control: Population


def inspect_mode(
    export_dir: PathArg, *, expected: GameMode | str | None = None, require_checkpoints: bool = False
) -> ModeReport:
    """Inspect the class link and sparse writes in each independent export population."""
    from ..core.mode_export import inspect

    ensure(type(require_checkpoints) is bool, "scope")
    try:
        return cast(
            ModeReport, inspect(Path(export_dir), expected=expected, require_checkpoints=require_checkpoints)
        )
    except (Refusal, MissingDependency):
        raise
    except (OSError, *_BAD_INPUT):
        raise Refusal("export") from None


def _inventory(meta: dict) -> list[int]:
    fields(
        meta,
        "header_strings chunks chunk_bytes event_groups event_bytes duration_ms checkpoints",
        "inventory",
    )
    for key in ("header_strings", "chunks", "chunk_bytes", "duration_ms"):
        number(meta[key], minimum=1)
    ensure(bool(number(meta["event_groups"])) == bool(number(meta["event_bytes"])), "inventory")
    starts = [number(t, maximum=meta["duration_ms"]) for t in items(meta["checkpoints"])]
    ensure(len(starts) < meta["chunks"] and sorted(starts) == starts, "checkpoint_order")
    return starts


def _scope(trace: dict, build: str, index: int | None) -> None:
    ensure(build == trace["build"] and same(index, trace["index"]), "scope")


def _parity(stream: dict, build: str, index: int | None) -> dict:
    for reader in ("rust", "python"):
        trace = stream[reader]
        fields(trace, "build index windows outcome refusals", "trace")
        _scope(trace, build, index)
        fields(trace["refusals"], " ".join(NEGATIVES), "negative_controls")
        for count in trace["refusals"].values():
            number(count, minimum=1)
    ensure(same(stream["rust"], stream["python"]), "parity")
    return stream["rust"]


def _challenge(trace: dict, specs: dict, actors: dict[int, Lifetime]) -> int:
    """Independently try each forbidden mutation using a witnessed score window."""
    sample = next(row for row in trace["windows"] if row["op"] == "score")
    actor = sample["actor"]
    life = actors[actor]
    count = 0
    for mutation in NEGATIVES:
        candidate = sample.copy()
        registry = actors
        build = trace["build"]
        match mutation:
            case "wrong_build":
                build += "-other"
            case "neighbor_handle":
                candidate["handle"] ^= 1
            case "changed_crc":
                candidate["crc"] ^= 1
            case "wrong_receiver":
                registry = {**actors, actor: replace(life, receiver=life.receiver + "_other")}
            case "stale_actor":
                registry = {**actors, actor: replace(life, stop=sample["packet"])}
            case "array_shape":
                candidate["shape"] ^= 1
            case "omitted_value":
                candidate["args"] = sample["args"][:-1]
            case "truncated_body":
                candidate["raw"] = sample["raw"][:-2]
        try:
            _scope(trace, build, trace["index"])
            window(candidate, specs, registry)
        except Refusal:
            count += 1
        else:
            raise Refusal("negative_controls")
    return count


class _Discovery:
    """Layout and transmitted enum values for exactly one stream kind."""

    def __init__(self) -> None:
        self.specs: dict[str, dict] = {}
        self.seen: set[tuple[str, int]] = set()

    def record(self, stream: dict) -> None:
        for name, spec in stream["declarations"].items():
            ensure(same(spec, self.specs.setdefault(name, spec)), "unwitnessed_layout")
        self.seen.update((row["op"], row["code"]) for row in stream["rust"]["windows"])


def _trace(
    stream: dict,
    info: dict,
    *,
    index: int | None,
    start_ms: int,
    duration_ms: int,
    witness: _Discovery | None,
) -> Counter[str]:
    fields(stream, "index start identity actors declarations rust python truth", "scope")
    ensure(same(index, stream["index"]) and number(stream["start"]) == start_ms, "scope")
    actors = lifetimes(stream["actors"])
    identity(stream["identity"], actors, info)
    specs = stream["declarations"]
    declarations(specs)
    if witness is not None:
        ensure(all(same(spec, witness.specs.get(op)) for op, spec in specs.items()), "unwitnessed_layout")
    trace = _parity(stream, info["build"], index)
    replay = Timeline(info, snapshot=index is not None)
    time_ms, packet = start_ms, 0
    for row in items(trace["windows"]):
        window(row, specs, actors)
        if witness is not None and (row["op"], row["code"]) not in witness.seen:
            raise Refusal("unwitnessed_code", [row["code"]])
        ensure(time_ms <= row["t"] <= duration_ms and packet <= row["packet"], "clock")
        replay.apply(row)
        time_ms, packet = row["t"], row["packet"]
    counts = replay.compare(trace["outcome"], stream["truth"])
    counts.update(
        streams=1,
        windows=len(trace["windows"]),
        declarations=len(specs),
        negative_refusals=sum(trace["refusals"].values()),
        verifier_refusals=_challenge(trace, specs, actors),
    )
    return counts


def _requirements(candidate: str, counts: Counter[str]) -> None:
    ensure(all(counts[key] for key in _NEEDS[candidate]), "mode_evidence")
    if candidate == "Custom":
        ensure(
            any(counts["modified_" + effect] for effect in ("pause", "restore", "respawn")), "modifier_effect"
        )
    if candidate == "Skirmish":
        ensure(counts["reset"] or counts["respawn"], "mode_evidence")


def _captures(dossier: dict, candidate: str) -> dict[str, dict]:
    by_role = {}
    for capture in items(dossier["captures"], len(_ROLES)):
        fields(capture, "role provenance inventory streams", "capture")
        role = capture["role"]
        ensure(role in _ROLES and role not in by_role, "role")
        authority(capture["provenance"], candidate, role)
        by_role[role] = capture
    ensure(len({c["provenance"]["capture"] for c in by_role.values()}) == len(_ROLES), "duplicate_capture")
    return by_role


def _verify(dossier: dict) -> ModeVerdict:
    fields(dossier, "schema candidate captures")
    ensure(same(dossier["schema"], 1), "schema")
    candidate = dossier["candidate"]
    ensure(candidate in CANDIDATES, "unverified_profile")
    captures = _captures(dossier, candidate)
    origin = captures["discovery"]["provenance"]
    result = ModeVerdict(
        status="ready_for_review",
        candidate=candidate,
        profile_enabled=False,
        main=Counter(),
        checkpoints=Counter(),
        control=Population(main=Counter(), checkpoints=Counter()),
    )
    discovery = {"main": _Discovery(), "checkpoints": _Discovery()}
    main_traces: list[list[dict]] = []
    for role in _ROLES:
        capture = captures[role]
        info, meta = capture["provenance"], capture["inventory"]
        if role != "control" or candidate == "Custom":
            ensure(all(same(origin[k], info[k]) for k in _COHORT), "cohort")
        if candidate == "Custom":
            ensure(info["map"] == origin["map"] and info["units"] == origin["units"], "custom_pair")
        starts = _inventory(meta)
        if role == "holdout":
            ensure(bool(starts) == bool(discovery["checkpoints"].specs), "checkpoint_coverage")
        for ordinal, stream in enumerate(items(capture["streams"], 1 + len(starts))):
            name: Literal["main", "checkpoints"] = "checkpoints" if ordinal else "main"
            counts = _trace(
                stream,
                info,
                index=ordinal - 1 if ordinal else None,
                start_ms=starts[ordinal - 1] if ordinal else 0,
                duration_ms=meta["duration_ms"],
                witness=discovery[name] if role == "holdout" else None,
            )
            if role == "discovery":
                discovery[name].record(stream)
            if ordinal == 0:
                rows = stream["rust"]["windows"]
                ensure(not any(same(rows, other) for other in main_traces), "duplicate_capture")
                main_traces.append(rows)
                if role != "control":
                    _requirements(candidate, counts)
            population = result["control"] if role == "control" else result
            population[name].update(counts)
    finish = {"Team Deathmatch": "score", "Escalation": "stage"}.get(candidate)
    if finish:
        ensure(result["main"]["finish_time"] and result["main"]["finish_" + finish], "finish_coverage")
    return result


def verify_mode(dossier: PathArg | dict[str, object]) -> ModeVerdict:
    """Check an independent candidate holdout and its control without installing a profile."""
    if not isinstance(dossier, dict):
        try:
            payload = read_bytes(dossier, limit=MAX_TRACE_BYTES, compressed=False)
            dossier = strict_json_loads(payload, preserve_negative_zero=True)
        except LimitError:
            raise Refusal("limit") from None
        except (OSError, ValueError, TypeError):
            raise Refusal("input") from None
    try:
        return _verify(dossier)
    except Refusal:
        raise
    except _BAD_INPUT:
        raise Refusal("shape") from None
