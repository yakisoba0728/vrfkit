from collections.abc import Callable
from dataclasses import dataclass
from os import PathLike
from typing import Any, Final, Literal, TypeAlias

__all__ = [
    "MAX_INPUT_BYTES",
    "VrfContainerError",
    "VrfDecodeError",
    "VrfError",
    "VrfInputError",
    "VrfLimitError",
    "VrfUnsupportedVersionError",
    "abi_info",
    "gameplay",
    "gameplay_json",
    "inspect",
    "inspect_json",
    "supported_builds",
    "supported_routes",
    "timeline",
    "timeline_json",
    "to_vrfview_bytes",
    "validate",
    "version",
    "ActorReference",
    "RoundPhase",
    "GameplayEvent",
    "EventCounts",
    "stream_gameplay",
]

__version__: Final[str]
MAX_INPUT_BYTES: Final[int]
_Source: TypeAlias = str | PathLike[str] | PathLike[bytes] | bytes | bytearray | memoryview

class VrfError(Exception): ...
class VrfContainerError(VrfError): ...
class VrfDecodeError(VrfError): ...
class VrfInputError(VrfError): ...
class VrfLimitError(VrfError): ...
class VrfUnsupportedVersionError(VrfError): ...

GameplayKind: TypeAlias = Literal[
    "round_started",
    "character_death",
    "spike_planted",
    "spike_defused",
    "spike_exploded",
    "character_ultimate_used",
    "switch_teams",
    "round_phase_observed",
]


@dataclass(frozen=True, slots=True)
class ActorReference:
    """Replay-local actor NetGUID. Zero denotes a null reference."""

    net_guid: int

    @property
    def status(self) -> Literal["null", "unresolved"]:
        ...


@dataclass(frozen=True, slots=True)
class RoundPhase:
    """Original phase byte, including observations with unknown meaning."""

    wire_value: int

    @property
    def kind(self) -> Literal[
        "reset", "round_start", "buy_phase_end", "unnamed_post_round", "side_switch", "unknown"
    ]:
        ...


@dataclass(frozen=True, slots=True, weakref_slot=True)
class GameplayEvent:
    """One provisional observation in source order."""

    ordinal: int
    time_ms: int
    kind: GameplayKind
    round_number: int | None = None
    killer: ActorReference | None = None
    victim: ActorReference | None = None
    character: ActorReference | None = None
    completed_round: int | None = None
    phase: RoundPhase | None = None


@dataclass(frozen=True, slots=True)
class EventCounts:
    """Unknown phases are emitted. Unknown native groups are counted separately."""

    emitted: int = 0
    round_started: int = 0
    character_death: int = 0
    spike_planted: int = 0
    spike_defused: int = 0
    spike_exploded: int = 0
    character_ultimate_used: int = 0
    switch_teams: int = 0
    round_phase_observed: int = 0
    unknown_events: int = 0
    unknown_phases: int = 0

def abi_info() -> dict[str, Any]: ...
def version() -> str: ...
def supported_builds() -> tuple[str, ...]: ...
def supported_routes() -> tuple[str, ...]: ...
def inspect_json(
    source: _Source, *, redact_identifiers: bool = ..., max_input_bytes: int = ...
) -> str: ...
def inspect(
    source: _Source, *, redact_identifiers: bool = ..., max_input_bytes: int = ...
) -> dict[str, Any]: ...
def validate(source: _Source, *, max_input_bytes: int = ...) -> dict[str, Any]: ...
def gameplay_json(
    source: _Source, *, redact_identifiers: bool = ..., max_input_bytes: int = ...
) -> str: ...
def gameplay(
    source: _Source, *, redact_identifiers: bool = ..., max_input_bytes: int = ...
) -> dict[str, Any]: ...
def timeline_json(
    source: _Source, *, categories: str = ..., max_input_bytes: int = ...
) -> str: ...
def timeline(
    source: _Source, *, categories: str = ..., max_input_bytes: int = ...
) -> dict[str, Any]: ...
def stream_gameplay(
    source: _Source,
    on_event: Callable[[GameplayEvent], None],
    *,
    max_input_bytes: int = ...,
) -> EventCounts: ...
def to_vrfview_bytes(
    source: _Source, *, sample_hz: int = ..., gzip: bool = ..., max_input_bytes: int = ...
) -> bytes: ...
