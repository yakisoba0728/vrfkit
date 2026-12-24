"""Wire order and same-delta replacements in ground fragment histories.

Item IDs belong to the FastArray. The field named 253 is a separate ID
within the volume. Neither is interchangeable with a grid position.
"""
from __future__ import annotations

from patch_components import EARLY, MIDDLE
from wire_bits import WireError

NO_POINTS = EARLY | MIDDLE | {"12.05"}
NO_ID = NO_POINTS | {"12.06", "12.07"}
ADDRESS = ("physical_row_ordinal", "entry_index", "item_index", "item_id", "array_replication_key")


def _check(version, row, item, fields, base):
    if (item["base_replication_key"] != base
            or any(item[k] != row[k] for k in ("time_ms", "packet_id", "channel_index"))):
        raise WireError("fragment_source")
    if (not {"X", "Y", "Floor", "Ceiling", "TravelDistance", "ExteriorSegments",
            "ConvexHullPoints"}.issubset(fields)
            or ("253" in fields) != (version not in NO_ID) or fields.get("253", 0) < 0):
        raise WireError("fragment_shape")
    n = len(fields["ConvexHullPoints"])
    for name in ("ConvexHullTravelDistances", "ConvexHullCeilings"):
        if ((name in fields) != (version not in EARLY)
                or len(fields.get(name, ())) != (0 if version in NO_POINTS else n)):
            raise WireError("fragment_point_count")
    for edge in fields["ExteriorSegments"]:
        if edge["Begin"] not in range(n) or edge["End"] not in range(n):
            raise WireError("fragment_edge")


def _address(record):
    return {key: record[key] for key in (*ADDRESS, "status")}


def _pair(first, next_write):
    invalid, old = first
    successor, new = next_write
    if invalid["grid"] != successor["grid"]:
        raise WireError("fragment_pair_grid")
    a, b = old["ConvexHullPoints"], new["ConvexHullPoints"]
    comparison = {
        "points_changed": a != b,
        "shared_points": len(set(map(tuple, a)) & set(map(tuple, b))),
        "floor_changed": old["Floor"] != new["Floor"],
        "travel_changed": old["TravelDistance"] != new["TravelDistance"],
    }
    invalid["pair"] = dict(comparison, role="status_3", other=_address(successor))
    successor["pair"] = dict(comparison, role="successor", other=_address(invalid))


def _apply(item, fields, patch, latest, current, pending):
    rid = item["item_id"]
    code, identity = fields["Status"], fields.get("253")
    earlier = latest.get(rid)
    previous = None
    if earlier is None:
        if rid != len(latest) + 1:
            raise WireError("fragment_sequence")
    else:
        previous, old = earlier
        if (code != 3 or old["Status"] not in (1, 2)
                or fields != {**old, "Status": 3} or current.get(identity) != rid):
            raise WireError("fragment_resend")
        del current[identity]
    record = {
        **{k: item[k] for k in (*ADDRESS, "actor_net_guid", "object_net_guid",
                               "time_ms", "packet_id", "status_name")},
        "fragment_id": identity, "grid": [fields["X"], fields["Y"]],
        "status": code, "cell_active": fields["bIsActive"],
        "age_ms": item["time_ms"] - patch.opened,
        "previous_write": _address(previous) if previous is not None else None, "pair": None,
    }
    latest[rid] = record, fields
    if identity in current:
        raise WireError("fragment_id_conflict")
    if code == 3:
        if identity is None or identity in pending:
            raise WireError("fragment_pair_identity")
        pending[identity] = record, fields
    elif identity is not None:
        current[identity] = rid
        if identity in pending:
            _pair(pending.pop(identity), (record, fields))
    return record


def timeline(patch, version, windows):
    """Build a retrospective report for a single component, or reject it.

    Require one complete delta per window, consecutive base keys, no deletes
    and a unique same-entry successor for each status 3. A rejected history
    never supplies a partial count. The ground report keeps all source items.
    """
    latest, current = {}, {}
    writes = []
    flag_windows = 0
    leading = True
    prior = -1
    for window, items in windows:
        ordinal = window["physical_row_ordinal"]
        if ordinal <= prior or len(window["entries"] or ()) != 1:
            raise WireError("fragment_window")
        prior = ordinal
        patch.volume(window, items)
        base = window["entries"][0]["base_replication_key"]
        pending = {}
        flags = []
        for item in items:
            fields = item["fields"]
            _check(version, window["identity"], item, fields, base)
            writes.append(_apply(item, fields, patch, latest, current, pending))
            flags.append(fields["bIsActive"])
        if pending:
            raise WireError("fragment_pair_missing")
        flag_windows += any(flags)
        leading &= flags == sorted(flags, reverse=True)
    lost = [r for r in writes if r["status"] == 3]
    return {
        "windows": len(windows), "cell_writes": len(writes), "network_items": len(latest),
        "resends": len(writes) - len(latest), "fragment_ids": None if version in NO_ID else len(current),
        "distinct_grid_positions": len({tuple(r["grid"]) for r in writes}),
        "latest_without_status_3": sum(r["status"] != 3 for r, _ in latest.values()),
        "flag_true": sum(r["cell_active"] for r in writes), "flag_windows": flag_windows,
        "flags_lead_each_window": leading if windows else None, "pairs": len(lost),
        "first_seen_status_3": sum(r["previous_write"] is None for r in lost),
    }, writes
