"""Link force observations by component and full handle, or by array replacement."""
from __future__ import annotations

from collections import defaultdict

from force_modules import BASE


def _ordered(start, end):
    return (start["last"] < end["first"] and start["time_ms"] <= end["time_ms"]
            and start["packet_id"] <= end["packet_id"])


def _interval(start, end):
    return {"start_ms": start["time_ms"] if start else None, "end_ms": end["time_ms"] if end else None,
            "observed_ms": end["time_ms"] - start["time_ms"] if end and start else None}


def _key(point):
    row = point["identity"]
    return row["actor_net_guid"], row["object_net_guid"]


def _identity(point):
    actor, component = _key(point)
    return {"actor_net_guid": actor, "component_net_guid": component}


def _handle(point):
    return (*_key(point), point["value"]["handle_number"], point["value"]["module_type"])


class History:
    """One main stream. An omitted Apply never supplies a start time."""

    def __init__(self):
        self.by_handle = defaultdict(list)
        self.entries = []
        self.predictions = []
        self.points = {}

    def observe(self, rows, event):
        first, row = rows[0]
        if "checkpoint_index" in row:
            return
        point = {"identity": {k: row[k] for k in ("actor_net_guid", "object_net_guid", "channel_index")},
                 "time_ms": row["time_ms"], "packet_id": row["packet_id"],
                 "first": first, "last": rows[-1][0], "event": event}
        if row["group_path"] == BASE:
            self.predictions.append(point)
        if event is None:
            return
        self.points[first] = point
        kind = event["kind"]
        if kind == "predicted":
            return
        for i, record in enumerate(event["records"] if kind == "cleanup" else [event]):
            leaf = {**point, "value": record, "index": i if kind == "cleanup" else None}
            self.entries.append(leaf)
            self.by_handle[_handle(leaf)].append(leaf)

    def handles(self, counts):
        for point in self.entries:
            seq = self.by_handle[_handle(point)]
            apply = point["event"]["kind"] == "apply"
            start, end = (point, None) if apply else (None, point)
            if len(seq) == 2 and seq[0]["event"]["kind"] == "apply" and seq[1]["event"]["kind"] != "apply":
                if _ordered(*seq):
                    if not apply:
                        continue
                    start, end = seq
            if len(seq) > 2 or (len(seq) == 2 and (seq[0]["event"]["kind"] == "apply")
                                == (seq[1]["event"]["kind"] == "apply")):
                status = "ambiguous_handle"
            elif end is None:
                status = "open"
            elif start is None:
                status = "orphan_" + end["event"]["kind"]
            else:
                status = "removed" if end["event"]["kind"] == "remove" else "cleaned"
            counts[status] += 1
            yield {**_identity(point), "status": status, **_interval(start, end),
                   "handle_number": point["value"]["handle_number"], "module_type": point["value"]["module_type"],
                   "apply_row_ordinal": start["first"] if start else None,
                   "end_row_ordinal": end["first"] if end else None, "end_index": end["index"] if end else None}

    def ropes(self, counts):
        active, observations = {}, []

        def add(status, start, end):
            counts["rope_" + status] += 1
            observations.append({**_identity(start or end), **_interval(start, end), "status": status,
                                 "start_row_ordinal": start["first"] if start else None,
                                 "clear_row_ordinal": end["first"] if end else None,
                                 "record": start["event"]["records"][0] if start else None})

        for point in self.predictions:
            key, event = _key(point), point["event"]
            start = active.pop(key, None)
            if start:
                if event and not event["records"] and _ordered(start, point):
                    add("cleared", start, point)
                    continue
                add("interrupted", start, None)
            if event and event["records"]:
                active[key] = point
            elif event:
                add("orphan_clear", None, point)
        for start in active.values():
            add("open", start, None)
        return sorted(observations, key=lambda x: x["start_row_ordinal"] if x["start_row_ordinal"] is not None
                      else x["clear_row_ordinal"])
