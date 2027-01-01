"""Anonymous yaw-lattice estimates, in degrees and 128 Hz movement ticks.

The search covers steps from two yaw bins up to sensitivity 2. Smaller
steps fold across Nyquist and cannot be uniquely recovered from quantized
deltas. Coherence measures agreement, not a probability or a DPI estimate.
"""
from __future__ import annotations

import cmath
import math
from collections import Counter, defaultdict
from collections.abc import Iterable, Mapping
from typing import TypedDict

from ..core.errors import require

YAW_BIN = 360.0 / 65536
DEGREES_PER_COUNT = 0.07
_SCALE = YAW_BIN / DEGREES_PER_COUNT
_SIZE = 8192
_MIN_SAMPLES = 64


class SensitivityEstimate(TypedDict):
    sensitivity: float | None
    coherence: float | None
    samples: int
    warnings: list[str]


def yaw_delta(previous: float, current: float) -> float:
    """Shortest signed turn, including the 359/0 seam."""
    return (current - previous + 180) % 360 - 180


def _bins(deltas: Iterable[float]) -> Counter:
    result = Counter()
    for delta in deltas:
        require(math.isfinite(delta))
        tick = round(yaw_delta(0, delta) / YAW_BIN)
        # Suppress quantizer jitter, stationary ticks and large discontinuities.
        if 4 <= abs(tick) <= 2048:
            result[tick] += 1
    return result


def _spectrum(histogram):
    """Radix-2 FFT of signed frequencies of occurrence, zero padded for peak search."""
    values = [0j] * _SIZE
    for tick, count in histogram.items():
        values[tick] = count
    j = 0
    for i in range(1, _SIZE):
        bit = _SIZE >> 1
        while j & bit:
            j ^= bit
            bit >>= 1
        j |= bit
        if i < j:
            values[i], values[j] = values[j], values[i]
    half = 1
    while half < _SIZE:
        for offset in range(half):
            factor = cmath.exp(1j * math.pi * offset / half)
            for i in range(offset, _SIZE, half * 2):
                a, b = values[i], factor * values[i + half]
                values[i], values[i + half] = a + b, a - b
        half *= 2
    return list(map(abs, values[:_SIZE // 2 + 1]))


def _coherence(histogram, frequency):
    vector = sum(count * cmath.exp(1j * math.tau * tick * frequency)
                 for tick, count in histogram.items())
    return min(1.0, abs(vector) / histogram.total()) if histogram else None


def _estimate(histogram):
    count = histogram.total()
    result = dict(sensitivity=None, coherence=None, samples=count, warnings=[])
    if count < _MIN_SAMPLES or len(set(map(abs, histogram))) < 6:
        result["warnings"].append("insufficient variation or samples")
        return result
    spectrum = _spectrum(histogram)
    low = math.ceil(_SIZE * _SCALE / 2)

    def refine(peak):
        # A harmonic can land closer to an FFT bin than the actual step.
        left = max(_SCALE / 2, (peak - 1) / _SIZE)
        right = min(.5, (peak + 1) / _SIZE)
        for _ in range(16):
            step = (right - left) / 3
            if _coherence(histogram, left + step) < _coherence(histogram, right - step):
                left += step
            else:
                right -= step
        frequency = (left + right) / 2
        return _coherence(histogram, frequency), frequency, peak

    peaks = [i for i in range(low, len(spectrum))
             if (i == low or spectrum[i] >= spectrum[i - 1])
             and (i == len(spectrum) - 1 or spectrum[i] > spectrum[i + 1])]
    peaks.sort(key=spectrum.__getitem__, reverse=True)
    score, frequency, peak = max(refine(i) for i in peaks[:6] if spectrum[i] >= .85 * spectrum[peaks[0]])
    result["coherence"] = round(score, 4)
    if score < max(.25, 4 / math.sqrt(count)):
        result["warnings"].append("weak coherence")
        return result
    result["sensitivity"] = round(_SCALE / frequency, 5)
    warnings = result["warnings"]
    warnings.append(f"mirror alias {_SCALE / (1 - frequency):.4f}")
    for label, multiple in (("S/2", 2), ("2*S", .5)):
        if _coherence(histogram, frequency * multiple) >= .85 * score:
            warnings.append(label + " harmonic")
    if any(value >= .95 * score * count and abs(i - peak) > 8
           for i, value in enumerate(spectrum[low:], low)):
        warnings.append("competing peaks")
    return result


def estimate_sensitivity(deltas: Iterable[float]) -> SensitivityEstimate:
    """Fit signed per-tick yaw deltas in degrees, rounded to the replay lattice."""
    return _estimate(_bins(deltas))


def _profile(rounds):
    pooled = Counter()
    for hist in rounds.values():
        pooled.update(hist)
    result = _estimate(pooled)
    sensitivity = result["sensitivity"]
    stability = []
    # A single sensitivity can fit poorly even when several rounds have
    # strong but different peaks. Refit only where the pooled model is weak.
    distinct = Counter()
    for number, hist in sorted(rounds.items()):
        n = hist.total()
        rms = math.sqrt(sum(t * t * f for t, f in hist.items()) / n) * YAW_BIN if n else None
        score = _coherence(hist, _SCALE / sensitivity) if sensitivity else None
        local = None
        if n >= _MIN_SAMPLES and (score is None or score < max(.25, .6 * result["coherence"])):
            local = _estimate(hist)
            if local["sensitivity"] is not None:
                distinct[round(local["sensitivity"], 3)] += 1
        stability.append(dict(round_number=number, samples=n, rms_yaw_deg=round(rms, 4) if n else None,
                              coherence=round(score, 4) if score is not None else None, refit=local))
    repeated = [v for v, count in distinct.items() if count >= 2]
    if sensitivity is not None:
        repeated.append(sensitivity)
    if repeated and max(repeated) - min(repeated) > .002:
        result["warnings"].append("round peaks differ")
    return dict(result, rounds=stability)


def sensitivity_profiles(movement: Iterable[Mapping], players: Iterable) -> list[dict]:
    """Read ordered rows with player, round_number, timestamp (ticks) and yaw."""
    grouped = {player: defaultdict(Counter) for player in players}
    last = {}
    for row in movement:
        player, number = row["player"], row["round_number"]
        require(player in grouped and type(number) is int and number >= 0)
        tick, yaw = row["timestamp"], row["yaw"]
        require(type(tick) is int and math.isfinite(yaw))
        previous = last.get(player)
        hist = grouped[player][number]
        if previous and previous[:2] == (number, tick - 1):
            hist.update(_bins([yaw_delta(previous[2], yaw)]))
        last[player] = number, tick, yaw
    return [dict(player=i, **_profile(rounds)) for i, rounds in enumerate(grouped.values(), 1)]


def _movement_export(source, players, rounds, participants, queries, *, profiles=True):
    """Stream movement once. Keep only requested poses and per-round histograms."""
    from bisect import bisect_left, bisect_right

    import numpy as np

    from ..parquet import projected_file

    windows = {r["round_number"]: (r["buy_end_ms"], r["post_round_ms"]) for r in rounds
               if r.get("has_played_result") and r["buy_end_ms"] is not None and r["post_round_ms"] is not None}
    roster = defaultdict(list)
    histograms = {player: defaultdict(Counter) for player in players}
    for row in participants:
        body, n, state = row["body_at_buy_end"], row["round_number"], row["player_state_net_guid"]
        if body and n in windows:
            start, end = windows[n]
            roster[body].append((start, end, n, state))
    poses, last = {}, {}
    fields = ["pos_x", "pos_y", "pos_z", "vel_x", "vel_y", "vel_z", "pitch"] if queries else []
    columns = ["character_net_guid", "time_ms", "timestamp", "yaw", *fields]
    requests = {n: sorted(times) for n, times in queries.items()}
    last_time = -1
    with projected_file(source.table("movement"), columns) as table:
        for batch in table.iter_batches(columns=columns, batch_size=65536, use_threads=False):
            require(not any(c.null_count for c in batch.columns))
            bodies, times, ticks, yaws, *coords = (c.to_numpy() for c in batch.columns)
            require(np.isfinite(yaws).all() and np.all(abs(yaws) <= 360))
            require(np.all(times[1:] >= times[:-1]) and int(times[0]) >= last_time)
            last_time = int(times[-1])
            for body, spans in roster.items():
                ids = np.flatnonzero(bodies == body)
                if not len(ids):
                    continue
                ms = times[ids]
                for start, end, n, state in spans:
                    if start > ms[-1] or end < ms[0]:
                        continue
                    part = ids[ms.searchsorted(start):ms.searchsorted(end, "right")]
                    if not len(part):
                        continue
                    if profiles:
                        stamp = ticks[part].astype(np.int64)
                        yaw = np.rint(yaws[part].astype(float) / YAW_BIN).astype(np.int64)
                        previous = last.get((body, n), (-2, 0))
                        delta = (np.diff(yaw, prepend=previous[1]) + 32768) % 65536 - 32768
                        last[body, n] = stamp[-1], yaw[-1]
                        good = (np.diff(stamp, prepend=previous[0]) == 1) & (abs(delta) >= 4) & (abs(delta) <= 2048)
                        bins, counts = np.unique(delta[good], return_counts=True)
                        histograms[state][n].update(dict(zip(bins.tolist(), counts.tolist(), strict=True)))
                    wanted = requests.get(n, ())
                    lo = bisect_left(wanted, int(times[part[0]]))
                    hi = bisect_right(wanted, int(times[part[-1]]) + 25)
                    if hi <= lo:
                        continue
                    for t, offset in zip(wanted[lo:hi], times[part].searchsorted(wanted[lo:hi], "right"), strict=True):
                        i = part[offset - 1]
                        if t - int(times[i]) <= 25 and all(np.isfinite(c[i]) for c in coords):
                            poses[state, n, t] = tuple(float(c[i]) for c in (*coords, yaws))
    estimates = [dict(player=i, **_profile(h)) for i, h in enumerate(histograms.values(), 1)] if profiles else []
    return estimates, poses
