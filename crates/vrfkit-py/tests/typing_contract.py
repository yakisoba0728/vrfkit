# SPDX-License-Identifier: Apache-2.0
"""Static consumer of the installed PEP 561 package."""

from pathlib import Path
from typing import Any, assert_type

import vrfkit


def check(source: Path, content: bytes) -> None:
    assert_type(vrfkit.version(), str)
    assert_type(vrfkit.supported_routes(), tuple[str, ...])
    assert_type(vrfkit.abi_info(), dict[str, Any])
    assert_type(vrfkit.to_vrfview_bytes(source, sample_hz=0, gzip=True), bytes)
    assert_type(vrfkit.inspect_json(content, max_input_bytes=1234), str)
    assert_type(vrfkit.inspect(memoryview(content)), dict[str, Any])
    assert_type(vrfkit.gameplay(bytearray(content)), dict[str, Any])
    assert_type(vrfkit.gameplay_json(content, redact_identifiers=True), str)
    assert_type(vrfkit.validate(source), dict[str, Any])
