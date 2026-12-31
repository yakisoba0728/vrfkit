"""Frozen analysis options and JSON projections with no local path fields."""

from __future__ import annotations

from dataclasses import dataclass, field
from enum import StrEnum
from pathlib import Path
from typing import Any, Generic, Literal, NotRequired, TypedDict, TypeVar

from ..core.errors import UsageError
from ..core.json_io import PathArg


class InputKind(StrEnum):
    AUTO = "auto"
    GAMEPLAY = "gameplay"
    REPORT = "report"


class Language(StrEnum):
    EN = "en"
    KO = "ko"


class CardFormat(StrEnum):
    MARKDOWN = "markdown"
    HTML = "html"
    ANSI = "ansi"
    JSON = "json"


class TableFormat(StrEnum):
    SQLITE = "sqlite"
    CSV = "csv"
    NDJSON = "ndjson"


@dataclass(frozen=True, slots=True, kw_only=True)
class AggregateOptions:
    """Use one-based entries such as 1=Blue for explicit team selection."""

    teams: tuple[str, ...] = ()
    role: Literal["attack", "defense", "both"] = "both"
    metrics: tuple[str, ...] | None = None
    format: Literal["aggregate", "compare"] = "aggregate"
    duplicates: Literal["collapse", "error"] = "collapse"

    def __post_init__(self) -> None:
        for value in (self.teams, self.metrics):
            if value is not None and (type(value) is not tuple or not all(type(x) is str for x in value)):
                raise UsageError


@dataclass(frozen=True, slots=True, kw_only=True)
class MapOptions:
    bin_cm: float = 200.0
    top_k: int = 5
    side: Literal["attack", "defense"] | None = None
    round_phase: Literal["buy", "live", "post", "pre-plant", "post-plant"] | None = None
    map_name: str | None = None


@dataclass(frozen=True, slots=True, kw_only=True)
class TableDestination:
    format: TableFormat | str
    output_file: PathArg | None = field(default=None, repr=False)
    output_dir: PathArg | None = field(default=None, repr=False)

    def __post_init__(self) -> None:
        try:
            kind = TableFormat(self.format)
            object.__setattr__(self, "format", kind)
            if kind is TableFormat.SQLITE and self.output_file is not None and self.output_dir is None:
                object.__setattr__(self, "output_file", Path(self.output_file))
            elif kind is not TableFormat.SQLITE and self.output_dir is not None and self.output_file is None:
                object.__setattr__(self, "output_dir", Path(self.output_dir))
            else:
                raise UsageError
        except (TypeError, ValueError):
            raise UsageError from None

    @property
    def path(self) -> Path:
        destination = self.output_file if self.output_file is not None else self.output_dir
        if destination is None:
            raise UsageError
        return Path(destination)


@dataclass(frozen=True, slots=True, kw_only=True)
class SessionOptions:
    language: Language | str = Language.EN
    csv: bool = False
    ndjson: bool = False
    baseline: tuple[PathArg, ...] = field(default=(), repr=False)

    def __post_init__(self) -> None:
        if type(self.csv) is not bool or type(self.ndjson) is not bool or type(self.baseline) is not tuple:
            raise UsageError
        try:
            object.__setattr__(self, "language", Language(self.language))
            object.__setattr__(self, "baseline", tuple(Path(p) for p in self.baseline))
        except (TypeError, ValueError):
            raise UsageError from None


T = TypeVar("T")


@dataclass(frozen=True, slots=True)
class Artifact(Generic[T]):
    """The JSON projection is safe to serialize. Local publication paths stay separate."""

    value: T
    paths: tuple[Path, ...] = field(repr=False)
    warnings: tuple[str, ...] = ()


class Rate(TypedDict):
    observed: int | float
    eligible: int
    unknown: int
    excluded: NotRequired[int]
    pct: NotRequired[float | None]


class Cell(Rate):
    build: str
    role: str
    key: str
    candidates: int
    measure: Literal["rate"]
    unit: Literal["team_round"]
    reasons: dict[str, int]


class AggregateReport(TypedDict):
    schema: Literal["vrfkit.aggregate", "vrfkit.compare"]
    version: Literal[1]
    definitions: Literal[1]
    profile: Literal["match_report_v1", "gameplay_v1"]
    perspective: NotRequired[Literal["role_population", "selected_team"]]
    totals: NotRequired[dict[str, int]]
    cells: NotRequired[list[Cell]]
    scope: NotRequired[dict[str, str]]
    build: NotRequired[str]
    metrics: NotRequired[dict[str, Rate]]


class Opening(Rate):
    fk: int
    fd: int
    fk_pct: float | None


class Participant(TypedDict):
    id: str
    team: NotRequired[str | None]
    kast: dict[str, Any]
    adr: dict[str, int | float | None]
    hs: Rate
    fatal_hs: Rate
    opening: dict[str, Opening]
    multi_kills: dict[str, int]
    clutches: dict[str, Rate | int]
    economy: dict[str, Rate]
    sides: dict[str, Rate]
    sites: dict[str, dict[str, Rate]]


class TacticalMatch(TypedDict):
    source: Literal["gameplay", "match_report"]
    rounds: Rate
    players: list[Participant]
    teams: list[Participant]


class TacticalReport(TypedDict):
    schema: Literal["vrfkit.tactical_metrics"]
    schema_version: Literal[1]
    definitions: list[str]
    matches: list[TacticalMatch]


class Card(TypedDict):
    lang: str
    title: str
    confirmed: dict[str, int]
    awarded: dict[str, int]
    unknown: int
    strips: dict[str, list[str]]
    legend: str
    trends: dict[str, Any]
    players: list[dict[str, Any]]
    rounds: list[dict[str, Any]]
    unplaced: list[dict[str, Any]]


class TableManifest(TypedDict):
    schema_version: Literal[1]
    format: str
    tables: list[str]
    row_counts: dict[str, int]


class Difference(TypedDict):
    field: str
    baseline: NotRequired[int | float | str | bool | None]
    candidate: NotRequired[int | float | str | bool | None]
    delta: NotRequired[int | float]
    max_abs_delta: NotRequired[int | float]


class DiffReport(TypedDict):
    kind: Literal["gameplay", "match-report", "vrfview"]
    equivalent: bool
    differences: list[Difference]
    max_deltas: dict[str, int | float]


class Locations(TypedDict):
    located: int
    unlocated: int
    excluded: int
    centroid_cm: list[float] | None


class Layer(Locations):
    occupied: int
    cells: list[dict[str, int]]
    hotspots: list[dict[str, int]]


class MapReport(TypedDict):
    format: Literal["vrfkit.map_analytics"]
    version: Literal[1]
    map: str | None
    inputs: int
    rounds: int
    bin_cm: float
    side: str | None
    round_phase: str | None
    layers: dict[str, Layer]
    sites: dict[str, Locations]


class SessionManifest(TypedDict):
    schema: Literal["vrfkit.session_analytics"]
    schema_version: Literal[1]
    language: str
    matches: int
    profiles: list[str]
    economy_rows: int
    heatmaps: int
    comparison: bool
    csv: bool
    ndjson: bool
    anonymous: Literal[True]
