"""In-memory account comparison for roster evidence. The caller may emit row numbers only."""
from __future__ import annotations

import re

from ..wire import WireError, check_typed_column, valid_window

_UNIQUE_PREFIX = b"\xf8\x05\0\0\0Riot\0"
_CANONICAL = re.compile(rb"[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}")


def account(row, *, unique=False, reason="report_subject") -> str:
    raw = row.get("raw_bits")
    check_typed_column(row, "value_str", reason)
    prefix = (_UNIQUE_PREFIX if unique else b"") + b"%\0\0\0"
    if (not valid_window(raw, row.get("bit_count"), 408 if unique else 328)
            or not raw.startswith(prefix) or raw[-1] or not _CANONICAL.fullmatch(raw[len(prefix):-1])):
        raise WireError(reason)
    text = raw[len(prefix):-1].decode("ascii")
    column = row.get("value_str")
    if unique:
        if column is not None and column != '{"prefix":248,"type":"Riot","id":"' + text + '"}':
            raise WireError("unique_id_typed")
    elif column != text:
        raise WireError(reason)
    return text
