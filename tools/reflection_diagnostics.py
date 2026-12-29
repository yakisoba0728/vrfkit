"""Aggregate diagnostics for declaration-checked wire observations.

Use live declarations and registration tables of exactly one stream. No
counter key contains a path, actor identity, source position or raw word.
"""
from __future__ import annotations

from collections import Counter
import re
from typing import NamedTuple

from export_scan import is_u32
from reflection_arrays import array
from reflection_instances import InstanceReader, _key, _matches, _properties, instance_bindings, instance_property
from reflection_schema import measured
from reflection_values import window
from wire_bits import VALUE_COLUMNS, WireError


class NonFinite(NamedTuple):
    nan: int = 0
    positive_infinity: int = 0
    negative_infinity: int = 0


class PatchPointCounts(NamedTuple):
    finite: int
    gaps: int
    lanes: tuple[NonFinite, NonFinite, NonFinite]


def patch_point_counts(row, build, declarations, *, saved):
    """Count X/Y/Z NaNs and signed infinities after checking the whole array."""
    if row["compatible_checksum"] != 3532098156:
        return None
    update = array(row, build, declarations, saved=saved)
    if update is None:
        return None
    lanes = [[0, 0, 0] for _ in range(3)]
    gaps = 0
    for edit in update.delta.edits:
        point, = edit.members
        if point.kind != "opaque":
            continue
        gaps += 1
        bits = window(row["raw_bits"], row["bit_count"])
        bits.pos = point.bit_offset
        for lane in lanes:
            word = bits.read(64)
            if word >> 52 & 0x7FF == 0x7FF:
                # Exponent all ones. A nonzero fraction distinguishes NaN.
                lane[0 if word & ((1 << 52) - 1) else 1 + (word >> 63)] += 1
    return PatchPointCounts(len(update.delta.edits) - gaps, gaps, tuple(NonFinite(*v) for v in lanes))


_PLACEMENTS = {
    "StaticMeshActor": ("plummet", "Plummet_Gameplay", "/Game/Maps/Plummet/Plummet_Gameplay",
                        "-------------------BBBBB--BBB"),
    "LiveStory_Email_3": ("rook", "Rook_LiveStory_Permanent", "/Game/Maps/Rook/Rook_LiveStory_Permanent",
                          "--B-----B--------------------"),
}


def _placement(registry, actor, family):
    _, asset, package, _ = _PLACEMENTS[family]

    def odd(guid):
        return is_u32(guid) and guid & 1

    name, level = registry.get(actor, (None, None))
    if not odd(actor) or not odd(level) or not isinstance(name, str):
        return None
    if family == "StaticMeshActor":
        if not re.fullmatch(r"StaticMeshActor_UAID_[0-9A-F]{18}_[0-9]{10}", name):
            return None
    elif name != family:
        return None
    label, world = registry.get(level, (None, None))
    if label != "PersistentLevel" or not odd(world):
        return None
    actual, root = registry.get(world, (None, None))
    if actual == asset and odd(root) and registry.get(root) == (package, None):
        return name
    return None


def _role_proof(build, saved, d, registry, row, live, family, repeated):
    group, handle = row["group_path"], row["handle"]
    channel, actor = row["channel_index"], row["actor_net_guid"]
    bindings = list(instance_bindings(build, group, handle, saved=saved))
    if family in _PLACEMENTS:
        if not measured(_PLACEMENTS[family][3], build, saved):
            return "scope"
    elif not bindings:
        return "scope"
    opened = live.get((channel, actor))
    if opened is None:
        return "missing_open"
    if (channel, actor) in repeated or any((c == channel) != (a == actor) for c, a in live):
        return "ambiguous_open"
    if (row["object_net_guid"] is not None or any(row[k] is not None for k in VALUE_COLUMNS)
            or handle in d.members.get(group, {})):
        return "projection"
    if type(row["bit_count"]) is not int or row["bit_count"] != 3:
        return "width"
    if type(row["raw_bits"]) is not bytes or row["raw_bits"] != (b"\1" if handle == 3 else b"\3"):
        return "code"
    if family in _PLACEMENTS:
        if opened["class_path"] is not None or _placement(registry, actor, family) != group:
            return "registration"
        return "unbound"
    contexts = [b for b in bindings if _matches(b.instance, row, registry, opened)]
    if not contexts:
        return "registration"
    supports = [b for b in contexts if d.slots.get(b.support) == b.slots]
    if not supports:
        return "missing_support"
    if len(supports) > 1:
        return "ambiguous_support"
    try:
        if instance_property(row, build, d, registry, opened, saved=saved) is not None:
            return "accepted"
    except WireError:
        pass
    return "declaration"


class RoleCounts(NamedTuple):
    writes: Counter
    wire_windows: int
    wire_references: int
    wire_links: tuple[int, int, int]


class RoleReader:
    """One ordered stream. Start over for every checkpoint and after an error.

    The optional retrospective Wires join is never class evidence. It counts
    zero, one and multiple distinct referring owners, in that order.
    """

    def __init__(self, build, *, saved):
        self._reader = InstanceReader(build, saved=saved)
        self._counts = Counter()
        self._meshes = Counter()
        self._owners = {}
        self._repeated = set()
        self._windows = self._refs = 0

    def packet(self, records, actors, declarations, registry):
        build, saved = self._reader.build, self._reader.saved

        actors = tuple(actors)
        opened_here = set()
        for a in actors:
            if a["event"] == "open":
                key = a["channel_index"], a["actor_net_guid"]
                if not all(map(is_u32, key)):
                    raise WireError("instance_id")
                if key in self._reader._actors or key in opened_here:
                    self._repeated.add(key)
                opened_here.add(key)

        def observe(_index, row, live):
            if row["field_name"] is not None or row["compatible_checksum"] is not None:
                return
            family, h = _key(row["group_path"]), row["handle"]
            if not is_u32(h):
                return
            if h == 16 and family in ("RespawningPlummetShootable", "RespawningPlummetShootable3"):
                actor = row["actor_net_guid"]
                opened = live.get((row["channel_index"], actor))
                try:
                    prop = instance_property(row, build, declarations, registry, opened, saved=saved)
                except WireError:
                    return
                if prop is None or prop.array() is None:
                    return
                self._windows += 1
                for edit in prop.array().edits:
                    self._refs += 1
                    guid = edit.members[0].value
                    name = _placement(registry, guid, "StaticMeshActor")
                    if name is not None and self._owners.setdefault((guid, name), actor) != actor:
                        self._owners[guid, name] = None
                return
            if h not in (3, 12):
                return
            if family in _PLACEMENTS:
                source = _PLACEMENTS[family][0]
            elif any(b.checksum in (4109980037, 1710918439) for b in _properties().get((family, h), ())):
                source = "control"
            else:
                return
            status = _role_proof(build, saved, declarations, registry, row, live, family, self._repeated)
            self._counts[source, status, h] += 1
            if source == "plummet" and status == "unbound":
                self._meshes[row["actor_net_guid"], row["group_path"]] += 1

        self._reader._visit(records, actors, observe)
        for a in actors:
            if a["event"] in ("close", "dormant"):
                self._repeated.discard((a["channel_index"], a["actor_net_guid"]))

    def finish(self):
        links = [0, 0, 0]
        for mesh, count in self._meshes.items():
            links[0 if mesh not in self._owners else 2 if self._owners[mesh] is None else 1] += count
        return RoleCounts(self._counts.copy(), self._windows, self._refs, tuple(links))
