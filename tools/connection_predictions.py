"""Test a main-stream, per-player prediction against separate checkpoint views."""
from __future__ import annotations

from collections import Counter

METRICS = ("checked", "agree", "earlier", "later", "rotated", "conflict", "missing",
           "nondefault", "nondefault_agree")
RESIDUALS = ("aligned_miss", "aligned_miss_agree", "aligned_miss_rotated",
             "aligned_miss_nondefault", "aligned_miss_nondefault_agree")


def prediction_keys():
    for label in ("base", "owner"):
        for key in METRICS + (RESIDUALS if label == "base" else ()):
            yield f"predicted_{label}_{key}"


def _pairs(timeline, time_ms):
    pairs = getattr(timeline, "pairs", None)
    if callable(pairs):
        return pairs(time_ms)
    return {player: {(v["afk"], v["status"]) for v in votes}
            for player, votes in timeline.at(time_ms).items()}


def compare(counts, label, timeline, time_ms, expected, rotation, shift, misses=()):
    """An agreement requires a nonempty, unanimous set of main-stream values.

    The reference view supplies only the subjects and values to compare.
    Roster alignment identifies a subset after scoring the prediction.
    """
    actual = _pairs(timeline, time_ms)
    earlier = _pairs(timeline, time_ms - shift)
    later = _pairs(timeline, time_ms + shift)
    totals = Counter()
    for player, value in expected.items():
        predicted = actual.get(player, set())
        agree = predicted == {value}
        rotated = actual.get(rotation.get(player)) == {value}
        totals["checked"] += 1
        totals["agree"] += agree
        totals["earlier"] += earlier.get(player) == {value}
        totals["later"] += later.get(player) == {value}
        totals["rotated"] += rotated
        totals["conflict"] += len(predicted) > 1
        totals["missing"] += not predicted
        if value != (False, 4):
            totals["nondefault"] += 1
            totals["nondefault_agree"] += agree
        if player in misses:
            totals["aligned_miss"] += 1
            totals["aligned_miss_agree"] += agree
            totals["aligned_miss_rotated"] += rotated
            totals["aligned_miss_nondefault"] += value != (False, 4)
            totals["aligned_miss_nondefault_agree"] += value != (False, 4) and agree
    for key, total in totals.items():
        counts[f"predicted_{label}_{key}"] += total
