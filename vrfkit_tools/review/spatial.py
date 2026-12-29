"""Observed geometry, visibility and disjoint forecast and measured flight ordinals."""

from __future__ import annotations

from collections.abc import Iterator

from .checks import array, check, fields, number, point, token, unique
from .links import Family
from .models import MAX_GAP_MS


def walls(c: Family, data: object) -> Iterator[dict]:
    used: set[int] = set()
    prior_start = -1
    for item in c.children(data):
        row = fields(item, "pieces route", optional="active baseEvents p").copy()
        token(row["route"], ("tunnel", "anchor", "screen", "flame"))
        if "p" in row:
            row["p"] = c.person(row["p"])
        pieces = []
        last = -1
        for raw in c.children(row["pieces"]):
            vertices = []
            for value in c.children(raw, piece=True):
                vertex = point(value, 4)
                stamp = c.integer(vertex[0])
                check(stamp >= last)
                vertices.append(vertex)
                last = stamp
            check(vertices)
            pieces.append(vertices)
        check(pieces and pieces[0][0][0] >= prior_start)
        row["pieces"] = pieces
        prior_start = pieces[0][0][0]
        segment = c.segment(prior_start)
        check(c.segment(last) == segment)
        if "active" in row:
            end = prior_start
            windows = []
            for window in c.rows(row["active"], "t", "end"):
                check(c.segment(window["t"]) == segment)
                end = c.interval(window, end)
                windows.append(window)
            row["active"] = windows
        if "baseEvents" in row:
            refs = []
            for ref in c.children(row["baseEvents"]):
                index = unique(used, c.integer(ref))
                check(index < len(c.core.events))
                event = c.core.events[index]
                check(event["kind"] == "wall" and c.segment(event["t"]) == segment)
                if "p" in event and "p" in row:
                    check(event["p"] == row["p"])
                refs.append(index)
            row["baseEvents"] = refs
        yield row


def death_spots(c: Family, data: object) -> Iterator[dict]:
    for alarm in c.rows(data, "t", "caller targets"):
        if "caller" in alarm:
            alarm["caller"] = c.person(alarm["caller"])
        if "targets" in alarm:
            check(0 < len(array(alarm["targets"])) <= 5)
            targets = []
            for sighting in c.children(alarm["targets"], nested=True):
                target = fields(sighting, "at", optional="p").copy()
                target["at"] = point(target["at"])
                if "p" in target:
                    target["p"] = c.person(target["p"])
                targets.append(target)
            alarm["targets"] = targets
        yield alarm


def last_seen(c: Family, data: object) -> Iterator[dict]:
    for row in c.rows(data, "t at yaw", "p"):
        check(0 <= number(row["yaw"]) < 360)
        yield row


def forecasts(c: Family, data: object) -> Iterator[dict]:
    objects = 0
    for row in c.rows(data, "t object path"):
        # A later prediction may refer to the same object. First occurrences are dense.
        ordinal = c.integer(row["object"], objects + 1)
        check(ordinal > 0)
        objects = max(objects, ordinal)
        row["object"] = ordinal
        path: list[dict] = []
        for source in c.children(row["path"], piece=True, nested=True):
            fields(source, "at elapsedSeconds", optional="")
            offset = number(source["elapsedSeconds"])
            check(offset > path[-1]["elapsedSeconds"] if path else offset == 0)
            path.append({"elapsedSeconds": offset, "at": point(source["at"])})
        check(path)
        row["path"] = path
        yield row


def runs(c: Family, data: object, *, forecast_count: int | None) -> Iterator[dict]:
    """Run IDs follow the entire forecast list, including repeated predictions."""
    for i, row in enumerate(c.rows(data, "t object samples"), 1):
        ordinal = c.integer(row["object"])
        if forecast_count is None:
            # Inspection can lose the entire forecast family. Retain the original IDs.
            check(ordinal > 0)
            forecast_count = ordinal - 1
        check(ordinal == forecast_count + i)
        row["object"] = ordinal
        segment = c.segment(row["t"])
        samples: list[list] = []
        for raw in c.children(row["samples"], piece=True):
            vertex = point(raw, 4)
            stamp = c.integer(vertex[0])
            check(c.segment(stamp) == segment)
            if not samples:
                check(stamp == row["t"])
            else:
                check(0 < stamp - samples[-1][0] <= MAX_GAP_MS)
            samples.append(vertex)
        check(samples)
        row["samples"] = samples
        yield row
