"""Small allowlists used when projecting untrusted recording data."""

from __future__ import annotations

import re
from collections.abc import Iterable
from typing import TypeGuard

TEAMS = ("Blue", "Red")
PLAYED = ("elimination", "defuse", "detonate", "time_expired")
RELEASE_PREFIX = "++Ares-Core+release-"
RELEASE = re.compile(r"(?:china-)?(?:0|[1-9][0-9]{0,2})\.[0-9]{2}")


def allowed(value: object, vocabulary: Iterable[str], default: str | None = None) -> str | None:
    """Project only exact values, never a free-form fallback from a document."""
    return value if isinstance(value, str) and value in vocabulary else default


def public_build(value: object) -> str | None:
    if isinstance(value, str):
        label = value.removeprefix(RELEASE_PREFIX)
        if RELEASE.fullmatch(label):
            return label
    return None


def unsigned(value: object, maximum: int = (1 << 32) - 1) -> TypeGuard[int]:
    return type(value) is int and 0 <= value <= maximum


def anonymous_slot(index: int) -> str:
    if type(index) is not int or index < 1:
        raise ValueError("invalid player slot")
    return f"P{index}"
