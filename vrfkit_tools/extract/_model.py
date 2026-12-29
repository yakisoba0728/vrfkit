"""Values returned by producers before any destination is opened."""
from __future__ import annotations

from collections.abc import Iterable, Mapping
from dataclasses import dataclass, field


@dataclass(frozen=True, slots=True)
class Table:
    layout: str
    records: list[dict]
    counts: Mapping = field(default_factory=dict)
    problems: tuple[str, ...] = ()


@dataclass(frozen=True, slots=True)
class Report:
    streams: Mapping[str, Iterable[dict]]
    counts: Mapping
    metadata: Mapping = field(default_factory=dict)
    nested: Mapping[str, Report] = field(default_factory=dict)
    problems: tuple[str, ...] = ()
    stream_sizes: Mapping[str, int] = field(default_factory=dict)
