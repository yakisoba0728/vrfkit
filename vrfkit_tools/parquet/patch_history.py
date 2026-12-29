"""Apply a complete component history before publishing any geometry."""
from __future__ import annotations

from dataclasses import dataclass, field

from ..wire import WireError, finite_measurements
from .export_scan import RELEASE_PREFIX
from .patch_components import BOX, DEADEYE, EARLY, MIDDLE, SLOW, Patch, members

EMPTY_DISTANCES = EARLY | MIDDLE | {"12.05"}
WITHOUT_ID = EMPTY_DISTANCES | {"12.06", "12.07"}
ADDRESS = ("physical_row_ordinal", "entry_index", "item_index", "item_id", "array_replication_key")
REQUIRED = frozenset(("X", "Y", "Floor", "Ceiling", "TravelDistance", "ExteriorSegments", "ConvexHullPoints"))


def _cell(item, version):
    data, hull = item["fields"], item["hull"]
    if (not item["complete"] or type(data.get("bIsActive")) is not bool or type(data.get("Status")) is not int
            or data["Status"] not in range(4) or not hull or len(hull["points_xy"]) < 3
            or not finite_measurements((hull["floor"], hull["ceiling"]))
            or any(not finite_measurements(point, size=2) for point in hull["points_xy"])):
        raise WireError("patch_cell_shape")
    if (not REQUIRED <= data.keys() or ("253" in data) == (version in WITHOUT_ID)
            or data.get("253", 0) < 0):
        raise WireError("fragment_shape")
    count = len(data["ConvexHullPoints"])
    for name in ("ConvexHullTravelDistances", "ConvexHullCeilings"):
        if (name in data) == (version in EARLY) or len(data.get(name, [])) != (0 if version in EMPTY_DISTANCES else count):
            raise WireError("fragment_point_count")
    if any(edge[end] not in range(count) for edge in data["ExteriorSegments"] for end in ("Begin", "End")):
        raise WireError("fragment_edge")
    return data


def _address(record):
    return {k: record[k] for k in (*ADDRESS, "status")}


def _successor(pair, successor, data):
    invalid, prior = pair
    if invalid["grid"] != successor["grid"]:
        raise WireError("fragment_pair_grid")
    left, right = prior["ConvexHullPoints"], data["ConvexHullPoints"]
    info = dict(points_changed=left != right, shared_points=len(set(map(tuple, left)) & set(map(tuple, right))),
                floor_changed=prior["Floor"] != data["Floor"], travel_changed=prior["TravelDistance"] != data["TravelDistance"])
    invalid["pair"] = dict(info, role="status_3", other=_address(successor))
    successor["pair"] = dict(info, role="successor", other=_address(invalid))


@dataclass(slots=True)
class History:
    patch: Patch
    version: str
    writes: list = field(default_factory=list)
    items: list = field(default_factory=list)
    latest: dict = field(default_factory=dict)
    active: dict = field(default_factory=dict)
    key: int = 0
    last: int = -1
    flagged: int = 0
    leading: bool = True

    def _record(self, item, data, pending):
        token, code, local = item["item_id"], data["Status"], data.get("253")
        previous, prior = self.latest.get(token, (None, None))
        if previous is None:
            if token != len(self.latest) + 1:
                raise WireError("fragment_sequence")
        else:
            if (code != 3 or prior["Status"] not in (1, 2) or self.active.get(local) != token
                    or dict(prior, Status=3) != data):
                raise WireError("fragment_resend")
            del self.active[local]
        keys = (*ADDRESS, "actor_net_guid", "object_net_guid", "time_ms", "packet_id", "status_name")
        record = {k: item[k] for k in keys}
        record.update(status=code, cell_active=data["bIsActive"], grid=[data["X"], data["Y"]],
                      age_ms=item["time_ms"] - self.patch.opening["time_ms"], fragment_id=local, pair=None,
                      previous_write=_address(previous) if previous is not None else None)
        if local in self.active:
            raise WireError("fragment_id_conflict")
        self.latest[token] = record, data
        if code == 3:
            if local is None or local in pending:
                raise WireError("fragment_pair_identity")
            pending[local] = record, data
        elif local is not None:
            self.active[local] = token
            if local in pending:
                _successor(pending.pop(local), record, data)
        self.writes.append(record)
        self.items.append(item)

    def apply(self, window, items):
        ordinal = window["physical_row_ordinal"]
        if ordinal <= self.last or len(window["entries"] or ()) != 1:
            raise WireError("fragment_window")
        self.last = ordinal
        delta, = window["entries"]
        key, base = delta["array_replication_key"], delta["base_replication_key"]
        if base != self.key or key <= base or delta["deleted_item_ids"] or not delta["changed_items"]:
            raise WireError("patch_history")
        self.key = key
        if len(items) != delta["changed_items"]:
            raise WireError("patch_item_count")
        clocks = window["identity"]
        seen, pending, flags = set(), {}, []
        for index, item in enumerate(items):
            if (item["physical_row_ordinal"] != ordinal or item["entry_index"] != 0 or item["item_index"] != index
                    or item["array_replication_key"] != key or item["item_id"] in seen
                    or item["object_net_guid"] != self.patch.component or item["actor_net_guid"] != self.patch.actor
                    or item["object_outer_net_guid"] != self.patch.actor or item["owner_class_path"] != self.patch.path
                    or item["object_path"] not in ("PatchVolume", "GroundVolume")):
                raise WireError("patch_cell_identity")
            seen.add(item["item_id"])
            data = _cell(item, self.version)
            if item["base_replication_key"] != base or any(item[k] != clocks[k] for k in ("time_ms", "packet_id", "channel_index")):
                raise WireError("fragment_source")
            self._record(item, data, pending)
            flags.append(data["bIsActive"])
        if pending:
            raise WireError("fragment_pair_missing")
        self.flagged += any(flags)
        self.leading &= sorted(flags, reverse=True) == flags

    def summary(self, count):
        lost = [row for row in self.writes if row["status"] == 3]
        return dict(windows=count, cell_writes=len(self.writes), network_items=len(self.latest),
                    resends=len(self.writes) - len(self.latest),
                    fragment_ids=None if self.version in WITHOUT_ID else len(self.active),
                    distinct_grid_positions=len({tuple(row["grid"]) for row in self.writes}),
                    latest_without_status_3=sum(row["status"] != 3 for row, _ in self.latest.values()),
                    flag_true=sum(row["cell_active"] for row in self.writes), flag_windows=self.flagged,
                    flags_lead_each_window=self.leading if count else None, pairs=len(lost),
                    first_seen_status_3=sum(row["previous_write"] is None for row in lost))


def _validate_prefix(patch, version, windows):
    actual, owner = patch.prefix, patch.owner
    expected = {name for name, _ in members(owner, version).values()}
    if (version == "11.06" and owner == DEADEYE and not windows and "Translation" not in actual
            and actual.get("FinalCount", {}).get("value") == 0):
        expected.discard("Translation")
    if actual.keys() != expected:
        raise WireError("component_incomplete")
    if windows:
        first = windows[0][0]["physical_row_ordinal"]
        if owner == SLOW or any(v["physical_row_ordinal"] >= first for k, v in actual.items() if k != "FinalCount"):
            raise WireError("component_prefix_order")
    match = radius = None
    if {"AttachChildren", "VolumeMaxExtentShape"} <= actual.keys():
        match = actual["AttachChildren"]["value"] == [actual["VolumeMaxExtentShape"]["value"]]
        if not match:
            raise WireError("component_child_conflict")
    if "Scale3D" in actual and actual["Scale3D"]["value"] != [160.] * 3:
        raise WireError("component_grid_scale")
    if "RelativeScale3D" in actual:
        scale = actual["RelativeScale3D"]["value"]
        if len(set(scale)) != 1 or scale[0] < 0:
            raise WireError("component_scale")
        radius = scale[0]
    return match, radius


def _final(write, stats, windows):
    if write is None:
        return None
    value = write["value"]
    before = {item["item_id"] for window, batch in windows if window["physical_row_ordinal"] < write["physical_row_ordinal"]
              for item in batch}
    ordinal = later = adjacent = None
    if windows:
        last = windows[-1][0]
        ordinal = last["physical_row_ordinal"]
        packet = last["identity"]["packet_id"]
        later = write["packet_id"] > packet
        adjacent = packet == write["packet_id"] and write["physical_row_ordinal"] + 1 == ordinal
    return dict(value=value, items_before_write=len(before), matches_network_items=value == stats["network_items"],
                matches_without_status_3=value == stats["latest_without_status_3"],
                matches_distinct_xy=value == stats["distinct_grid_positions"],
                last_window_ordinal=ordinal, later_packet=later, immediately_before_last_window=adjacent)


def describe(patch, build, registry, windows):
    from .patch_geometry import compare

    for window, _ in windows:
        if window["status"] != "decoded_exact":
            raise WireError("component_ground_window")
        row = window["identity"]
        patch.bind(row, build, registry)
        if patch.channel(row) != row["channel_index"]:
            raise WireError("component_window_channel")
    version = build.removeprefix(RELEASE_PREFIX)
    match, radius = _validate_prefix(patch, version, windows)
    history = History(patch, version)
    for window, items in windows:
        history.apply(window, items)
    xy = (patch.opening["spawn_x"], patch.opening["spawn_y"])
    if history.items and None in xy:
        raise WireError("component_spawn")
    frame = compare(history.items, history.writes, xy, radius, patch.owner == BOX, patch.opening["spawn_yaw"])
    if frame and "Translation" in patch.prefix:
        offset = patch.prefix["Translation"]["value"]
        frame["translation_error_xy"] = [v - offset[i] for i, v in enumerate(frame["origin_xy"])]
    stats = history.summary(len(windows))
    return dict(history=stats, frame=frame, child_matches_shape=match,
                final=_final(patch.prefix.get("FinalCount"), stats, windows)), history.writes
