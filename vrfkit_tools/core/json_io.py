"""UTF-8 JSON and NDJSON with bounded decoding and strict numeric semantics."""

from __future__ import annotations

import gzip
import json
import math
import os
import re
import sys
import zlib
from collections.abc import Callable, Iterable, Iterator
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from .errors import InvalidInput, check_limit, require

PathArg = str | os.PathLike[str]
BUNDLE_BYTES = 256 << 20
RECEIPT_BYTES = 128 << 20
_BLOCK = 64 << 10
_NONSTRUCTURAL = bytes(c for c in range(128) if c not in b'[]{}"')


def exceeds_json_depth(text: str, limit: int) -> bool:
    """Bound nesting before decoding. The decoder still checks strings and syntax."""
    if text.count("[") + text.count("{") <= limit:
        return False
    depth = 0
    quoted = False
    carry = ""
    for start in range(0, len(text), _BLOCK):
        # Remove paired backslashes first. A remaining backslash escapes the
        # next character, which can be the first quote of the next block.
        block = (carry + text[start:start + _BLOCK]).replace("\\\\", "")
        carry = "\\" if block.endswith("\\") else ""
        block = block.replace('\\"', "")
        punctuation = block.encode("ascii", "ignore").translate(None, _NONSTRUCTURAL)
        parts = punctuation.split(b'"')
        # Alternate between outside and inside a string. Count only tokens
        # outside strings, retaining bounded workspace for very large inputs.
        for part in parts[int(quoted)::2]:
            for symbol in part:
                if symbol in b"[{":
                    depth += 1
                    if depth > limit:
                        return True
                else:
                    depth -= 1
        if len(parts) % 2 == 0:
            quoted = not quoted
    return False


_NUMBER_SHAPE = bytes.maketrans(b"123456789E", b"000000000e")
_LONG_DIGITS = b"0" * (sys.float_info.max_10_exp + 1)


def _bounded_numbers(text: str) -> bool:
    """Prove that the built-in JSON number parsers cannot overflow."""
    if len(text) < _BLOCK:
        return False  # A separate scan only pays for large arrays.
    # Without a positive exponent, a decimal with at most 308 integer
    # digits is below 1e308. Normalize digit runs in bounded, overlapping
    # blocks. Matches inside strings only select the checked parser.
    width = _BLOCK + len(_LONG_DIGITS) - 1
    for start in range(0, len(text), _BLOCK):
        shape = text[start:start + width].encode("ascii", "replace").translate(_NUMBER_SHAPE)
        if b"e0" in shape or b"e+0" in shape or _LONG_DIGITS in shape:
            return False
    return True


def strict_json_loads(
    data: str | bytes | bytearray,
    error: type[ValueError] = InvalidInput,
    duplicate: str = "duplicate JSON key",
    constant: str = "nonfinite JSON value",
    *,
    preserve_negative_zero: bool = False,
    reject_underflow: bool = False,
    max_depth: int = 512,
) -> Any:
    def unique(items: list[tuple[str, Any]]) -> dict[str, Any]:
        result = dict(items)
        if len(result) != len(items):
            raise error(duplicate)
        return result

    def number(token: str) -> float:
        value = float(token)
        if not math.isfinite(value):
            raise error(constant)
        if reject_underflow and not value and re.search("[1-9]", token.lower().partition("e")[0]):
            raise error("underflow in JSON number")
        return value

    def integer(token: str) -> int | float:
        if preserve_negative_zero and token == "-0":
            return -0.0
        try:
            return int(token)
        except ValueError:
            raise error("oversized JSON integer") from None

    try:
        text = data if isinstance(data, str) else data.decode("utf-8")
        if exceeds_json_depth(text, max_depth):
            raise error("JSON nesting is too deep")
        bounded = not reject_underflow and _bounded_numbers(text)
        return json.loads(
            text,
            object_pairs_hook=unique,
            parse_float=None if bounded else number,
            parse_constant=number,
            parse_int=None if bounded and not preserve_negative_zero else integer,
        )
    except RecursionError:
        raise error("JSON nesting is too deep") from None
    except (UnicodeError, json.JSONDecodeError):
        raise error("malformed JSON") from None


def read_bytes(path: PathArg, *, limit: int = BUNDLE_BYTES, compressed: bool = True) -> bytes:
    """Sniff gzip by prefix, applying the byte cap to the decoded payload."""
    require(type(limit) is int and limit >= 0, "invalid byte limit")
    try:
        with Path(path).open("rb") as stream:
            if compressed and stream.peek(2)[:2] == b"\x1f\x8b":
                with gzip.GzipFile(fileobj=stream) as decoded:
                    data = decoded.read(limit + 1)
            else:
                data = stream.read(limit + 1)
    except (gzip.BadGzipFile, EOFError, zlib.error):
        raise InvalidInput("invalid compressed input") from None
    check_limit(len(data) <= limit)
    return data


def read_object(path: PathArg, *, limit: int = BUNDLE_BYTES, compressed: bool = True) -> dict:
    document = strict_json_loads(read_bytes(path, limit=limit, compressed=compressed))
    require(isinstance(document, dict), "expected JSON object")
    return document


def load_manifest(export: PathArg) -> dict:
    return read_object(Path(export) / "manifest.json", limit=RECEIPT_BYTES, compressed=False)


def iter_json_objects(path: PathArg, contains: str | tuple[str, ...] = "") -> Iterator[dict]:
    """Filter raw records, also matching Unicode-escaped spellings of a marker."""
    needles = (contains,) if isinstance(contains, str) else contains
    escape = re.compile(r"\\\\|\\u([\da-fA-F]{4})")
    with Path(path).open(encoding="utf-8-sig") as source:
        for line in source:
            if not line.strip():
                continue
            if needles and not any(s in line for s in needles):
                probe = escape.sub(lambda m: chr(int(m[1], 16)) if m[1] else m[0], line)
                if not any(s in probe for s in needles):
                    continue
            row = strict_json_loads(line)
            require(isinstance(row, dict), "expected NDJSON object")
            yield row


@dataclass(frozen=True, slots=True)
class JsonRows:
    """A known-size row sequence whose batches are materialized on demand."""

    length: int
    batches: Callable[[], Iterable[list]]

    def __post_init__(self) -> None:
        require(type(self.length) is int and 0 <= self.length <= sys.maxsize, "invalid row count")
        require(callable(self.batches), "invalid row source")

    def __len__(self) -> int:
        return self.length


class _Batches(list):
    """A JSONEncoder array view over lazy rows. No full array is retained."""

    def __init__(self, rows: JsonRows) -> None:
        self._source = rows

    def __iter__(self) -> Iterator[Any]:
        count = 0
        for batch in self._source.batches():
            for value in batch:
                count += 1
                require(count <= len(self._source), "row count changed")
                yield value
        require(count == len(self._source), "row count changed")

    def __bool__(self) -> bool:
        if len(self._source) > 0:
            return True
        # The JSON encoder omits iteration for an empty list.
        for _ in self:
            raise InvalidInput("row count changed")
        return False


def json_pieces(document: Any, *, chunk_elements: int = 2048, **options: Any) -> Iterator[str]:
    """Yield bounded batches of JSON tokens with the standard encoder's exact layout."""
    require(type(chunk_elements) is int and chunk_elements > 0)
    fallback = options.pop("default", None)

    def project(value: Any) -> Any:
        if isinstance(value, JsonRows):
            return _Batches(value)
        if fallback is not None:
            return fallback(value)
        raise InvalidInput("unsupported JSON value")

    options["allow_nan"] = False
    encoder = json.JSONEncoder(default=project, **options)
    batch: list[str] = []
    size = 0
    for token in encoder.iterencode(document):
        batch.append(token)
        size += len(token)
        if size >= 256 * 1024 or len(batch) >= chunk_elements:
            yield "".join(batch)
            batch.clear()
            size = 0
    if batch:
        yield "".join(batch)


def dumps(value: Any, *, indent: int | None = 2, sort_keys: bool = True) -> str:
    return json.dumps(value, ensure_ascii=False, allow_nan=False, indent=indent, sort_keys=sort_keys) + "\n"


def same_json(left: object, right: object) -> bool:
    """Exact, finite JSON equality with storage proportional to nesting depth."""
    frames: list[Iterator[tuple[Any, Any]]] = [iter(((left, right),))]
    while frames:
        try:
            a, b = next(frames[-1])
        except StopIteration:
            frames.pop()
            continue
        kind = type(a)
        if kind is not type(b):
            return False
        if kind is list:
            if len(a) != len(b):
                return False
            frames.append(zip(a, b, strict=True))
        elif kind is dict:
            if a.keys() != b.keys() or any(type(k) is not str for k in a):
                return False
            frames.append(zip(a.values(), map(b.__getitem__, a), strict=True))
        elif kind is float:
            if not math.isfinite(a) or a != b or not a and math.copysign(1, a) != math.copysign(1, b):
                return False
        elif kind not in (type(None), str, int, bool) or a != b:
            return False
        if len(frames) > 513:
            return False
    return True
