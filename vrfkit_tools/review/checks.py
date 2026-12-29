"""Shared, stateless validation primitives for core and review facts."""

from __future__ import annotations

import math
from collections.abc import Collection, Iterator
from dataclasses import dataclass

from .models import MAX_SAFE, Invalid


def check(valid: object, reason: str = "invalid") -> None:
    if not valid:
        raise Invalid(reason)


def array(value: object) -> list:
    if type(value) is not list:
        raise Invalid()
    return value


def fields(value: object, required: str = "", *, optional: str | None = None) -> dict:
    must = required.split()
    if type(value) is not dict or not value.keys() >= set(must):
        raise Invalid()
    if optional is not None:
        check(value.keys() <= set(must + optional.split()) and all(v is not None for v in value.values()))
    return value


def token(value: object, choices: Collection[str]) -> str:
    if type(value) is not str or value not in choices:
        raise Invalid()
    return value


def label(value: object) -> None:
    check(type(value) is str and 0 < len(value) <= 256 and len(value.encode("utf-16-le")) <= 512)


def finite(value: object) -> int | float:
    if type(value) is not int and type(value) is not float:
        raise Invalid()
    check(math.isfinite(value))
    return value


def number(value: object) -> int | float:
    if type(value) is not int and type(value) is not float:
        raise Invalid()
    check(-MAX_SAFE <= value <= MAX_SAFE)
    return value


def point(value: object, size: int = 3) -> list:
    coords = array(value)
    check(len(coords) == size)
    return [number(x) for x in coords]


def unique(used: set, index: int) -> int:
    check(index not in used)
    used.add(index)
    return index


@dataclass(frozen=True, slots=True)
class Numbers:
    """Only inspection uses viewer semantics for integral JSON floats."""

    inspect: bool = False

    def integer(self, value: object, maximum: int = MAX_SAFE) -> int:
        if self.inspect and type(value) is float and value.is_integer():
            value = int(value)
        if type(value) is not int or not 0 <= value <= maximum:
            raise Invalid()
        return value

    def ordered(self, values: object) -> Iterator[dict]:
        last = -1
        for row in array(values):
            stamp = self.integer(fields(row, "t")["t"])
            check(stamp >= last)
            last = stamp
            yield row

    def samples(self, values: object, stride: int, start: int = 0, end: int = MAX_SAFE) -> None:
        data = array(values)
        check(data and not len(data) % stride)
        last = -1
        for offset in range(0, len(data), stride):
            t = self.integer(data[offset])
            check(t > last and start <= t <= end)
            for coordinate in data[offset + 1 : offset + stride]:
                number(coordinate)
            last = t
