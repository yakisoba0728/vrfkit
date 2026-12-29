"""Reproduce UE property type identifiers from declarations, without a source checkout."""
from __future__ import annotations

from collections.abc import Iterable
from functools import lru_cache
from zlib import crc32

from ..wire import InputError, is_u32


def _spelling(text):
    return isinstance(text, str) and text.isascii() and bool(text) and "\0" not in text


def _property(name, cpp_type, index):
    if not all(isinstance(value, str) and value.isascii() for value in (name, cpp_type)) or not is_u32(index):
        raise InputError("invalid declaration spelling or static index")
    return (name + cpp_type).lower().encode("utf-32-le") + index.to_bytes(4, "little")


@lru_cache(maxsize=8192, typed=True)
def compatible_checksum(name: str, cpp_type: str, static_index: int = 0, parent: int = 0) -> int:
    if not is_u32(parent):
        raise InputError("invalid declaration parent")
    return crc32(_property(name, cpp_type, static_index), parent)


def compatible_enum_checksum(name: str, cpp_type: str, width: int, parent: int = 0) -> int:
    if not _spelling(name) or not _spelling(cpp_type) or type(width) is not int or not 1 <= width <= 8:
        raise InputError("invalid enum declaration")
    initial = compatible_checksum(name, cpp_type, parent=parent)
    return crc32(width.to_bytes(8, "little"), initial)


def repeated_array_element(fields, parent: int, cpp_type: str, enum_width=None):
    if not is_u32(parent) or parent >= 0xFFFFFFFF or not _spelling(cpp_type):
        return None
    outer, inner = fields.get(parent), fields.get(parent + 1)
    if not outer or not inner:
        return None
    label, seed = outer
    if not (_spelling(label) and label == inner[0] and all(n and is_u32(n) for n in (seed, inner[1]))):
        return None
    if enum_width is None:
        actual = compatible_checksum(label, cpp_type, parent=seed)
    elif type(enum_width) is int and 1 <= enum_width <= 8:
        actual = compatible_enum_checksum(label, cpp_type, enum_width, seed)
    else:
        return None
    return inner if inner[1] == actual else None


def chain_checksum(links: Iterable[tuple[str, str]]) -> int:
    parent = 0
    for name, cpp_type in links:
        parent = compatible_checksum(name, cpp_type, parent=parent)
    return parent


@lru_cache(maxsize=8192, typed=True)
def implied_parent(checksum: int, name: str, cpp_type: str, static_index: int = 0) -> int:
    """Recover the parent property identifier to test sibling declaration agreement."""
    if not is_u32(checksum):
        raise InputError("invalid property id")
    state = checksum ^ 0xFFFFFFFF
    for byte in reversed(_property(name, cpp_type, static_index)):
        for _ in range(8):
            carry = state >> 31
            state = ((state ^ (0xEDB88320 if carry else 0)) << 1) | carry
        state ^= byte
    return state ^ 0xFFFFFFFF
