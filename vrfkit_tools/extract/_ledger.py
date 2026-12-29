"""Directory receipts count empty streams and failed evidence explicitly."""
from __future__ import annotations

from collections import Counter
from collections.abc import Callable, Iterable, Mapping
from dataclasses import dataclass

from ._model import Report


@dataclass(slots=True, init=False)
class Ledger:
    streams: dict[str, list[dict]]
    counts: Counter
    reasons: Counter
    sinks: Mapping[str, Callable[[dict], None]]

    def __init__(self, streams: Iterable[str], counters: Iterable[str] = (), *, sinks=None):
        names = tuple(streams)
        self.sinks = sinks or {}
        self.streams = {key: [] for key in names if key not in self.sinks}
        self.counts = Counter(dict.fromkeys((*names, *counters, "rejected"), 0))
        self.reasons = Counter()

    def reject(self, reason: str, count: int = 1):
        if count:
            self.reasons[reason] += count
            self.counts["rejected"] += count

    def emit(self, name: str, item: dict, *, check_status=True):
        status = item.get("status", "decoded")
        if check_status and status != "decoded":
            self.reject(status)
        if name in self.sinks:
            self.sinks[name](item)
        else:
            self.streams[name].append(item)
        self.counts[name] += 1

    def report(self, *, nested=None, rejection_counts=("rejected",), **metadata):
        if sum(self.counts[k] for k in rejection_counts) != self.reasons.total():
            raise ValueError("inconsistent rejection tally")
        metadata["rejection_reasons"] = self.reasons
        return Report(self.streams, self.counts, metadata, nested or {}, problems=tuple(sorted(self.reasons)))
