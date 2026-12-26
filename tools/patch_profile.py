"""Component-level checks and count timing for the patch geometry report."""
from __future__ import annotations

import patch_components as components
from patch_fragments import timeline
from patch_geometry import compare
from wire_bits import WireError


def _prefix(patch, version, windows):
    owner = patch.path.rsplit(".", 1)[-1]
    writes = patch.prefix
    expected = {v[0] for v in components.members(owner, version).values()}
    # The one empty 11.06 slow field reports a zero scale and no translation.
    if (version == "11.06" and owner == "Patch_Deadeye_E_Slow_Large_C" and not windows
            and "Translation" not in writes and writes.get("FinalCount", {}).get("value") == 0):
        expected.remove("Translation")
    if writes.keys() != expected:
        raise WireError("component_incomplete")
    if windows:
        start = windows[0][0]["physical_row_ordinal"]
        if (owner == components.THORNE or any(
                v["physical_row_ordinal"] >= start for k, v in writes.items() if k != "FinalCount")):
            raise WireError("component_prefix_order")
    child_shape = None
    if "AttachChildren" in writes and "VolumeMaxExtentShape" in writes:
        child_shape = writes["AttachChildren"]["value"] == [writes["VolumeMaxExtentShape"]["value"]]
        if not child_shape:
            raise WireError("component_child_conflict")
    if "Scale3D" in writes and writes["Scale3D"]["value"] != [160.] * 3:
        raise WireError("component_grid_scale")
    radius = None
    if "RelativeScale3D" in writes:
        scale = writes["RelativeScale3D"]["value"]
        if len(set(scale)) != 1 or scale[0] < 0:
            raise WireError("component_scale")
        radius = scale[0]
    return owner == components.PIT, radius, child_shape


def _final(write, stats, windows):
    if write is None:
        return None
    n = write["value"]
    before = {item["item_id"] for window, items in windows
              if window["physical_row_ordinal"] < write["physical_row_ordinal"] for item in items}
    result = {
        "value": n, "items_before_write": len(before),
        "matches_network_items": n == stats["network_items"],
        "matches_without_status_3": n == stats["latest_without_status_3"],
        "matches_distinct_xy": n == stats["distinct_grid_positions"],
        "last_window_ordinal": None, "immediately_before_last_window": None, "later_packet": None,
    }
    if windows:
        last = windows[-1][0]
        ordinal = last["physical_row_ordinal"]
        packet = last["identity"]["packet_id"]
        result.update(last_window_ordinal=ordinal, later_packet=write["packet_id"] > packet,
                      immediately_before_last_window=(write["packet_id"] == packet
                                                      and write["physical_row_ordinal"] + 1 == ordinal))
    return result


def profile(build, patch, opened, windows, guids):
    """Do all structural checks before releasing any part of a history."""
    version = build.removeprefix("++Ares-Core+release-")
    for window, _ in windows:
        if window["status"] != "decoded_exact":
            raise WireError("component_ground_window")
        row = window["identity"]
        components.layout(build, patch, row, guids)
        if row["channel_index"] != patch.channel(row, opened) or row["packet_id"] < opened["packet_id"]:
            raise WireError("component_window_channel")
    box, radius, matched = _prefix(patch, version, windows)
    stats, writes = timeline(patch, version, windows)
    items = [item for _, batch in windows for item in batch]
    xy = opened["spawn_x"], opened["spawn_y"]
    if items and None in xy:
        raise WireError("component_spawn")
    frame, comparisons = compare(items, xy, radius, box=box, yaw=opened["spawn_yaw"])
    for write, evidence in zip(writes, comparisons, strict=True):
        write.update(evidence)
    if frame and "Translation" in patch.prefix:
        xyz = patch.prefix["Translation"]["value"]
        frame["translation_error_xy"] = [frame["origin_xy"][i] - xyz[i] for i in (0, 1)]
    return {
        "history": stats, "frame": frame, "child_matches_shape": matched,
        "final": _final(patch.prefix.get("FinalCount"), stats, windows),
    }, writes
