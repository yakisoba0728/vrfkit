# SPDX-License-Identifier: Apache-2.0
"""In-process replay decoding with redacted defaults."""

import json as _json
import os as _os

from . import _native
from ._native import (
    VrfContainerError,
    VrfDecodeError,
    VrfError,
    VrfInputError,
    VrfLimitError,
    VrfUnsupportedVersionError,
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
    "supported_routes",
    "to_vrfview_bytes",
    "validate",
    "version",
]

MAX_INPUT_BYTES = _native.MAX_INPUT_BYTES
__version__ = _native.VERSION.replace("-alpha.", "a")


def version():
    """Return the Python distribution version."""
    return __version__


def abi_info():
    """Return a fresh description of this binding and the linked reader."""
    return {
        "binding_api": _native.BINDING_API,
        "version": version(),
        "python_abi": "cp311-abi3",
        "vrfview_version": 1,
        "gameplay_version": 1,
        "capabilities": ("vrfview", "gzip", "gameplay", "inspect", "validate"),
        "supported_builds": _native.supported_builds(),
        "max_input_bytes": MAX_INPUT_BYTES,
    }


def _parse(text):
    try:
        return _json.loads(text)
    except ValueError:
        # JSONDecodeError retains its input document.
        pass
    raise VrfDecodeError("invalid replay document")


def _boolean(value):
    if type(value) is not bool:
        raise VrfInputError("expected a boolean option")


def _source(source, limit):
    if type(limit) is not int or not 0 < limit <= MAX_INPUT_BYTES:
        raise VrfInputError("invalid max_input_bytes")
    if type(source) is bytes:
        # Rust checks the true length while borrowing the immutable buffer.
        return source
    if issubclass(type(source), (bytes, bytearray, memoryview)):
        try:
            with memoryview(source) as view:
                if view.nbytes > limit:
                    raise VrfLimitError("replay processing limit exceeded")
                return view.tobytes()
        except (BufferError, ValueError, TypeError):
            pass
        raise VrfInputError("invalid input buffer")
    try:
        path = _os.fspath(source)
        if isinstance(path, bytes):
            path = _os.fsdecode(path)
        path = str.__str__(path)
        if path and "\x00" not in path:
            return path
    except MemoryError:
        raise
    except Exception:  # noqa: BLE001, S110
        # Discard protocol errors before raising, including their context.
        pass
    raise VrfInputError("expected replay bytes or a file path")


def to_vrfview_bytes(
    source, *, sample_hz=12, gzip=False, max_input_bytes=MAX_INPUT_BYTES
):
    """Return a redacted vrfview v1 document ending in LF, optionally gzipped."""
    if type(sample_hz) is not int or not 0 <= sample_hz <= 1000:
        raise VrfInputError("sample_hz must be an integer from 0 through 1000")
    _boolean(gzip)
    return _native.to_vrfview_bytes(
        _source(source, max_input_bytes), max_input_bytes, sample_hz, gzip
    )


def gameplay_json(source, *, redact_identifiers=True, max_input_bytes=MAX_INPUT_BYTES):
    """Return CLI gameplay v1 JSON. Both modes omit account and session IDs."""
    _boolean(redact_identifiers)
    return _native.gameplay_json(_source(source, max_input_bytes), max_input_bytes)


def gameplay(source, *, redact_identifiers=True, max_input_bytes=MAX_INPUT_BYTES):
    """Parse the gameplay v1 report into a dictionary."""
    return _parse(
        gameplay_json(
            source,
            redact_identifiers=redact_identifiers,
            max_input_bytes=max_input_bytes,
        )
    )


def inspect_json(source, *, redact_identifiers=True, max_input_bytes=MAX_INPUT_BYTES):
    """Read allowlisted metadata and count chunks without decoding payloads."""
    _boolean(redact_identifiers)
    return _native.inspect_json(
        _source(source, max_input_bytes), max_input_bytes, redact_identifiers
    )


def inspect(source, *, redact_identifiers=True, max_input_bytes=MAX_INPUT_BYTES):
    """Parse the metadata report into a dictionary."""
    return _parse(
        inspect_json(
            source,
            redact_identifiers=redact_identifiers,
            max_input_bytes=max_input_bytes,
        )
    )


def validate(source, *, max_input_bytes=MAX_INPUT_BYTES):
    """Return the CLI block verdict, exit code and main-stream counts."""
    return _parse(
        _native.validate_json(_source(source, max_input_bytes), max_input_bytes)
    )
