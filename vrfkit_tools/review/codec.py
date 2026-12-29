"""Strict, bounded JSON transport shared by viewer imports and producer controls."""

from __future__ import annotations

import gzip
import io
import json
import zlib
from typing import Any, cast

from ..core.errors import LimitError, UsageError
from ..core.json_io import (
    BUNDLE_BYTES,
    RECEIPT_BYTES,
    PathArg,
    read_bytes,
    strict_json_loads,
)
from ..core.json_io import same_json as same
from .checks import check, fields
from .models import AUTO, Bundle, Invalid, Profile, ReviewResult
from .validation import validate_review

MAX_BYTES = BUNDLE_BYTES


def _object(source: PathArg, *, max_bytes: int) -> dict[str, Any]:
    if type(max_bytes) is not int or not 0 < max_bytes <= BUNDLE_BYTES:
        raise UsageError
    try:
        data = read_bytes(source, limit=min(max_bytes, MAX_BYTES))
        return fields(strict_json_loads(data, preserve_negative_zero=True))
    except (LimitError, MemoryError):
        raise Invalid("limit") from None
    except (OSError, TypeError, ValueError, OverflowError, RecursionError):
        raise Invalid("input") from None


def load_bundle(source: PathArg, *, max_bytes: int = BUNDLE_BYTES) -> Bundle:
    """Decode a JSON object. Check the viewer core separately in validate_review."""
    return cast(Bundle, _object(source, max_bytes=max_bytes))


def load_receipt(source: PathArg) -> dict[str, Any]:
    return _object(source, max_bytes=RECEIPT_BYTES)


def encode(bundle: Bundle) -> bytes:
    try:
        data = json.dumps(bundle, ensure_ascii=False, allow_nan=False, separators=(",", ":")).encode("utf-8")
    except (TypeError, ValueError, OverflowError, RecursionError):
        raise Invalid("encoding") from None
    check(len(data) <= MAX_BYTES, "limit")
    return data


def round_trip(bundle: Bundle, *, profile: Profile | str = AUTO) -> ReviewResult:
    """Require identical validated evidence after plain JSON and gzip transfers."""
    result = validate_review(bundle, profile=profile)
    plain = encode(bundle)
    try:
        compressed = gzip.compress(plain, compresslevel=5, mtime=0)
        with gzip.GzipFile(fileobj=io.BytesIO(compressed)) as stream:
            decoded = stream.read(MAX_BYTES + 1)
        check(len(decoded) <= MAX_BYTES, "limit")
        for payload in (plain, decoded):
            copy = strict_json_loads(payload, preserve_negative_zero=True)
            check(same(bundle, copy) and validate_review(copy, profile=profile) == result, "round_trip")
    except Invalid:
        raise
    except (OSError, EOFError, TypeError, ValueError, RecursionError, zlib.error):
        raise Invalid("round_trip") from None
    return result
