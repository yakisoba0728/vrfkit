"""Equipment occupancy, ammunition deltas and bounded reload evidence."""
from __future__ import annotations

from bisect import bisect_left
from collections import defaultdict

from .packet_changes import UNTYPED, changes, collapsed, near

TALLIES = ("no_weapon", "none", "unique", "multiple")
BOUNDARIES = ("inventory_change", "ambiguous_same_packet", "untyped_value", "actor_close",
              "end_of_stream", "actors_unavailable")


def _gap(value):
    if value is None:
        return "ambiguous_same_packet"
    return "untyped_value" if value is UNTYPED else None


def _boundary(clock, following, closes):
    if closes:
        pos = bisect_left(closes, clock)
        if pos < len(closes) and (not following or closes[pos] < following[:2]):
            return closes[pos][0], "actor_close"
    if following:
        return following[0], _gap(following[2]) or "inventory_change"
    return None, "actors_unavailable" if closes is None else "end_of_stream"


def equipped(streams, owners, closes):
    for (obj, actor, name), samples in streams.inventory.items():
        lifecycle = closes.get(actor, ()) if closes is not None else None
        writes = collapsed(samples, streams.ambiguous, "inventory", lifecycle)
        for i, (start, packet, weapon) in enumerate(writes):
            if _gap(weapon):
                continue
            following = writes[i + 1] if i + 1 < len(writes) else None
            end, reason = _boundary((start, packet), following, lifecycle)
            yield dict(inventory_component_guid=obj, inventory_actor_guid=actor, owner_guid=owners.get(obj),
                       source_field=name, weapon_guid=weapon, from_ms=start, to_ms=end,
                       duration_ms=end - start if end is not None else None, end_boundary=reason)


def ammo(streams, owners, starts):
    tally = dict.fromkeys(TALLIES, 0)
    records, increases = [], defaultdict(list)
    for obj, history in streams.magazine.items():
        weapon = owners.get(obj)
        for a, b, delta in changes(history, streams.ambiguous, "ammo"):
            item = dict(time_ms=b[0], magazine_component_guid=obj, before=a[2], after=b[2], delta=delta)
            calls, global_effect = None, None
            if delta < 0:
                global_effect = bool(near(streams.shots, b[0], 300))
                if weapon:
                    calls = near(streams.weapons.get(weapon, ()), b[0], 300)
                tally[TALLIES[1 + min(2, calls)] if weapon else "no_weapon"] += 1
            elif weapon is not None:
                index = bisect_left(starts, a[0])
                if index == len(starts) or starts[index] > b[0]:
                    increases[weapon].append(dict(item, packet_id=b[1], before_ms=a[0], before_packet_id=a[1]))
            records.append(dict(item, weapon_guid=weapon, kind="increase" if delta > 0 else "decrease",
                                round_start_within_150ms=bool(near(starts, b[0], 150)),
                                global_effect_id_within_300ms=global_effect, weapon_rpc_within_300ms=calls))
    return records, tally, increases


def _intervals(writes, names, starts):
    """Interleave resets before tied writes and close the final interval explicitly."""
    pending = None
    prior = "first_observation"
    reset = 0
    for stamp, packet, value in writes:
        if reset < len(starts) and starts[reset] <= stamp:
            if pending:
                yield pending, (starts[reset], None), "round_reset"
            pending, prior = None, "after_round_reset"
            while reset < len(starts) and starts[reset] <= stamp:
                reset += 1
        path = names.get(value)
        if path and path.rsplit("/", 1)[-1] in ("ReloadState", "ReloadStateEmpty"):
            if not pending:
                pending = stamp, packet, value, prior
            continue
        boundary = "state_change" if path else _gap(value) or "unknown_state_path"
        if pending:
            yield pending, (stamp, packet), boundary
        pending = None
        prior = "known_nonreload_transition" if path else "after_" + boundary
    if pending:
        if reset < len(starts):
            yield pending, (starts[reset], None), "round_reset"
        else:
            yield pending, (None, None), "end_of_stream"


def reloads(streams, names, owners, starts, increases):
    records, joins = [], []
    resets = [(time,) for time in starts]
    for component, history in streams.states.items():
        weapon = owners.get(component)
        writes = collapsed(history, streams.ambiguous, "reload", resets)
        for entry, end, boundary in _intervals(writes, names, starts):
            start, packet, state, origin = entry
            left = origin != "known_nonreload_transition"
            right = boundary != "state_change"
            elapsed = end[0] - start if end[0] is not None else None
            witnesses = []
            if not right and weapon is not None:
                witnesses = [r for r in increases[weapon] if entry[:2] < (r["time_ms"], r["packet_id"]) < end]
            common = dict(state_machine_guid=component, weapon_guid=weapon)
            records.append(dict(common, state_guid=state, from_ms=start, from_packet_id=packet, to_ms=end[0],
                                to_packet_id=end[1], observed_span_ms=elapsed, duration_ms=None if left or right else elapsed,
                                closed_by_state_change=not right, start_boundary=origin, left_censored=left,
                                right_censored=right, end_boundary=boundary, magazine_increase_count=len(witnesses),
                                magazine_increase_join="same_weapon_outer_guid; observed_interval" if witnesses else None,
                                reset_boundary_crossed=boundary == "round_reset"))
            for change in witnesses:
                joins.append(dict(change, **common, reload_from_ms=start, reload_from_packet_id=packet,
                                  reload_to_ms=end[0], reload_to_packet_id=end[1],
                                  evidence="reload-state interval with same-weapon magazine increase"))
    return records, joins
