"""A family owns a tentative budget until all its rows and links pass."""

from __future__ import annotations

import math
from collections.abc import Iterator

from ..core.equipment import GUNS
from . import models
from .checks import array, check, fields, point, token, unique
from .core import Core


class Family:
    def __init__(self, core: Core, review: dict, records: int, samples: int) -> None:
        self.core = core
        self.integer = core.integer
        self.person = core.person
        self.segment = core.segment
        self.review = review
        self.records = records
        self.samples = samples
        self.lost_link = False

    def reserve(self, *, records: int = 0, samples: int = 0) -> None:
        self.records += records
        self.samples += samples
        check(self.records <= models.MAX_RECORDS and self.samples <= models.MAX_SAMPLES, "limit")

    def children(self, data: object, *, piece: bool = False, nested: bool = False) -> list:
        items = array(data)
        size = len(items)
        if piece:
            check(size <= models.MAX_PIECE, "limit")
        self.reserve(records=size if nested or not piece else 0, samples=size if piece or nested else 0)
        return items

    def rows(self, data: object, required: str, optional: str = "", *, local: bool = True) -> Iterator[dict]:
        for source in self.core.numbers.ordered(self.children(data)):
            row = fields(source, required, optional=optional).copy()
            row["t"] = self.integer(row["t"])
            if local:
                self.segment(row["t"])
            if "p" in row:
                row["p"] = self.person(row["p"])
            if "gun" in row:
                token(row["gun"], GUNS)
            if "at" in row:
                self.reserve(samples=1)
                row["at"] = point(row["at"])
            yield row

    def link(self, row: dict, key: str, target: list | None, used: set | None = None) -> dict | None:
        """Missing families lose the incoming link. Never repair an out-of-range ordinal."""
        if key not in row:
            return None
        index = self.integer(row[key])
        if target is None:
            row.pop(key)
            self.lost_link = True
            return None
        check(index < len(target))
        row[key] = unique(used, index) if used is not None else index
        return target[index]

    def interval(self, row: dict, previous_end: float) -> int | float:
        start = row["t"]
        check(previous_end <= start)
        if "end" not in row:
            return math.inf
        end = self.integer(row["end"])
        index = self.segment(start)
        check(index is not None and start < end <= self.core.rounds[index]["end"])
        return end
