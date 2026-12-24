"""Compare target counters with a consecutive prefix of independently attributed calls.

Every addition rounds to binary32. An equal total can have several endpoints.
Neither observation time nor the closest total breaks that tie. After a gap,
keep later updates unresolved instead of looking for a new starting point.
"""
from __future__ import annotations

from bisect import bisect_left, bisect_right
from dataclasses import dataclass
import math
import struct

from wire_bits import WireError

FLOAT = struct.Struct("<f")


@dataclass(frozen=True)
class Contribution:
    first: int
    last: int
    time_ms: int
    packet: int
    amount: float


class Prefix:
    def __init__(self, calls):
        self.calls = tuple(calls)
        prev = None
        for c in self.calls:
            if c.last < c.first or not math.isfinite(c.amount) or c.amount <= 0:
                raise WireError("invalid_contribution")
            if prev and (prev.last >= c.first or prev.time_ms > c.time_ms or prev.packet > c.packet):
                raise WireError("contribution_order")
            prev = c
        self.consumed = 0
        self.last = None
        self.broken = False

    def compare(self, mark):
        row, ms, packet = mark["value_row_ordinal"], mark["time_ms"], mark["packet_id"]
        if self.last and (self.last[0] >= row or self.last[1] > ms or self.last[2] > packet):
            raise WireError("counter_order")
        self.last = row, ms, packet
        base, target = mark["previous_value"], mark["value"]
        proof = {"from_zero": base is None, "result": None, "equal_prefixes": 0, "calls": 0,
                 "first_call_ordinal": None, "last_call_ordinal": None, "lag_ms": None,
                 "one_fewer": None, "one_more": None, "all_preceding": None,
                 "minus_100_ms": None, "plus_100_ms": None, "first_minus_observation_ms": None}

        def stop(reason):
            self.broken = True
            proof["result"] = reason
            return proof

        if self.broken:
            return stop("prior_unresolved")
        if mark["ambiguous"]:
            return stop("ambiguous_target")
        if base is None:
            base = 0.
        if target <= base:
            return stop("nonincrease")
        calls, start = self.calls, self.consumed
        ends = bisect_left(calls, row, key=lambda c: c.last)
        before = min(ends, bisect_right(calls, ms, key=lambda c: c.time_ms),
                     bisect_right(calls, packet, key=lambda c: c.packet))
        if before <= start:
            return stop("no_preceding_call")
        # Controls use the same baseline. The positive shift and one-more
        # control may read later calls. They never enter the candidate set.
        early = max(start, bisect_right(calls, ms - 100, key=lambda c: c.time_ms))
        late = bisect_right(calls, ms + 100, key=lambda c: c.time_ms)
        sums = [base]
        try:
            for call in calls[start:max(before + 1, late)]:
                sums.append(FLOAT.unpack(FLOAT.pack(sums[-1] + call.amount))[0])
        except OverflowError as exc:
            raise WireError("counter_overflow") from exc
        proof.update(all_preceding=sums[before - start], minus_100_ms=sums[early - start],
                     plus_100_ms=sums[late - start])
        matches = [j for j in range(1, before - start + 1) if sums[j] == target]
        proof["equal_prefixes"] = len(matches)
        if not matches:
            return stop("no_equal_sum")
        if len(matches) > 1:
            return stop("ambiguous_sum")
        count, = matches
        self.consumed += count
        last = calls[self.consumed - 1]
        # Replication can first announce a cast after its first heal. Record
        # that offset, without pruning earlier calls from the comparison.
        proof.update(result="unique_sum", calls=count, first_call_ordinal=calls[start].first,
                     last_call_ordinal=last.first, lag_ms=ms - last.time_ms,
                     first_minus_observation_ms=calls[start].time_ms - mark["first_seen_ms"],
                     one_fewer=sums[count - 1], one_more=sums[count + 1] if count + 1 < len(sums) else None)
        return proof
