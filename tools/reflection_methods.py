"""Original ClassNetCache call verification alongside reflection_properties.

method_call needs the original RPC bytes, this call's source slice and both
live slot counts. A flat fields export cannot prove a boundary. Query
individual scalar and array arguments separately when the original payload
or the packet-local bounds are unavailable. Handles and row indices start
at zero. A method layout lists transmitted arguments only.
"""
from __future__ import annotations

from collections import defaultdict
from functools import cache
from typing import NamedTuple

from export_scan import is_u32
from reflection_arrays import ArrayUpdate, array
from reflection_properties import _projection
from reflection_schema import (declares, group_fields, measured, owned, parameter_group,
                               parameter_name, rows)
from reflection_values import decode, window
from wire_bits import WireError, check_typed_column, field_scope, same_coordinates, valid_window


class ParameterGroup(NamedTuple):
    path: str
    slots: int


class Method(NamedTuple):
    name: str
    receiver: str
    component: bool
    handle: int
    checksum: int
    slots: int
    parameters: ParameterGroup | None
    body: str
    handles: tuple[int, ...]
    coverage: str


class ParameterBinding(NamedTuple):
    handle: int
    name: str
    checksum: int
    kind: str


class Parameter(NamedTuple):
    name: str
    checksum: int
    handle: int
    kind: str
    row_index: int
    bit_offset: int
    bit_count: int
    value: object


class PlacementProjectile(NamedTuple):
    location: tuple
    valve_distance: float
    creating_projectile: int


class Placement(NamedTuple):
    rotation_xyz: tuple
    translation: tuple
    scale: tuple
    projectile: PlacementProjectile | None


class AttributeChange(NamedTuple):
    ability_system: int
    name: str
    owner: int
    old: float | None
    new: float | None


class GunRequest(NamedTuple):
    requested_gun: int
    request_state: int
    fulfilling_player: int | None


class ItemPickup(NamedTuple):
    item: int
    current_was_dropped: bool | None


class Playspace(NamedTuple):
    component: int
    new_playspace: int
    leave_current: bool
    execute_on_owner: bool


class KillNotice(NamedTuple):
    killer_character: int
    killed_character: int
    multikill_level: int | None


class PredictionReset(NamedTuple):
    is_possess: bool | None


class ApplyForce(NamedTuple):
    handle: int
    module_type: int
    source: int | None
    source_location: tuple
    module: int
    duration: float | None
    character: int
    timestamp: float
    respawn_number: int
    context_actor: int | None


class RemoveForce(NamedTuple):
    handle: int
    module_type: int


class NodeGrid(NamedTuple):
    min: tuple[int, int]
    max: tuple[int, int]
    lowest_node: float
    highest_node: float
    max_distance: float
    nodes: ArrayUpdate | None
    patch_is_valid: bool
    line_size: int


class MethodCall(NamedTuple):
    method: Method
    payload_bits: int
    parameter_bits: int
    arguments: tuple[Parameter, ...]

    def argument(self, handle):
        if type(handle) is int:
            return next((a for a in self.arguments if a.handle == handle), None)
        return None

    def named(self, name):
        """Keep all occurrences, including the two X and Y fields in a node grid."""
        return tuple(a for a in self.arguments if a.name == name)

    def scalar(self, handle):
        arg = self.argument(handle)
        return arg.value if arg is not None and arg.kind != "array" else None

    def array(self, handle):
        arg = self.argument(handle)
        return arg.value if arg is not None and arg.kind == "array" else None

    def placement(self):
        """Keep the three transmitted quaternion components without deriving a fourth."""
        if self.method.name in ("MulticastAddTunnelPoint", "MulticastAddSmokeScreenPoint", "MulticastAddAnchor"):
            projectile = None
            if self.argument(3) is not None:
                projectile = PlacementProjectile(self.scalar(3), self.scalar(4), self.scalar(5))
            return Placement(self.scalar(0), self.scalar(1), self.scalar(2), projectile)

    def in_peril(self):
        """Check the independently transmitted name and owner against the field path."""
        if self.method.name == "Multicast_OnInPerilAttributeChanged":
            name, path, owner = self.scalar(1), self.scalar(2), self.scalar(3)
            if name == path.name and owner == path.owner_net_guid:
                return AttributeChange(self.scalar(0), name, owner, self.scalar(4), self.scalar(5))

    def gun_request(self):
        if self.method.name in ("NetMulticastMakeGunRequest", "NetMulticastCancelGunRequest",
                                "NetMulticastFulfillGunRequest"):
            return GunRequest(self.scalar(0), self.scalar(1), self.scalar(2))

    def item_pickup(self):
        if self.method.name == "MulticastItemPickedUp":
            return ItemPickup(self.scalar(0), self.scalar(1))

    def playspace(self):
        if self.method.name == "MulticastEnterPlayspace":
            return Playspace(*(self.scalar(h) for h in range(4)))

    def kill_notice(self):
        if self.method.name == "MulticastNotifyKilledEnemy":
            return KillNotice(self.scalar(0), self.scalar(1), self.scalar(2))

    def prediction_reset(self):
        if self.method.name == "ClientResetRemoteMovementPrediction":
            return PredictionReset(self.scalar(0))

    def phase_code(self):
        """Old phase on ClientGamePhaseEnded, new phase on the other calls."""
        if self.method.name in ("ClientGamePhaseBegin", "ClientGamePhaseEnded", "MulticastSetPhase",
                                "OnPhaseChangeEvent"):
            return self.scalar(0)

    def force_module(self):
        if self.method.name == "NetMulticastApplyForceModule":
            return ApplyForce(*(self.scalar(h) for h in range(10)))
        if self.method.name == "NetMulticastRemoveForceModule":
            return RemoveForce(self.scalar(0), self.scalar(1))

    def node_grid(self):
        if self.method.name == "NetMulticastUpdateNodeGrid":
            return NodeGrid((self.scalar(0), self.scalar(1)), (self.scalar(2), self.scalar(3)),
                            self.scalar(4), self.scalar(5), self.scalar(6), self.array(7),
                            self.scalar(15), self.scalar(16))


@cache
def _methods():
    methods = defaultdict(list)
    for name, receiver, h, crc, slots, owner, path, count, shape, mask in rows("methods"):
        group = ParameterGroup(path, int(count)) if path != "-" else None
        handles = tuple(map(int, shape.split(","))) if group else ()
        body = "parameters" if group else shape
        methods[receiver, int(h)].append(Method(name, receiver, owner == "component", int(h), int(crc),
                                                int(slots), group, body, handles, mask))
    return methods


@cache
def _parameters():
    params = defaultdict(list)
    for path, slots, h, name, crc, kind, coverage in rows("arguments"):
        params[ParameterGroup(path, int(slots)), int(h)].append((name, int(crc), kind, coverage))
    return params


def method_bindings(build, receiver, handle, *, saved):
    """Return candidate layouts for an exact receiving group and slot."""
    if isinstance(receiver, str) and is_u32(handle):
        for method in _methods().get((receiver, handle), ()):
            if measured(method.coverage, build, saved):
                yield method


def parameter_binding(build, method, handle, *, saved):
    """Return the measured declaration for a transmitted argument, if present."""
    if (not is_u32(handle) or handle not in method.handles
            or not measured(method.coverage, build, saved)):
        return None
    return _argument_layout(build, method.parameters, handle, saved)


def _argument_layout(build, group, handle, saved):
    entries = _parameters().get((group, handle), ())
    specs = [t for t in entries if measured(t[3], build, saved)]
    if len(specs) == 1:
        return ParameterBinding(handle, *specs[0][:3])
    return None


def _marker(method, source, raw, bit_count):
    row = source[0]
    if (len(source) != 1 or row["field_name"] != method.name or row["compatible_checksum"] is not None
            or type(row["bit_count"]) is not int or row["bit_count"] != bit_count):
        raise WireError("rpc_marker")
    check_typed_column(row, None, "rpc_marker")
    if method.body == "zero":
        if row["raw_bits"] is not None:
            raise WireError("rpc_zero")
    elif not valid_window(row["raw_bits"], 9) or raw != bytes(2) or row["raw_bits"] != raw:
        raise WireError("rpc_omitted")
    return MethodCall(method, bit_count, 0, ())


_CHILDREN = {
    3965480401: "WorldLocation", 428236735: "ElapsedSeconds", 3297288707: "Location",
    3164680651: "Velocity", 2283422916: "SpottedCharacter", 18986202: "CharacterPosition",
}


def _children(row, before, value):
    if not before:
        return
    if not isinstance(value, ArrayUpdate):
        raise WireError("rpc_extra_rows")
    i = 0
    bits = window(row["raw_bits"], row["bit_count"])
    for edit in value.delta.edits:
        for member in edit.members:
            leaf = _CHILDREN.get(member.field.checksum)
            if leaf is None or i >= len(before):
                raise WireError("rpc_child")
            child = before[i]
            name = f"{row['field_name']}[{edit.index}].{leaf}"
            bits.pos = member.bit_offset
            if (child["field_name"] != name
                    or not valid_window(child["raw_bits"], child["bit_count"], member.bit_count)
                    or child["raw_bits"] != bits.take_bytes(member.bit_count)):
                raise WireError("rpc_child_projection")
            _projection(child, member.kind, member.value)
            i += 1
    if i != len(before):
        raise WireError("rpc_extra_children")


def _parameter(build, declarations, method, fields, source, index, handle, offset):
    spec = _argument_layout(build, method.parameters, handle, False)
    if spec is None or handle not in fields:
        raise WireError("rpc_argument_layout")
    row = source[index]
    _, name, crc, kind = spec
    actual = fields[handle][0]
    if (not parameter_name(actual, name, crc) or not declares(fields, handle, actual, crc)
            or row["compatible_checksum"] != crc or row["field_name"] != method.name + "." + actual):
        raise WireError("rpc_argument_declaration")
    if kind == "array":
        value = array(row, build, declarations, saved=False)
        if value is None:
            raise WireError("rpc_array")
    else:
        reader = "code" + kind[4:] if kind.startswith("enum") else kind
        value = decode(reader, row["raw_bits"], row["bit_count"])
        _projection(row, reader, value)
    return Parameter(name, crc, handle, kind, index, offset, row["bit_count"], value)


def method_call(build, declarations, source, raw, bit_count, *, saved):
    """Decode one complete original payload or raise WireError without returning a prefix."""
    bits = window(raw, bit_count)
    if saved is not False or not source:
        raise WireError("rpc_scope")
    first = source[0]
    if not all(same_coordinates(row, first) and field_scope(row, None) for row in source):
        raise WireError("rpc_coordinates")
    receiver, h = first["group_path"], first["handle"]
    body = {0: "zero", 9: "omitted"}.get(bit_count, "parameters")
    options = []
    for m in method_bindings(build, receiver, h, saved=False):
        if m.body != body or not owned(first, m.component) or declarations.slots.get(receiver) != m.slots:
            continue
        fields = group_fields(declarations, receiver, m.slots, False)
        if fields and declares(fields, h, m.name, m.checksum):
            options.append(m)
    if not options:
        raise WireError("rpc_declaration")
    method = options[0]
    group = method.parameters
    if group is None:
        return _marker(method, source, raw, bit_count)
    if (parameter_group(declarations.members, receiver, method.name) != group.path
            or declarations.slots.get(group.path) != group.slots):
        raise WireError("rpc_parameter_group")
    fields = group_fields(declarations, group.path, group.slots, False)
    if not fields or bits.read(1):
        raise WireError("rpc_header")
    args = []
    i = 0
    while key := bits.packed():
        handle = key - 1
        if handle >= min(64, group.slots) or (args and handle <= args[-1].handle):
            raise WireError("rpc_argument_order")
        width = bits.packed()
        offset = bits.pos
        first_child = i
        while i < len(source) and source[i]["compatible_checksum"] is None:
            i += 1
        if i >= len(source):
            raise WireError("rpc_missing_argument")
        row = source[i]
        if (not valid_window(row["raw_bits"], row["bit_count"], width)
                or row["raw_bits"] != bits.take_bytes(width)):
            raise WireError("rpc_argument_bits")
        arg = _parameter(build, declarations, method, fields, source, i, handle, offset)
        _children(row, source[first_child:i], arg.value)
        args.append(arg)
        i += 1
    bits.finish()
    handles = tuple(a.handle for a in args)
    matches = [m for m in options if m.parameters == group and m.handles == handles]
    if not args or i != len(source) or len(matches) != 1:
        raise WireError("rpc_layout")
    return MethodCall(matches[0], bit_count, sum(a.bit_count for a in args), tuple(args))
