"""Recover retained ClassNetCache calls and anonymous instance properties.

Each replay and each checkpoint has an independent InstanceReader. Supply
the current packet's Declarations (including the live slot counts), object
registry {NetGUID: (path, outer)}, actor events and physical fields. The
source group and missing row checksum remain unchanged.
"""
from __future__ import annotations

from collections import defaultdict
from functools import cache
import re
from typing import NamedTuple

from checksum_model import EnumSignature, compatible_checksum, repeated_array_element
from export_scan import is_u32
from recovered_rpcs import _value as _instance_value
from reflection_enums import DOOR, TRANSITION
from reflection_ground import GroundEntry, ground_volume
from reflection_methods import ParameterGroup
from reflection_preserved import GameplayEffects, TAIL, UNRESOLVED, gameplay_effects
from reflection_schema import declares, group_fields, measured, rows, spelling
from reflection_values import Delta, Field, decode, delta, read_delta, window
from wire_bits import VALUE_COLUMNS, WireError

NATIVE = "/Script/ShooterGame.MapTargetingStateComponent_ClassNetCache"


class Instance(NamedTuple):
    name: str
    source: str
    context: str


class InstanceMethod(NamedTuple):
    instance: Instance
    receiver: str
    slots: int
    handle: int
    name: str
    checksum: int
    parameters: ParameterGroup | None
    body: str
    handles: tuple[int, ...]
    coverage: str


class InstanceArgument(NamedTuple):
    handle: int
    name: str
    checksum: int
    bit_offset: int
    bit_count: int
    value: object


class InstanceCall(NamedTuple):
    method: InstanceMethod
    body_bit_offset: int
    body_bit_count: int
    arguments: tuple[InstanceArgument, ...]

    def argument(self, handle):
        if is_u32(handle):
            return next((a for a in self.arguments if a.handle == handle), None)
        return None

    def scalar(self, handle):
        a = self.argument(handle)
        return a.value if a and not isinstance(a.value, Delta) else None

    def array(self, handle):
        a = self.argument(handle)
        return a.value if a and isinstance(a.value, Delta) else None

    def damage_response(self):
        """Only explicit null response pointers have been measured on this route."""
        return self.scalar(1) if self.method.name == "MulticastKillOrAssist" else None

    def phase_code(self):
        return self.scalar(0) if self.method.name == "OnPhaseChangeEvent" else None

    def life(self):
        if self.method.name == "MulticastNotifySetLife":
            return self.scalar(0), self.scalar(1)
        return None

    def map_locations(self):
        if self.method.name == "MulticastRespondToValidSingleMapClick":
            return (self.scalar(0),)
        if self.method.name == "MulticastRespondToValidMapClick":
            return tuple(e.members[0].value for e in self.array(0).edits)
        return None


def _key(group):
    return group.partition("_UAID_")[0] if isinstance(group, str) else None


@cache
def _methods():
    index = defaultdict(list)
    for leaf, mode, context, receiver, size, h, name, crc, path, plen, shape, mask in rows("instance_methods"):
        group = None if path == "-" else ParameterGroup(path, int(plen))
        handles = tuple(map(int, shape.split(","))) if group else ()
        body = "parameters" if group else shape
        index[leaf].append(InstanceMethod(Instance(leaf, mode, context), receiver, int(size), int(h),
                                          name, int(crc), group, body, handles, mask))
    return index


@cache
def _parameters():
    index = defaultdict(list)
    for path, slots, h, name, crc, kind, parent, fp, mask in rows("instance_parameters"):
        key = ParameterGroup(path, int(slots)), int(h), None if parent == "-" else int(parent)
        index[key].append((name, int(crc), kind, None if fp == "-" else int(fp), mask))
    return index


def instance_methods(build, group, *, saved):
    """All measured layouts for a candidate instance, before inspecting a payload."""
    for m in _methods().get(_key(group), ()):
        if measured(m.coverage, build, saved):
            yield m


def _matches(spec, row, registry, opened):
    actor, obj, group = row["actor_net_guid"], row["object_net_guid"], row["group_path"]
    if (not opened or opened["event"] != "open" or not is_u32(actor) or not actor
            or not all(is_u32(r[k]) for r in (row, opened) for k in ("actor_net_guid", "channel_index", "packet_id"))
            or opened["actor_net_guid"] != actor or opened["channel_index"] != row["channel_index"]
            or opened["packet_id"] > row["packet_id"]):
        return False
    if spec.source in ("level", "placed"):
        if not actor & 1 or opened["class_path"] is not None or obj is not None:
            return False
        if spec.source == "placed":
            prefix, _, suffix = group.partition("_UAID_")
            if prefix != spec.name or re.fullmatch(r"[A-F0-9]{18}_[0-9]{10}", suffix) is None:
                return False
        elif group != spec.name:
            return False
        name, level = registry.get(actor, (None, None))
        if name != group or not is_u32(level) or not level:
            return False
        label, world = registry.get(level, (None, None))
        return (label == "PersistentLevel" and is_u32(world) and bool(world)
                and registry.get(world, (None,))[0] == spec.context)
    if actor & 1 or opened["class_path"] != spec.context or group != spec.name:
        return False
    if spec.source == "actor":
        return obj is None
    if spec.source == "nested":
        if not is_u32(obj) or not obj & 1:
            return False
        name, parent = registry.get(obj, (None, None))
        if name != group or not is_u32(parent) or not parent or parent & 1 or parent == actor:
            return False
        label, outer = registry.get(parent, (None, None))
        return label == "GroundVolume" and is_u32(outer) and outer == actor
    component = "MapTargetingState" if spec.source == "map" else group
    if not is_u32(obj) or not obj or obj == actor or obj & 1:
        return False
    name, outer = registry.get(obj, (None, None))
    return name == component and is_u32(outer) and outer == actor


def _receiver(method, declarations):
    leaf = method.instance.name
    if leaf in ("Trap Component", "TrapComp"):
        path, slots = "/Script/ShooterGame.TrapComponent", 4
        expected = [(2, "AuthCurrentState", 419838340)]
    elif leaf == "BP_Pot_2":
        path, slots = "/Game/VFX/Blueprint/BP_Pot_3.BP_Pot_3_C", 15
        expected = [(3, "216", 4109980037), (12, "215", 1710918439)]
    else:
        return
    fields = group_fields(declarations, path, slots, True)
    if fields is None or not all(declares(fields, *item) for item in expected):
        raise WireError("instance_declaration")


def _frame(row, slots, mapped):
    raw, n = row["raw_bits"], row["bit_count"]
    if mapped and n == 0 and raw is None:
        raw = b""
    elif not n:
        raise WireError("instance_projection")
    bits = window(raw, n)
    if mapped:
        h, width = row["handle"], n
    else:
        h, width = bits.serialize_int(max(2, slots)), bits.packed()
    if h >= slots or width != bits.remaining():
        raise WireError("instance_length")
    offset = bits.pos
    fields = {}
    body = "zero"
    if width:
        if bits.read(1):
            raise WireError("instance_checksums")
        previous = -1
        while k := bits.packed():
            ph = k - 1
            size = bits.packed()
            if not size or not previous < ph < 64 or len(fields) >= 8:
                raise WireError("instance_handles")
            previous = ph
            fields[ph] = bits.take(size)
        bits.finish()
        body = "parameters" if fields else "omitted"
    return h, offset, width, body, fields


def _parameter(build, group, fields, handle, parent, saved):
    actual, check = fields.get(handle, (None, None))
    candidates = [(name, crc, kind) for name, crc, kind, fp, mask in _parameters().get((group, handle, parent), ())
                  if measured(mask, build, saved) and is_u32(check) and check == crc and spelling(actual, name, fp)]
    if len(candidates) != 1:
        raise WireError("instance_parameter")
    if check == 3965480401 and repeated_array_element(fields, parent, "FVector") is None:
        raise WireError("instance_vector")
    return candidates[0]


def _array(name, root, bits, resolve):
    value = read_delta(bits, root, resolve)
    maximum = {"WorldLocation": 2, "DamageResponseList": 3, "AkSwitchArray": 1}[name]
    if not 1 <= value.capacity == len(value.edits) <= maximum:
        raise WireError("instance_array")
    for edit in value.edits:
        if len(edit.members) != (2 if name == "AkSwitchArray" else 1):
            raise WireError("instance_children")
        if name == "DamageResponseList" and edit.members[0].value:
            raise WireError("instance_response")
        if name == "AkSwitchArray" and any(m.value != bytes(4) for m in edit.members):
            raise WireError("instance_switch")
    return value


def _scalar(method, name, bits, registry, declarations):
    leaf = method.instance.name
    if name in ("ProjectileFired", "Event") and bits.remaining() != 16:
        raise WireError("instance_static_reference")
    if name == "VictimCharacter" and bits.remaining() not in (16, 24):
        raise WireError("instance_victim")
    if name == "NewPhase":
        for path in ("/Script/ShooterGame.ShooterGameState:MulticastSetPhase",
                     "/Script/ShooterGame.AresPlayerController:ClientGamePhaseBegin"):
            if not declares(declarations.members.get(path, {}), 0, "NewPhase", 3954716686):
                raise WireError("instance_phase")
    if name == "Response":
        if bits.packed() != 0:
            raise WireError("instance_response")
        bits.finish()
        return 0
    value = _instance_value(leaf, name, bits, (), registry)
    bits.finish()
    if name == "NewState":
        wall = method.instance.context.endswith(".GameObject_Nox_WallTrap_C")
        if value not in ((2, 3, 4, 5) if wall else (2, 4, 5, 6)):
            raise WireError("instance_state")
    if isinstance(value, dict):
        return value["net_guid"]
    return tuple(value) if isinstance(value, list) else value


def instance_call(row, build, declarations, registry, opened, *, saved):
    """One whole call. None means unrelated, a selected refusal raises WireError."""
    group = row["group_path"]
    mapped = group == NATIVE and row["field_name"] is None
    if not mapped and row["field_name"] != UNRESOLVED or _key(group) not in _methods():
        return None
    if (row["compatible_checksum"] is not None or any(row[k] is not None for k in VALUE_COLUMNS)
            or not is_u32(row["handle"]) or not mapped and row["handle"] != 2**32 - 1):
        raise WireError("instance_projection")
    choices = [m for m in instance_methods(build, group, saved=saved)
               if (m.instance.source == "map") == mapped and _matches(m.instance, row, registry, opened)]
    if not choices or len({(m.receiver, m.slots) for m in choices}) != 1:
        raise WireError("instance_scope")
    receiver, slots = choices[0].receiver, choices[0].slots
    cnc = group_fields(declarations, receiver, slots, True)
    if mapped:
        native = group_fields(declarations, NATIVE, slots, True)
        if native is None or row["handle"] in native:
            raise WireError("instance_conflict")
    h, offset, width, body, windows = _frame(row, slots, mapped)
    found = [m for m in choices if m.handle == h and m.body == body and m.handles == tuple(windows)]
    if len(found) != 1 or cnc is None or not declares(cnc, h, found[0].name, found[0].checksum):
        raise WireError("instance_method")
    method, = found
    _receiver(method, declarations)
    args = []
    if method.parameters:
        pg = method.parameters
        fields = group_fields(declarations, pg.path, pg.slots, True)
        if fields is None:
            raise WireError("instance_parameters")

        def resolve(parent, handle):
            return _parameter(build, pg, fields, handle, parent.handle, saved)[1:]

        for ph, bits in windows.items():
            name, crc, kind = _parameter(build, pg, fields, ph, None, saved)
            pos, size = bits.pos, bits.remaining()
            if kind == "array":
                value = _array(name, Field(ph, crc), bits, resolve)
            else:
                value = _scalar(method, name, bits, registry, declarations)
            args.append(InstanceArgument(ph, name, crc, pos, size, value))
    return InstanceCall(method, offset, width, tuple(args))


_CODES = {spec.checksum: (spec, observed) for spec, observed in (
    (DOOR, range(4)), (TRANSITION, range(2)),
    (EnumSignature("AuthCurrentState", "ETrapState", 3, 0, 419838340), range(1, 6)),
    (EnumSignature("NewGamePhase", "EAresGamePhase", 8, 0, 3610393292), range(2, 6)),
    (EnumSignature("Role", "TEnumAsByte<ENetRole>", 3, 0, 1710918439), (3,)),
    (EnumSignature("RemoteRole", "TEnumAsByte<ENetRole>", 3, 0, 4109980037), (1,)),
)}


class _Fact(NamedTuple):
    name: str
    spelling: int | None
    kind: str
    child: int | None
    cpp: str | None
    widths: tuple[int, ...]


class InstanceBinding(NamedTuple):
    """Witness path and checksum, separate from the original anonymous row."""
    instance: Instance
    support: str
    slots: int
    handle: int
    name: str
    checksum: int
    child_checksum: int | None
    coverage: str


class InstanceProperty(NamedTuple):
    binding: InstanceBinding
    value: object

    def scalar(self):
        return None if isinstance(self.value, Delta) else self.value

    def array(self):
        return self.value if isinstance(self.value, Delta) else None

    def enum_code(self):
        spec = _CODES.get(self.binding.checksum)
        return (spec[0], self.value) if spec else None


@cache
def _facts():
    return {int(crc): _Fact(name, None if fp == "-" else int(fp), kind,
                            None if child == "-" else int(child), None if cpp == "-" else cpp,
                            tuple(map(int, widths.split(","))))
            for crc, name, fp, kind, child, cpp, widths in rows("instance_values")}


@cache
def _properties():
    index = defaultdict(list)
    for leaf, mode, context, support, size, pairs, mask in rows("instance_properties"):
        instance = Instance(leaf, mode, context)
        for pair in pairs.split(","):
            h, crc = map(int, pair.split("="))
            f = _facts()[crc]
            index[leaf, h].append(InstanceBinding(instance, support, int(size), h,
                                                  f.name, crc, f.child, mask))
    return index


def instance_bindings(build, group, handle, *, saved):
    """Candidates before owner, group size and live declaration checks."""
    if is_u32(handle):
        for spec in _properties().get((_key(group), handle), ()):
            if measured(spec.coverage, build, saved):
                yield spec


def _live_fields(binding, fact, declarations):
    b = binding
    fields = group_fields(declarations, b.support, b.slots, True)
    if fields is None:
        raise WireError("instance_support")
    name, crc = fields.get(b.handle, (None, None))
    if not is_u32(crc) or crc != b.checksum or not spelling(name, fact.name, fact.spelling):
        raise WireError("instance_declaration")
    if b.instance.source in ("level", "placed", "actor"):
        if not declares(fields, 3, "216", 4109980037) or not declares(fields, 12, "215", 1710918439):
            raise WireError("instance_roles")
    if b.instance.source == "map" and group_fields(declarations, b.instance.name, 5, True) is None:
        raise WireError("instance_native")
    if fact.kind.startswith("code") and _CODES[crc][0].classify(name, crc) != "accepted":
        raise WireError("instance_enum")
    if fact.spelling is not None and compatible_checksum(name, "int32", parent=1080220422) != crc:
        raise WireError("instance_generated")
    return fields


def _read_property(b, row, declarations, registry):
    fact = _facts()[b.checksum]
    fields = _live_fields(b, fact, declarations)
    raw, width = row["raw_bits"], row["bit_count"]
    if width not in fact.widths:
        raise WireError("instance_width")
    patch = b.instance.name == "PatchVolume"

    def shape(guid):
        return guid & 1 and registry.get(guid) == ("CapsuleComponent_0", row["object_net_guid"])

    if fact.child is None:
        value = decode(fact.kind, raw, width)
        if b.checksum in _CODES and value not in _CODES[b.checksum][1]:
            raise WireError("instance_code")
        if patch and b.handle == 2 and (value & 1 or value == row["object_net_guid"]
                                        or registry.get(value) != ("SceneRoot", row["actor_net_guid"])):
            raise WireError("instance_attached")
        if patch and b.handle == 19 and not shape(value):
            raise WireError("instance_shape")
        return value

    root = Field(b.handle, b.checksum)

    def resolve(parent, handle):
        if parent != root or handle != b.handle + 1 or not declares(fields, handle, b.name, fact.child):
            return None
        if repeated_array_element(fields, parent.handle, fact.cpp) is None:
            return None
        return fact.child, "ref"

    value = delta(raw, width, root, resolve, resize=fact.kind == "resize")
    for edit in value.edits:
        if len(edit.members) != 1:
            raise WireError("instance_children")
        guid = edit.members[0].value
        if patch and b.checksum == 810359350 and not shape(guid):
            raise WireError("instance_capsule")
        if b.checksum in (2412573141, 3019321445) and (not guid & 1 or registry.get(guid) is None):
            raise WireError("instance_static")
    return value


def instance_property(row, build, declarations, registry, opened, *, saved):
    """Query one unnamed write using this packet's live schema and actor open."""
    if row["field_name"] is not None or row["compatible_checksum"] is not None:
        return None
    group, h = row["group_path"], row["handle"]
    if (_key(group), h) not in _properties():
        return None
    if not is_u32(h) or any(row[k] is not None for k in VALUE_COLUMNS):
        raise WireError("instance_projection")
    if h in declarations.members.get(group, {}):
        raise WireError("instance_conflict")
    candidates = [b for b in instance_bindings(build, group, h, saved=saved)
                  if _matches(b.instance, row, registry, opened) and declarations.slots.get(b.support) == b.slots]
    if len(candidates) != 1:
        raise WireError("instance_scope")
    b, = candidates
    return InstanceProperty(b, _read_property(b, row, declarations, registry))


_FLAGS = {
    "DamageHandlerComponent": ("/Script/ShooterGame.DamageableComponent", "bAlive",
                               622178691, "CCCCCCCCCBCCBCCC---BBCBCCCBBC"),
    "InternalBool_NeedsToConsumePoints": (
        "/Game/Characters/States/InternalBool_StateComponent.InternalBool_StateComponent_C",
        "InternalBool", 3345644790, "---B--B--------B---BBBB---BBB"),
}


def component_flag(row, build, declarations, registry, *, saved):
    """Damage-handler and consume-point flags shared with wire::aliases."""
    group, h = row["group_path"], row["handle"]
    if group not in _FLAGS or h != 2:
        return None
    path, name, crc, mask = _FLAGS[group]
    actor, obj = row["actor_net_guid"], row["object_net_guid"]
    if (not measured(mask, build, saved) or not is_u32(h) or not is_u32(actor) or not is_u32(obj)
            or not obj or not actor or actor == obj or (actor | obj) & 1
            or registry.get(obj) != (group, actor) or h in declarations.members.get(group, {})
            or not declares(declarations.members.get(path, {}), h, name, crc)):
        raise WireError("instance_flag")
    if (row["field_name"] is not None or row["compatible_checksum"] is not None
            or any(row[k] is not None for k in VALUE_COLUMNS)):
        raise WireError("instance_projection")
    return name, decode("flag", row["raw_bits"], row["bit_count"])


class PreservedWindow(NamedTuple):
    bit_count: int
    tail: bool
    value: InstanceCall | tuple[GroundEntry, ...] | GameplayEffects


def preserved_window(row, build, declarations, registry, opened, *, saved):
    """One primary whole block or tail, including its original header.

    Additive children and named entries are outside the transport skip total.
    A retained row with no matching declaration raises WireError.
    """
    if row["field_name"] not in (UNRESOLVED, TAIL):
        return None
    value = ground_volume(row, build, declarations, registry, saved=saved)
    if value is None:
        value = instance_call(row, build, declarations, registry, opened, saved=saved)
    if value is None:
        value = gameplay_effects(row, build, declarations, registry, opened, saved=saved)
    if value is None:
        raise WireError("unclassified_window")
    return PreservedWindow(row["bit_count"], row["field_name"] == TAIL, value)


class InstanceObservation(NamedTuple):
    row_index: int
    value: InstanceCall | InstanceProperty | PreservedWindow | None
    error: str | None


class InstancePacket(NamedTuple):
    calls: tuple[InstanceObservation, ...]
    properties: tuple[InstanceObservation, ...]


class InstanceReader:
    """Keep actor opens for one ordered replay stream or checkpoint."""

    def __init__(self, build, *, saved):
        self.build = build
        self.saved = saved
        self._actors = {}
        self._last = None

    def packet(self, records, actors, declarations, registry):
        """A packet order error invalidates the reader. Row errors stay local."""
        calls, properties = [], []
        reads = ((instance_call, calls), (instance_property, properties))
        self._packet(records, actors, declarations, registry, reads, retained=False)
        return InstancePacket(tuple(calls), tuple(properties))

    def preserved_packet(self, records, actors, declarations, registry):
        """Feed one stream once, with a separate reader for ordinary packet queries."""
        out = []
        self._packet(records, actors, declarations, registry, ((preserved_window, out),), retained=True)
        return tuple(out)

    def _packet(self, records, actors, declarations, registry, reads, *, retained):
        def observe(i, row, live):
            if retained and row["field_name"] not in (UNRESOLVED, TAIL):
                return
            if not retained and row["compatible_checksum"] is not None:
                return
            opened = live.get((row["channel_index"], row["actor_net_guid"]))
            for read, output in reads:
                try:
                    value = read(row, self.build, declarations, registry, opened, saved=self.saved)
                except WireError as exc:
                    output.append(InstanceObservation(i, None, str(exc)))
                else:
                    if value is not None:
                        output.append(InstanceObservation(i, value, None))

        self._visit(records, actors, observe)

    def _visit(self, records, actors, observe):
        records, actors = tuple(records), tuple(actors)
        packet = None
        for source in (records, actors):
            for row in source:
                if any(not is_u32(row[k]) for k in ("packet_id", "actor_net_guid", "channel_index")):
                    raise WireError("instance_id")
                if packet is None:
                    packet = row["packet_id"]
                if row["packet_id"] != packet or self._last is not None and packet <= self._last:
                    raise WireError("instance_order")
        if packet is not None:
            self._last = packet
        for a in actors:
            if a["event"] == "open":
                key = a["channel_index"], a["actor_net_guid"]
                previous = self._actors.get(key)
                if previous and previous["class_path"] != a["class_path"]:
                    raise WireError("instance_actor")
                self._actors[key] = dict(a)
        for i, row in enumerate(records):
            observe(i, row, self._actors)
        for a in actors:
            if a["event"] in ("close", "dormant"):
                self._actors.pop((a["channel_index"], a["actor_net_guid"]), None)
