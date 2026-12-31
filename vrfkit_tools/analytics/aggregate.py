"""Pool verified counts by exact build, side and evidenced opportunity."""

from __future__ import annotations

import hashlib
import hmac
import os
import re
import stat
import tempfile
from collections import Counter
from collections.abc import Container, Iterable, Mapping, Sequence
from contextlib import closing, contextmanager
from fractions import Fraction
from pathlib import Path
from typing import cast

from ..core import atomic_io as io
from ..core.domain_report import package_hashes, source_files
from ..core.errors import (
    ConflictError,
    InputOutputError,
    LimitError,
    UsageError,
    check_limit,
)
from ..core.json_io import PathArg, same_json, strict_json_loads
from . import aggregate_report as reports
from . import schema
from .aggregate_input import (
    MAX_COUNT,
    MAX_ROWS,
    Recording,
    Round,
    array,
    canonical,
    check,
    counts,
    exact,
    gameplay,
    gameplay_identity,
    uint,
)
from .inputs import Match
from .models import AggregateOptions, AggregateReport
from .schema import REASONS, ROLES, TOTALS

MAX_DOCUMENT = 64 << 20
MAX_RECORD = 16 << 20
MAX_INPUT = 8 << 30
MAX_INPUTS = 4096
MAX_DEPTH = 64
# Reviewed LF and CRLF source closures of the frozen confirmed-result producer.
REPORT_SOURCE = "849b2eefcd1d3cadf0737ea7a84e004a61abe772e593f74dbfe63d91a07dd355"
REPORT_SOURCES = frozenset(
    (REPORT_SOURCE, "01fd839d18a4e2f1c223a70a71fb87be76e1c9c6e07581cb73bb0f0985c1b5ff")
)


class _InstalledSources:
    """Check full package receipts first. Discover older scoped receipts on demand."""

    def __init__(self, producers: list[Path]):
        self.pending = producers
        self.allowed = set(REPORT_SOURCES)
        self.allowed.add(hashlib.sha256(canonical(package_hashes(io.PACKAGE))).hexdigest())

    def __contains__(self, digest: object) -> bool:
        while digest not in self.allowed and self.pending:
            producer = self.pending.pop()
            closure = io.source_hashes(source_files(producer, root=io.PACKAGE))
            self.allowed.add(hashlib.sha256(canonical(closure)).hexdigest())
        return digest in self.allowed


def _source_digests() -> Container[str]:
    folder = io.PACKAGE / "extract"
    producers = [folder / name for name in ("_match_report.py", "match_report.py") if io.is_file(folder / name)]
    return _InstalledSources(producers) if producers else REPORT_SOURCES


def _check_values(doc):
    stack = [(doc, 0)]
    while stack:
        value, depth = stack.pop()
        if type(value) is int:
            check(abs(value) <= MAX_COUNT)
        elif isinstance(value, str):
            value.encode("utf-8")
        elif isinstance(value, (dict, list)):
            check_limit(depth < MAX_DEPTH)
            if isinstance(value, dict):
                for k in value:
                    k.encode("utf-8")
                value = value.values()
            else:
                check_limit(len(value) <= MAX_ROWS)
            stack.extend((item, depth + 1) for item in value)


def parse(data: bytes) -> dict:
    try:
        doc = strict_json_loads(data, ConflictError, reject_underflow=True)
    except ConflictError as exc:
        if str(exc) == "JSON nesting is too deep":
            raise LimitError from None
        raise
    check(isinstance(doc, dict))
    _check_values(doc)
    return doc


def _fingerprint(secret: bytes, domain: bytes, value: bytes) -> bytes:
    # Session-local equality only. No source digests are written to public results.
    return hmac.digest(secret, domain + b"\0" + value, "sha256")


def _stamp(info):
    return info.st_dev, info.st_ino, info.st_size, info.st_mtime_ns, info.st_ctime_ns


@contextmanager
def _regular(path: Path):
    info = path.lstat()
    check(stat.S_ISREG(info.st_mode) and not io.is_link(path))
    flags = getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0)
    with open(path, "rb", opener=lambda name, mode: os.open(name, mode | flags)) as handle:
        actual = os.fstat(handle.fileno())
        check(stat.S_ISREG(actual.st_mode) and actual.st_size == info.st_size)
        if os.name == "posix":
            check(_stamp(info) == _stamp(actual))
        yield handle, info
        check(_stamp(path.lstat()) == _stamp(info))


class _Snapshot:
    def __init__(self, checks):
        self.checks = checks
        self.bytes = self.rows = 0

    @contextmanager
    def member(self, path, expected=None):
        with _regular(path) as (stream, info):
            self.bytes += info.st_size
            check_limit(self.bytes <= MAX_INPUT)
            digest = hashlib.sha256()
            yield stream, digest, info.st_size
            check(stream.tell() == info.st_size and (expected is None or digest.hexdigest() == expected))
            self.checks.append((path, _stamp(info), digest.digest()))

    def document(self, path, expected=None):
        with self.member(path, expected) as (stream, digest, size):
            check_limit(size <= MAX_DOCUMENT)
            data = stream.read(size + 1)
            check(len(data) == size)
            digest.update(data)
            return parse(data)

    def records(self, path, expected):
        with self.member(path, expected) as (stream, digest, _):
            while line := stream.readline(MAX_RECORD + 1):
                self.rows += 1
                check_limit(self.rows <= MAX_ROWS and len(line) <= MAX_RECORD)
                digest.update(line)
                yield parse(line)

    def opaque(self, path, expected):
        with self.member(path, expected) as (stream, digest, size):
            check(size > 0)
            while chunk := stream.read(1 << 20):
                digest.update(chunk)
                check_limit(stream.tell() <= MAX_INPUT)


def unchanged(checks):
    for path, stamp, digest in checks:
        with _regular(path) as (stream, info):
            check(_stamp(info) == stamp)
            remaining = info.st_size
            actual = hashlib.sha256()
            while remaining:
                chunk = stream.read(min(remaining, 1 << 20))
                check(chunk)
                actual.update(chunk)
                remaining -= len(chunk)
            check(actual.digest() == digest)
    check(all(_stamp(path.lstat()) == stamp for path, stamp, _ in checks))


def _report(path: Path, snapshot: _Snapshot, secret: bytes, allowed: Container[str], digest: bytes | None):
    check(stat.S_ISDIR(path.lstat().st_mode) and not io.is_link(path))
    receipt = snapshot.document(path / "receipt.json", digest.hex() if digest is not None else None)
    match = Recording(reports.receipt_info(receipt, source_digests=allowed))
    digests = receipt["output_sha256"]
    doc = snapshot.document(path / "match.json", digests["match.json"])
    compact = reports.summary(doc, receipt)
    match.totals["unstarted_awards"] = doc["awarded_unplayed"]
    key = _fingerprint(secret, b"report", canonical(receipt["input_sha256_before"]))
    content = hashlib.sha256(canonical({k: v for k, v in receipt.items() if k != "output_sha256"}))
    content.update(canonical(doc))

    def records(name):
        filename = name + ".ndjson"
        content.update((name + "\n").encode())
        count = 0
        with closing(snapshot.records(path / filename, digests[filename])) as stream:
            for row in stream:
                count += 1
                content.update(canonical(row) + b"\n")
                yield row
        check(count == receipt["counts"][name])

    events: set[int] = set()
    with closing(records("rounds")) as stream:
        phases = reports.rounds(stream, compact, match, receipt, events)
    reports.validate_teams(doc)
    for name in schema.STREAMS[1:]:
        with closing(records(name)) as stream:
            reports.check_stream(name, stream, receipt, events, phases)
    for name in schema.TABLES:
        snapshot.opaque(path / name, digests[name])
        content.update(bytes.fromhex(digests[name]))
    return match, key, _fingerprint(secret, b"evidence", content.digest())


def _plant(match: Recording, r: Round):
    if not match.witness:
        return "unsupported"
    if match.objective_loss:
        return "source_loss"
    if r.buy_ms is None or r.post_ms is None:
        return "missing_window"
    if r.plant_ms is None:
        return "missing_objective" if r.plant_hint else False
    return True if r.buy_ms <= r.plant_ms <= r.post_ms else "ambiguous"


def _retake(r: Round):
    if r.defuse_ms is not None and r.explode_ms is not None:
        return "ambiguous"
    plant = r.plant_ms
    if plant is None:
        return "missing_objective"
    if any(clock is not None and clock <= plant for clock in (r.defuse_ms, r.explode_ms)):
        return "ambiguous"
    if r.attack_won:
        return False if r.defuse_ms is None and r.result in ("elimination", "detonate") else "ambiguous"
    if r.explode_ms is not None or r.result == "detonate":
        return "ambiguous"
    if r.defuse_ms is None:
        return "missing_terminal"
    return True if r.result == "defuse" else "ambiguous"


def _outcome(r: Round, role: str, key: str, plant):
    if key == "win":
        return r.attack_won == (role == "attack")
    if key == "plant":
        return plant
    if plant is not True:
        return None if plant is False else plant
    if key == "post_plant":
        return r.attack_won
    if key == "retake":
        return _retake(r)
    check(key == "half")
    return "missing_section" if r.half is None else r.half


def _pool(cells: dict, match: Recording, team: str | None, selections: list) -> None:
    for role, key in selections:
        cell = cells.setdefault(
            (match.build, role, key),
            {
                "build": match.build,
                "role": role,
                "key": key,
                "measure": "rate",
                "unit": "team_round",
                "candidates": 0,
                "eligible": 0,
                "observed": 0,
                "unknown": 0,
                "excluded": 0,
                "reasons": Counter(),
            },
        )
        for row in match.rounds:
            if team and (row.attacker == team) != (role == "attack"):
                continue
            cell["candidates"] += 1
            outcome = _outcome(row, role, key, _plant(match, row))
            if outcome is None:
                cell["excluded"] += 1
            elif type(outcome) is bool:
                cell["eligible"] += 1
                cell["observed"] += outcome
            else:
                cell["unknown"] += 1
                cell["reasons"][outcome] += 1


def percentage(metric: dict) -> Fraction | None:
    n, d = uint(metric["observed"]), uint(metric["eligible"])
    check(n <= d)
    return Fraction(100 * n, d) if d else None


def delta(a: dict, b: dict, key: str) -> Fraction | None:
    for doc in (a, b):
        verify_output(doc)
        check(doc["schema"] == "vrfkit.compare" and key in doc["metrics"])
    check(all(a[name] == b[name] for name in ("build", "profile", "scope")))
    left, right = percentage(a["metrics"][key]), percentage(b["metrics"][key])
    return None if left is None or right is None else right - left


def verify_output(doc: dict) -> None:
    """Independently validate the portable vocabulary, totals, denominators and sorting."""
    common = ("schema", "version", "definitions", "profile")
    rates = ("observed", "eligible", "unknown")
    perspectives = ("role_population", "selected_team")
    check(uint(doc["version"]) == uint(doc["definitions"]) == 1)
    check(doc["profile"] in ("gameplay_v1", "match_report_v1"))
    if doc["schema"] == "vrfkit.compare":
        exact(doc, (*common, "build", "scope", "metrics"))
        exact(doc["scope"], ("perspective", "role"))
        check(doc["build"] in schema.BUILDS.values() and doc["scope"]["perspective"] in perspectives)
        role = doc["scope"]["role"]
        check(role in ROLES)
        metrics = doc["metrics"]
        check(isinstance(metrics, dict) and metrics and metrics.keys() <= set(ROLES[role]))
        for rate in metrics.values():
            counts(rate, rates)
            percentage(rate)
        return
    exact(doc, (*common, "perspective", "cells", "totals"))
    check(doc["schema"] == "vrfkit.aggregate" and doc["perspective"] in perspectives)
    totals = doc["totals"]
    counts(totals, TOTALS)
    check(totals["supplied"] == totals["distinct"] + totals["duplicates"])
    check(
        totals["starts"]
        == sum(totals[k] for k in ("confirmed", "started_awards", "unknown_results", "other_exclusions"))
    )
    check(array(doc["cells"]))
    previous = None
    for cell in doc["cells"]:
        exact(cell, ("build", "role", "key", "measure", "unit", "reasons", "candidates", "excluded", *rates))
        order = cell["build"], cell["role"], cell["key"]
        check(previous is None or previous < order)
        previous = order
        check(cell["build"] in schema.BUILDS.values() and cell["key"] in ROLES.get(cell["role"], ()))
        check(cell["measure"] == "rate" and cell["unit"] == "team_round")
        for field in (*rates, "candidates", "excluded"):
            uint(cell[field])
        check(
            cell["eligible"] + cell["unknown"] + cell["excluded"] == cell["candidates"] <= totals["confirmed"]
        )
        percentage(cell)
        reasons = cell["reasons"]
        check(isinstance(reasons, dict) and reasons.keys() <= REASONS)
        check(all(uint(n) > 0 for n in reasons.values()) and sum(reasons.values()) == cell["unknown"])


def _compare(doc: dict) -> dict:
    cells, totals = doc["cells"], doc["totals"]
    build, role = cells[0]["build"], cells[0]["role"]
    metrics = {}
    for cell in cells:
        if cell["build"] != build or cell["role"] != role:
            raise UsageError
        metrics[cell["key"]] = {
            "observed": cell["observed"],
            "eligible": cell["eligible"],
            "unknown": cell["unknown"] + totals["unknown_results"] + totals["other_exclusions"],
        }
    return {
        "schema": "vrfkit.compare",
        "version": 1,
        "definitions": 1,
        "profile": doc["profile"],
        "build": build,
        "scope": {"perspective": doc["perspective"], "role": role},
        "metrics": metrics,
    }


def publish(destination: Path, result: dict, checks) -> None:
    verify_output(result)
    payload = canonical(result) + b"\n"
    if result["schema"] == "vrfkit.compare":
        check_limit(len(payload) <= 16 << 10)
    fd, name = tempfile.mkstemp(dir=destination.parent, prefix=".aggregate-")
    created = None
    try:
        with os.fdopen(fd, "w+b") as output:
            created = os.fstat(fd) if os.name == "posix" else os.lstat(name)
            output.write(payload)
            output.flush()
            os.fsync(output.fileno())
            info = os.lstat(name)
            if os.name == "posix":
                check(os.path.samestat(info, os.fstat(output.fileno())))
            unchanged(checks)
            output.seek(0)
            data = output.read(len(payload) + 1)
            check(data == payload)
            verify_output(parse(data))
            check(_stamp(info) == _stamp(os.lstat(name)))
        check(os.path.samestat(created, os.lstat(name)))
        os.link(name, destination)
    finally:
        if created is not None:
            io.discard_temporary(Path(name), created)


def _options(paths, profile, output, teams, role, metrics, format, duplicates):
    if (
        not paths
        or profile not in ("gameplay", "report")
        or role not in (*ROLES, "both")
        or format not in ("aggregate", "compare")
        or duplicates not in ("collapse", "error")
        or format == "compare"
        and role == "both"
    ):
        raise UsageError
    check_limit(len(paths) <= MAX_INPUTS)
    selected = {}
    if isinstance(teams, Mapping):
        teams = [f"{key}={value}" for key, value in teams.items()]
    for token in teams:
        entry = re.fullmatch("([1-9][0-9]{0,3})=(Blue|Red)", token)
        if not entry or int(entry[1]) in selected or int(entry[1]) > len(paths):
            raise UsageError
        selected[int(entry[1])] = entry[2]
    if selected and len(selected) != len(paths):
        raise UsageError
    if isinstance(metrics, str):
        metrics = metrics.split(",")
    selection = [
        (side, key)
        for side, keys in ROLES.items()
        if role in (side, "both")
        for key in keys
        if metrics is None or key in metrics
    ]
    if (
        not selection
        or metrics is not None
        and (len(set(metrics)) != len(metrics) or set(metrics) != {key for _, key in selection})
    ):
        raise UsageError
    for path in paths + ([] if output is None else [output]):
        if path is None:
            continue
        if (
            re.match(r"^[a-zA-Z][a-zA-Z0-9+.-]+:", str(path))
            or path.as_posix().startswith("//")
            or path.suffix.lower() in (".vrf", ".replay")
        ):
            raise UsageError
        if os.name == "nt" and (
            os.path.isreserved(path) if hasattr(os.path, "isreserved") else path.is_reserved()
        ):
            raise UsageError
    if output is None:
        return selected, selection, None
    if output == Path("-") or not output.name:
        raise UsageError
    destination = output.parent.resolve(strict=True) / output.name
    for path in paths:
        if path is None:
            continue
        source = path.resolve()
        if destination == source or profile == "report" and source in destination.parents:
            raise UsageError
    if io.path_lexists(destination):
        raise FileExistsError
    return selected, selection, destination


def aggregate_matches(
    source: PathArg | Match | Iterable[PathArg | Match],
    *,
    options: AggregateOptions | None = None,
    profile: str | None = None,
    output: PathArg | None = None,
    teams: Sequence[str] | Mapping[int, str] = (),
    role: str = "both",
    metrics: Sequence[str] | str | None = None,
    format: str = "aggregate",
    duplicates: str = "collapse",
) -> AggregateReport:
    """Pool validated evidence. File-backed matches must still agree with their original source."""
    try:
        if options is not None:
            if (
                type(options) is not AggregateOptions
                or teams
                or role != "both"
                or metrics is not None
                or format != "aggregate"
                or duplicates != "collapse"
            ):
                raise UsageError
            role, metrics, teams = options.role, options.metrics, options.teams
            format, duplicates = options.format, options.duplicates
        items = [source] if isinstance(source, (str, os.PathLike, Match)) else source
        paths: list[Path | None] = []
        loaded: dict[int, Match] = {}
        for slot, item in enumerate(items, 1):
            check_limit(slot <= MAX_INPUTS)
            if isinstance(item, Match):
                if profile is None:
                    profile = item.profile
                check(profile == item.profile)
                loaded[slot] = item
                if item.report:
                    check(item.protected and item.receipt_digest is not None)
                    paths.append(item.protected[0].parent)
                else:
                    paths.append(item.protected[0] if item.protected else None)
            else:
                path = Path(item)
                if profile is None:
                    profile = "report" if io.is_dir(path) else "gameplay"
                paths.append(path)
        selected, selection, destination = _options(
            paths,
            profile,
            None if output is None else Path(output),
            teams,
            role,
            metrics,
            format,
            duplicates,
        )
        secret = os.urandom(32)
        checks: list[tuple[Path, tuple, bytes]] = []
        seen: dict[bytes, tuple[str | None, bytes]] = {}
        cells: dict[tuple[str, str, str], dict] = {}
        totals = Counter(dict.fromkeys(TOTALS, 0))
        totals["supplied"] = len(paths)
        allowed = _source_digests() if profile == "report" else frozenset()
        for slot, source_path in enumerate(paths, 1):
            snapshot = _Snapshot(checks)
            model = loaded.get(slot)
            if profile == "gameplay":
                if source_path is None:
                    if model is None:
                        raise ConflictError
                    doc = model.document
                else:
                    doc = snapshot.document(source_path)
                if model is not None:
                    _check_values(model.document)
                if model is not None and source_path is not None:
                    check(same_json(doc, model.document))
                recording = gameplay(doc)
                encoding = gameplay_identity(doc)
                check_limit(len(encoding) <= MAX_DOCUMENT)
                key = evidence = _fingerprint(secret, b"gameplay", encoding)
                del doc, encoding
            else:
                digest = model.receipt_digest if model is not None else None
                if source_path is None:
                    raise ConflictError
                recording, key, evidence = _report(source_path, snapshot, secret, allowed, digest)
            team = selected.get(slot)
            if key in seen:
                check(duplicates == "collapse" and seen[key] == (team, evidence))
                totals["duplicates"] += 1
                continue
            seen[key] = team, evidence
            totals["distinct"] += 1
            totals.update(recording.totals)
            _pool(cells, recording, team, selection)
        summary = {
            "schema": "vrfkit.aggregate",
            "version": 1,
            "definitions": 1,
            "profile": "gameplay_v1" if profile == "gameplay" else "match_report_v1",
            "perspective": "selected_team" if selected else "role_population",
            "totals": totals,
            "cells": [cells[key] for key in sorted(cells)],
        }
        verify_output(summary)
        result = _compare(summary) if format == "compare" else summary
        if destination is not None:
            publish(destination, result, checks)
        else:
            unchanged(checks)
            verify_output(result)
        return cast(AggregateReport, result)
    except (UsageError, ConflictError, LimitError):
        raise
    except (MemoryError, RecursionError):
        raise LimitError from None
    except (OSError, RuntimeError):
        raise InputOutputError from None
    except (ValueError, TypeError, AttributeError, LookupError, ArithmeticError):
        raise ConflictError from None
