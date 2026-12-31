"""Shared local input semantics for the analytics projections.

A validated match is still private evidence. Its repr omits the underlying
document and file names. Public APIs return only their own closed projections.
"""

from __future__ import annotations

import hashlib
import os
from collections.abc import Iterable, Iterator
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Literal, TypeAlias

from ..core import atomic_io as io
from ..core.errors import InvalidInput, require, service
from ..core.json_io import (
    RECEIPT_BYTES,
    PathArg,
    read_bytes,
    read_object,
    strict_json_loads,
)
from ..core.privacy import unsigned
from .models import InputKind

Profile = Literal["gameplay", "report"]
REPORT_FILES = (
    "match.json",
    "receipt.json",
    "players.parquet",
    "player_rounds.parquet",
    "rounds.parquet",
    "rounds.ndjson",
    "contacts.ndjson",
    "trades.ndjson",
    "signals.ndjson",
    "scoreboard.ndjson",
    "ultimate_events.ndjson",
    "rejections.ndjson",
    "economy.json",
    "economy.ndjson",
    "plants.ndjson",
)
TRADE_MS = 5000


@dataclass(frozen=True, slots=True)
class Match:
    profile: Profile
    document: dict[str, Any] = field(repr=False)
    protected: tuple[Path, ...] = field(default=(), repr=False, compare=False)
    receipt_digest: bytes | None = field(default=None, repr=False, compare=False)

    @property
    def source_kind(self) -> InputKind:
        return InputKind(self.profile)

    @property
    def schema_version(self) -> int:
        return self.document.get("schema_version", 1)

    @property
    def report(self) -> bool:
        return self.profile == "report"


Source: TypeAlias = Match | PathArg | dict[str, Any]


def rows(value: object) -> list[dict]:
    if not isinstance(value, list) or not all(isinstance(item, dict) for item in value):
        raise InvalidInput("expected object rows")
    return value


def optional(doc: dict, name: str) -> list[dict]:
    return [] if doc.get(name) is None else rows(doc[name])


def number(value: object) -> int | None:
    if value is not None and not unsigned(value):
        raise InvalidInput("invalid unsigned value")
    return value


def indexed(items: list[dict], key: str) -> dict[int, dict]:
    result = {}
    for item in rows(items):
        index = number(item[key])
        if not index or index in result:
            raise InvalidInput("invalid or repeated identifier")
        result[index] = item
    return result


def version(doc: dict, *, optional: bool = False) -> None:
    require(
        isinstance(doc, dict) and number(doc.get("schema_version", 1 if optional else None)) == 1,
        "unsupported document version",
    )


def read_economy(path: PathArg, doc: dict) -> list[dict]:
    source = Path(path)
    require(io.is_file(source))
    if source.suffix.lower() in (".ndjson", ".jsonl"):
        return list(io.iter_json_objects(source))
    records = strict_json_loads(read_bytes(source))
    if isinstance(records, dict):
        version(records, optional=True)
        if "build" in records and "replay_build" in doc:
            require(records["build"] == doc["replay_build"], "economy from a different build")
        records = records["round_snapshots"]
    return rows(records)


def report_rows(directory: Path, doc: dict, name: str) -> Iterator[dict]:
    path = directory / (name + ".ndjson")
    values: Iterable[dict]
    if name == "economy" and io.path_lexists(directory / "economy.json"):
        require(not io.path_lexists(path) and doc.get(name) is None)
        values = read_economy(directory / "economy.json", doc)
    elif io.path_lexists(path):
        require(doc.get(name) is None and io.is_file(path))
        values = io.iter_json_objects(path)
    else:
        values = optional(doc, name)
    count = 0
    for item in values:
        count += 1
        yield item
    require(number(doc.get("counts", {}).get(name, count)) == count, "stream length disagreement")


def _verified_report(directory: Path) -> tuple[dict, bytes]:
    receipt_path = directory / "receipt.json"
    require(io.is_file(receipt_path) and not io.is_link(receipt_path))
    raw = read_bytes(receipt_path, limit=RECEIPT_BYTES, compressed=False)
    receipt = strict_json_loads(raw)
    version(receipt)
    require(number(receipt["trade_window_ms"]) == TRADE_MS)
    counts = receipt["counts"]
    require(isinstance(counts, dict))
    require(all(number(counts.get(key, 0)) == 0 for key in ("rejected", "analysis_withheld")))

    def verified(file: str) -> bytes:
        path = directory / file
        require(io.is_file(path) and not io.is_link(path))
        data = read_bytes(path, compressed=False)
        require(hashlib.sha256(data).hexdigest() == receipt["output_sha256"][file], "report digest mismatch")
        return data

    doc = strict_json_loads(verified("match.json"))
    version(doc)
    for name in ("rounds", "contacts", "trades"):
        stream = verified(name + ".ndjson").decode("utf-8-sig")
        records = rows([strict_json_loads(line) for line in stream.split("\n") if line.strip()])
        require(number(counts[name]) == len(records), "receipt count mismatch")
        if name == "rounds":
            for compact, full in zip(rows(doc[name]), records, strict=True):
                for key in ("round_number", "has_played_result", "result", "winning_team", "attacker_team"):
                    require(
                        compact[key] == full[key] and type(compact[key]) is type(full[key]),
                        "round stream disagrees with summary",
                    )
                for key, value in compact.items():
                    full.setdefault(key, value)
        doc[name] = records
    return doc, hashlib.sha256(raw).digest()


def _card_directory(directory: Path) -> dict:
    doc = read_object(directory / "match.json")
    for name in ("rounds", "contacts", "trades"):
        path = directory / (name + ".ndjson")
        if not io.is_file(path):
            continue
        entries = io.iter_json_objects(path)
        if name != "rounds":
            doc[name] = list(entries)
            continue
        for compact, full in zip(optional(doc, name), entries, strict=True):
            require(full.get("round_number") == compact.get("round_number"))
            for key in ("planter_guid", "defuser_guid", "players_at_buy_end", "side_switch_ms"):
                compact.setdefault(key, full.get(key))
    return doc


@service
def load_match(
    source: Source,
    *,
    kind: InputKind | str = InputKind.AUTO,
    profile: Profile | None = None,
    purpose: Literal["analysis", "tactical", "card", "tables"] = "analysis",
) -> Match:
    """Load gameplay, compact match JSON, or a report with its required companions.

    Analysis and tactical metrics verify the core report against its receipt.
    Analysis also reads session companions. Cards can use sparse summaries and
    table export can read older reports and their companions without receipts.
    """
    require(profile in (None, "gameplay", "report") and purpose in ("analysis", "tactical", "card", "tables"))
    requested = InputKind(kind)
    if requested is not InputKind.AUTO:
        require(profile in (None, requested.value))
        profile = "gameplay" if requested is InputKind.GAMEPLAY else "report"
    if isinstance(source, Match):
        require(profile in (None, source.profile))
        return source
    protected: tuple[Path, ...] = ()
    if isinstance(source, dict):
        doc = source
    else:
        path = Path(source)
        if io.is_dir(path):
            require(profile != "gameplay")
            protected = tuple(path / file for file in REPORT_FILES)
            if purpose == "card":
                doc = _card_directory(path)
            elif purpose == "tables":
                doc = read_object(path / "match.json")
                version(doc, optional=True)
                for name in ("contacts", "trades", "economy", "plants"):
                    doc[name] = list(report_rows(path, doc, name))
            else:
                doc, digest = _verified_report(path)
                if purpose == "analysis":
                    for name in ("economy", "plants"):
                        if items := list(report_rows(path, doc, name)):
                            doc[name] = items
                return Match("report", doc, protected, digest)
            return Match("report", doc, protected)
        require(io.is_file(path), "missing document")
        protected = (path,)
        doc = read_object(path)
    if purpose == "card":
        require("rounds" in doc or "players" in doc)
    else:
        version(doc, optional=purpose == "tables")
        require("format" not in doc)
        rows(doc["players"])
        rows(doc["rounds"])
    report = (
        "confirmed_played_rounds" in doc
        or "awarded_unplayed" in doc
        or any("player_state_net_guid" in player for player in optional(doc, "players"))
    )
    detected: Profile = "report" if report else "gameplay"
    require(profile in (None, detected), "incompatible source profile")
    if report and purpose != "card":
        require("deaths" not in doc and "kill_data" not in doc)
        for key in ("contacts", "trades"):
            if key in doc:
                count = len(rows(doc[key]))
                require(number(doc.get("counts", {}).get(key, count)) == count)
    return Match(detected, doc, protected)


def sources(value: Source | Iterable[Source]) -> list[Source]:
    if isinstance(value, (str, os.PathLike, Match, dict)):
        return [value]
    try:
        result = list(value)
    except TypeError:
        raise InvalidInput("missing input") from None
    require(result, "missing input")
    return result
