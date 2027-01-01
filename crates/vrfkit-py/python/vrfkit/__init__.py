"""Read and stream redacted replay evidence using the native vrfkit engine."""

import json
import os
from dataclasses import dataclass
from typing import Literal, TypeAlias

from . import _native
from ._native import (
    VrfContainerError,
    VrfDecodeError,
    VrfError,
    VrfInputError,
    VrfLimitError,
    VrfUnsupportedVersionError,
    supported_builds,
    supported_routes,
)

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


def _pep440_version(version: str) -> str:
    """Match maturin's spelling of numbered Cargo prereleases."""
    return version.replace("-alpha.", "a").replace("-beta.", "b").replace("-rc.", "rc")


__version__ = _pep440_version(_native.VERSION)
MAX_INPUT_BYTES = _native.MAX_INPUT_BYTES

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
        return "null" if self.net_guid == 0 else "unresolved"


@dataclass(frozen=True, slots=True)
class RoundPhase:
    """Original phase byte, including observations with unknown meaning."""

    wire_value: int

    @property
    def kind(self) -> Literal[
        "reset", "round_start", "buy_phase_end", "unnamed_post_round", "side_switch", "unknown"
    ]:
        match self.wire_value:
            case 2:
                return "reset"
            case 3:
                return "round_start"
            case 4:
                return "buy_phase_end"
            case 5:
                return "unnamed_post_round"
            case 6:
                return "side_switch"
            case _:
                return "unknown"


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


def version():
    """Return the installed distribution's version in Python notation."""
    return __version__


def abi_info():
    """Describe the wheel ABI and linked decoder."""
    return dict(
        binding_api=_native.BINDING_API,
        version=__version__,
        python_abi="cp311-abi3",
        gameplay_version=1,
        timeline_versions=(1, 2),
        vrfview_version=1,
        capabilities=("vrfview", "gzip", "gameplay", "inspect", "validate", "stream_gameplay", "timeline"),
        pending=(),
        supported_builds=supported_builds(),
        max_input_bytes=MAX_INPUT_BYTES,
    )


def _input(source, budget):
    if type(budget) is not int or not 1 <= budget <= MAX_INPUT_BYTES:
        raise VrfInputError("invalid max_input_bytes")
    if type(source) is bytes:
        return source
    if issubclass(type(source), (bytearray, memoryview, bytes)):
        try:
            with memoryview(source) as buffer:
                if buffer.nbytes > budget:
                    raise VrfLimitError("replay processing limit exceeded")
                return buffer.tobytes(order="C")
        except (TypeError, BufferError, ValueError):
            pass
        raise VrfInputError("invalid input buffer")

    # Never chain a path protocol exception. Its message may contain the path.
    try:
        path = str.__str__(os.fsdecode(os.fspath(source)))
        if path and "\x00" not in path:
            return path
    except MemoryError:
        raise
    except Exception:
        pass
    raise VrfInputError("expected replay bytes or a file path")


def _flag(option):
    if type(option) is not bool:
        raise VrfInputError("expected a boolean option")
    return option


def _document(text):
    try:
        return json.loads(text)
    except ValueError:
        # JSONDecodeError retains the entire document.
        pass
    raise VrfDecodeError("invalid replay document")


def inspect_json(source, *, redact_identifiers=True, max_input_bytes=MAX_INPUT_BYTES):
    """Read metadata and chunk extents. Private mode can reveal identifiers."""
    redact = _flag(redact_identifiers)
    data = _input(source, max_input_bytes)
    return _native.inspect_json(data, max_input_bytes, redact)


def inspect(source, *, redact_identifiers=True, max_input_bytes=MAX_INPUT_BYTES):
    """Return the inspection document as a dictionary."""
    text = inspect_json(source, redact_identifiers=redact_identifiers, max_input_bytes=max_input_bytes)
    return _document(text)


def validate(source, *, max_input_bytes=MAX_INPUT_BYTES):
    """Return the main-stream verdict, exit code and block counts."""
    data = _input(source, max_input_bytes)
    return _document(_native.validate_json(data, max_input_bytes))


def gameplay_json(source, *, redact_identifiers=True, max_input_bytes=MAX_INPUT_BYTES):
    """Read gameplay v1 JSON. Both modes omit direct account identifiers."""
    _flag(redact_identifiers)
    return _native.gameplay_json(_input(source, max_input_bytes), max_input_bytes)


def gameplay(source, *, redact_identifiers=True, max_input_bytes=MAX_INPUT_BYTES):
    """Return the finalized gameplay report as a dictionary."""
    text = gameplay_json(source, redact_identifiers=redact_identifiers, max_input_bytes=max_input_bytes)
    return _document(text)


def timeline_json(source, *, categories="all", max_input_bytes=MAX_INPUT_BYTES):
    """Read public main-stream timeline JSON for a preset or comma-separated names.

    "all" selects the original 23 categories (v1). "everything" selects all
    34 categories. Selecting any of the additional histories uses v2.
    """
    if type(categories) is not str or not categories.isascii():
        raise VrfInputError("expected a string of timeline category names")
    return _native.timeline_json(_input(source, max_input_bytes), max_input_bytes, categories)


def timeline(source, *, categories="all", max_input_bytes=MAX_INPUT_BYTES):
    """Return the selected timeline as a dictionary. See timeline_json for presets."""
    return _document(timeline_json(source, categories=categories, max_input_bytes=max_input_bytes))


def _event(ordinal, time_ms, kind, number, killer, victim, character, completed, phase):
    return GameplayEvent(
        ordinal, time_ms, kind,
        round_number=number,
        killer=ActorReference(killer) if killer is not None else None,
        victim=ActorReference(victim) if victim is not None else None,
        character=ActorReference(character) if character is not None else None,
        completed_round=completed,
        phase=RoundPhase(phase) if phase is not None else None,
    )


def stream_gameplay(source, on_event, *, max_input_bytes=MAX_INPUT_BYTES):
    """Call on_event synchronously in source order. Return None from the callback.

    Raising stops decoding immediately. Treat all events as provisional until
    this function returns an EventCounts instance.
    """
    if not callable(on_event):
        raise VrfInputError("on_event must be callable")
    data = _input(source, max_input_bytes)
    return EventCounts(*_native.stream_gameplay(data, max_input_bytes, on_event, _event))


def to_vrfview_bytes(source, *, sample_hz=12, gzip=False, max_input_bytes=MAX_INPUT_BYTES):
    """Return LF-terminated native viewer JSON, optionally as one gzip member."""
    if type(sample_hz) is not int or not 0 <= sample_hz <= 1000:
        raise VrfInputError("sample_hz must be an integer from 0 through 1000")
    compress = _flag(gzip)
    data = _input(source, max_input_bytes)
    return _native.to_vrfview_bytes(data, max_input_bytes, sample_hz, compress)
