"""Use mypy --strict with the wheel installed."""

from pathlib import Path
from typing import Any, assert_type

import vrfkit as sdk


def consume(event: sdk.GameplayEvent) -> None:
    assert_type(event.ordinal, int)
    assert_type(event.time_ms, int)
    assert_type(event.victim, sdk.ActorReference | None)
    assert_type(event.phase, sdk.RoundPhase | None)


def read(path: Path, payload: bytes) -> None:
    assert_type(sdk.version(), str)
    assert_type(sdk.abi_info(), dict[str, Any])
    assert_type(sdk.supported_routes(), tuple[str, ...])
    assert_type(sdk.inspect(path), dict[str, Any])
    assert_type(sdk.inspect_json(payload), str)
    assert_type(sdk.validate(bytearray(payload)), dict[str, Any])
    assert_type(sdk.gameplay(memoryview(payload)), dict[str, Any])
    assert_type(sdk.gameplay_json(path, redact_identifiers=True), str)
    assert_type(sdk.timeline_json(path, categories="gameplay,damage"), str)
    assert_type(sdk.timeline(payload, categories="everything"), dict[str, Any])
    assert_type(sdk.to_vrfview_bytes(path, sample_hz=0, gzip=True), bytes)
    counts = sdk.stream_gameplay(payload, consume, max_input_bytes=sdk.MAX_INPUT_BYTES)
    assert_type(counts, sdk.EventCounts)
    assert_type(counts.emitted, int)
    assert_type(counts.unknown_events, int)
