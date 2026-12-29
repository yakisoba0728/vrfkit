"""Original ClassNetCache call verification alongside reflection_properties.

method_call needs the original RPC bytes, this call's source slice and both
live slot counts. A flat fields export cannot prove a boundary. Query
individual scalar and array arguments separately when the original payload
or the packet-local bounds are unavailable. Handles and row indices start
at zero. A method layout lists transmitted arguments only. The two 13.01
handle-only modifier receivers also require this packet's object registry.
"""
from __future__ import annotations

from collections import defaultdict
from functools import cache
from typing import NamedTuple

from export_scan import RELEASE_PREFIX, is_u32
from reflection_arrays import ArrayUpdate, array
from reflection_properties import _projection
from reflection_schema import (declares, group_fields, measured, owned, parameter_group,
                               parameter_name, rows)
from reflection_values import Name, decode, window
from wire_bits import WireError, check_typed_column, field_scope, same_coordinates, valid_window


class ParameterGroup(NamedTuple):
    path: str
    slots: int


class ArgumentSource(NamedTuple):
    handle_only: bool = False
    agreeing: ParameterGroup | None = None


class ModifierChange(NamedTuple):
    calling_player: int
    new_value: bool | None
    selected_display_name: dict | None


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


class EffectKey(NamedTuple):
    effect_id: int
    source_id: Name
    local: bool
    transient: bool


class EffectLocation(NamedTuple):
    position: tuple
    rotation: tuple


class EffectTransform(NamedTuple):
    rotation_xyz: tuple
    translation: tuple
    scale: tuple
    socket: Name | None


class EffectCommand(NamedTuple):
    method: str
    manager: int | None
    container: int | None
    wait_on_actor: int
    id: EffectKey | None
    pose: EffectLocation | EffectTransform | None
    floats: ArrayUpdate | None
    vectors: ArrayUpdate | None
    objects: ArrayUpdate | None
    local_only: bool | None
    triggering_controller: int | None
    alliance_filter: int | None
    start_movement_time: float | None
    timestamp: float | None


class BombEvent(NamedTuple):
    method: str
    role: str | None
    participant: int | None
    site: int | None
    location: tuple | None
    checkpoint: int | None
    progress: float | None


class Alarm(NamedTuple):
    calling_character: int
    spotted: ArrayUpdate | None


class OrbPickup(NamedTuple):
    gatherer: int
    orb: int


class LifeParticipants(NamedTuple):
    kind: str
    damager: int | None
    downed: int


class LifePoint(NamedTuple):
    component: int
    bone: Name
    wall_penetration: bool
    falloff_multiplier: float
    direction: tuple
    impact_location: tuple
    impact_normal: tuple
    bone_relative_location: tuple


class LifeNotice(NamedTuple):
    method: str
    participants: LifeParticipants
    damage_taken: float
    damage_dealt: float
    killed_target: bool
    alive_after_damage: bool
    instigator: int
    causer: int
    origin: tuple
    equippable: int
    second_equippable: int | None
    icon_override: int | None
    damage_type: int
    changes: ArrayUpdate | None
    instigator_pawn: int
    damager_player_state: int
    kill_credit_player_state: int | None
    regional_damage: int
    character: int
    net_timestamp: float
    respawn_number: int
    change_index: int
    victim_respawn_number: int
    zoomed: bool
    in_focus_mode: bool
    point: LifePoint | None
    recovers_instantly: bool | None
    kills_for_downer: int | None
    kills_for_downed: int | None


class VoiceLine(NamedTuple):
    request: str
    event: int
    priority: int
    to_self: bool | None
    to_allies: bool | None
    to_enemies: bool | None
    to_specific_allies: bool | None
    queue_timeout: float | None
    must_be_in_range_to_start: float | None
    switches: ArrayUpdate | None
    waits_on_announcer: bool | None
    initial_delay: float | None
    random_seed: int
    wait_on_character: int | None
    specific_allies: ArrayUpdate | None


class MethodCall(NamedTuple):
    method: Method
    payload_bits: int
    parameter_bits: int
    arguments: tuple[Parameter, ...]
    argument_source: ArgumentSource = ArgumentSource()

    def damage_response(self):
        """A supplied UDamageResponse pointer. Keep an explicit zero distinct from omission."""
        if self.method.name == "HandleTargetDeath":
            return self.scalar(1)
        if self.method.name == "MulticastReceivePlayerTemporaryDeathEvent":
            return self.scalar(2)
        return None

    def modifier_change(self):
        """Keep an omitted Boolean distinct from an explicit false or a text choice."""
        if self.method.name == "ClientNotifyValueChanged":
            if self.method.receiver == _CHANGE:
                return ModifierChange(self.scalar(0), None, self.scalar(1))
            return ModifierChange(self.scalar(0), self.scalar(1), None)

    def argument(self, handle):
        if type(handle) is int:
            return next((a for a in self.arguments if a.handle == handle), None)
        return None

    def named(self, name):
        """Keep all occurrences, including the two X and Y fields in a node grid."""
        return tuple(a for a in self.arguments if a.name == name)

    def unique_argument(self, name):
        hits = self.named(name)
        return hits[0] if len(hits) == 1 else None

    def scalar_named(self, name):
        arg = self.unique_argument(name)
        return arg.value if arg is not None and arg.kind != "array" else None

    def array_named(self, name):
        arg = self.unique_argument(name)
        return arg.value if arg is not None and arg.kind == "array" else None

    def scalar(self, handle):
        arg = self.argument(handle)
        return arg.value if arg is not None and arg.kind != "array" else None

    def array(self, handle):
        arg = self.argument(handle)
        return arg.value if arg is not None and arg.kind == "array" else None

    def force_cleanup(self):
        if self.method.name == "NetMulticastEnforceEndOfLifeCleanup":
            return self.array_named("ModulesCleanedUpByServer")
        return None

    def voice_line(self):
        """The raw event reference and supplied request arguments. Playback is unknown."""
        if self.method.name == "TriggerVOLineToAll":
            target, distance, switches = "all", "Must Be in Range to Start", "AkSwitchArray"
        elif self.method.name == "TriggerVOLineToTeam":
            target, distance, switches = "team", "MustBeInRangeToStart", "AKSwitchArray"
        else:
            return None
        get = self.scalar_named
        return VoiceLine(target, get("Event"), get("Priority"), get("ToSelf"), get("ToAllies"),
                         get("ToEnemies"), get("ToSpecificAllies"), get("QueueTimeout"), get(distance),
                         self.array_named(switches), get("WaitsOnAnnouncer"), get("InitialDelay"),
                         get("RandomSeed"), get("WaitOnCharacter"), self.array_named("SpecificAllies"))

    def life_notification(self):
        """Keep both equipment references, nulls, optional changes and participant kinds."""
        name = self.method.name
        get = self.scalar_named
        point = None
        if name in ("MulticastReceivePlayerTemporaryDeathEvent_Point", "MulticastReceivePlayerDownedEvent_Point"):
            point = LifePoint(get("DamagedComponent"), get("DamagedBone"), get("bIsWallPenetration"),
                              get("FalloffMultiplier"), get("DamageDirection"), get("DamageImpactLocation"),
                              get("DamageImpactNormal"), get("DamageImpactBoneRelativeLocation"))
        elif name not in ("MulticastReceivePlayerTemporaryDeathEvent_Base", "MulticastReceivePlayerDownedEvent_Base"):
            return None
        if get("DownedCharacter") is None:
            pair = LifeParticipants("players", get("DamagerPlayer"), get("DownedPlayer"))
        else:
            pair = LifeParticipants("characters", get("DamagerCharacter"), get("DownedCharacter"))
        equipment = self.named("EquippableUsed")
        return LifeNotice(
            name, pair, get("DamageTaken"), get("DamageDealt"), get("bDamageKilledTarget"),
            get("bAliveAfterDamage"), get("EventInstigator"), get("DamageCauser"), get("DamageOrigin"),
            self.scalar(9), equipment[1].value if len(equipment) == 2 else None, get("DamageIconOverride"),
            get("DamageType"), self.array_named("LifeChangeEvents"), get("EventInstigatorPawn"),
            get("DamagerPlayerState"), get("KillCreditPlayerState"), get("RegionalDamage"),
            get("Character"), get("NetTimestamp"), get("RespawnNumber"), get("LifeChangeEventIndex"),
            get("VictimRespawnNumber"), get("bEquippableUsedZoomed"), get("bEquippableUsedInFocusMode"),
            point, get("bRecoversInstantly"), get("KillsForDowner"), get("KillsForDowned"))

    def effect(self):
        """Nine verified methods. Preserve FName representation, clocks and omitted arrays."""
        name, scalar = self.method.name, self.scalar_named
        if name in ("MulticastPlayContinuousEffect", "MulticastPlayContinuousEffectFromClient",
                    "MulticastPlayOneShotEffect", "MulticastPlayOneShotEffectFromClient"):
            pose = EffectTransform(scalar("249"), scalar("Translation"), scalar("Scale3D"),
                                   scalar("AttachSocket"))
        elif name in ("ClientPlayOneShotEffectAtLocation", "ReplayPlayOneShotEffectAtLocation",
                      "ReplayRecordContinuousEffect", "ReplayRecordOneShotEffect"):
            pose = EffectLocation(scalar("248"), scalar("249"))
        elif name == "MulticastUpdateContinuousEffect":
            pose = None
        else:
            return None
        identity = None
        if name in ("MulticastPlayContinuousEffect", "MulticastPlayContinuousEffectFromClient",
                    "MulticastUpdateContinuousEffect"):
            identity = EffectKey(scalar("EffectID"), scalar("SourceID"), scalar("bLocalEffect"),
                                 scalar("bTransient"))
        return EffectCommand(name, scalar("EffectManagerComponent"), scalar("EffectContainer"),
                             scalar("WaitOnReplicationActor"), identity, pose,
                             self.array_named("FloatValues"), self.array_named("VectorValues"),
                             self.array_named("ObjectValues"), scalar("bLocalOnly"),
                             scalar("ClientControllerThatTriggered"), scalar("AllianceFilter"),
                             scalar("StartMovementTime"), scalar("TimeStamp"))

    def bomb_event(self):
        """The raw participant reference has the role named by this method's argument."""
        if self.method.receiver == "/Game/GameModes/Components/Comp_BombEvents.Comp_BombEvents_C_ClassNetCache":
            participant = next((a for a in self.arguments if a.kind == "ref"), None)
            return BombEvent(self.method.name, participant.name if participant else None,
                             participant.value if participant else None, self.scalar_named("PlantSite"),
                             self.scalar_named("PlantLocation"), self.scalar_named("CheckpointNumber"),
                             self.scalar_named("Progress"))

    def orb_pickup(self):
        if self.method.name == "OrbPickedUpRPC":
            return OrbPickup(self.scalar(0), self.scalar(1))

    def alarm(self):
        if self.method.name == "SoundTheAlarm":
            return Alarm(self.scalar(4), self.array(0))

    def map_locations(self):
        if self.method.name == "MulticastRespondToValidSingleMapClick":
            return (self.scalar(0),)
        if self.method.name == "MulticastRespondToValidMapClick":
            return tuple(p.coordinates for p in self.array(0).points())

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
    2985638132: "ChangedComponent", 2384793873: "LifeResult",
    1890135745: "DeltaLife", 592661714: "bAliveAfterChange",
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


_ROOT = "/Game/GameModes/Modifiers/"
_GHOST = _ROOT + "GhostInputModifier.GhostInputModifier_C_ClassNetCache"
_CHANGE = _ROOT + "CharacterChangeModifier.CharacterChangeModifier_C_ClassNetCache"
_INPUT = _ROOT + "BaseBoolInputModifier.BaseBoolInputModifier_C:ClientNotifyValueChanged"
_BOOL = _ROOT + "BaseBoolModifier.BaseBoolModifier_C:ClientNotifyValueChanged"
_CHOICE = _ROOT + "BaseChoicesModifier.BaseChoicesModifier_C:ClientNotifyValueChanged"


def _origin(build, method, first, declarations, registry):
    receiver = method.receiver
    path = parameter_group(declarations.members, receiver, method.name)
    if receiver not in (_GHOST, _CHANGE) or build != RELEASE_PREFIX + "13.01":
        if path != method.parameters.path:
            raise WireError("rpc_parameter_group")
        return ArgumentSource()
    choice = receiver == _CHANGE
    actor, obj = first["actor_net_guid"], first["object_net_guid"]
    component = "CharacterChangeModifier" if choice else "GhostInputModifier"
    if (path is not None or method.parameters.path != (_CHOICE if choice else _INPUT)
            or (obj | actor) & 1 or registry is None or registry.get(obj) != (component, actor)
            or not is_u32(registry[obj][1])):
        raise WireError("rpc_modifier_component")
    candidates = {k for k in declarations.members if k.endswith(":ClientNotifyValueChanged")}
    if not {_BOOL, _INPUT} <= candidates <= {_BOOL, _INPUT, _CHOICE} or choice and _CHOICE not in candidates:
        raise WireError("rpc_modifier_declarations")
    for group in candidates:
        fields = group_fields(declarations, group, 3, True)
        second = ("SelectedDisplayName", 1039992496) if group == _CHOICE else ("NewValue", 2686166430)
        if (not fields or not declares(fields, 0, "CallingPlayer", 1044773357)
                or not declares(fields, 1, *second) or 2 in fields):
            raise WireError("rpc_modifier_conflict")
    return ArgumentSource(True, None if choice else ParameterGroup(_BOOL, 3))


def _modifier_value(name, width, value):
    if name == "CallingPlayer":
        return width == 8 and value != 0 and not value & 1
    if name == "NewValue":
        return width == 1 and type(value) is bool
    if name == "SelectedDisplayName":
        return (width in (689, 713) and value["kind"] == "string_table" and not value["flags"]
                and not value["table"]["number"] and bool(value["table"]["name"]) and bool(value["key"])
                and "\0" not in value["table"]["name"] and "\0" not in value["key"])
    return False


def _parameter(build, declarations, method, fields, source, index, handle, offset, origin):
    spec = _argument_layout(build, method.parameters, handle, False)
    if spec is None or handle not in fields:
        raise WireError("rpc_argument_layout")
    row = source[index]
    _, name, crc, kind = spec
    actual = fields[handle][0]
    if not parameter_name(actual, name, crc) or not declares(fields, handle, actual, crc):
        raise WireError("rpc_argument_declaration")
    if origin.handle_only:
        if row["compatible_checksum"] is not None or row["field_name"] != f"{method.name}._h{handle}":
            raise WireError("rpc_placeholder")
        check_typed_column(row, None, "rpc_placeholder_projection")
    elif row["compatible_checksum"] != crc or row["field_name"] != method.name + "." + actual:
        raise WireError("rpc_argument_declaration")
    if kind == "array":
        value = array(row, build, declarations, saved=False)
        if value is None:
            raise WireError("rpc_array")
    else:
        reader = "code" + kind[4:] if kind.startswith("enum") else kind
        value = decode(reader, row["raw_bits"], row["bit_count"])
        _projection(row, reader, value)
        if origin.handle_only and not _modifier_value(name, row["bit_count"], value):
            raise WireError("rpc_modifier_value")
    return Parameter(name, crc, handle, kind, index, offset, row["bit_count"], value)


def method_call(build, declarations, source, raw, bit_count, *, saved, registry=None):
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
    origin = _origin(build, method, first, declarations, registry)
    if declarations.slots.get(group.path) != group.slots:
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
        while not origin.handle_only and i < len(source) and source[i]["compatible_checksum"] is None:
            i += 1
        if i >= len(source):
            raise WireError("rpc_missing_argument")
        row = source[i]
        if (not valid_window(row["raw_bits"], row["bit_count"], width)
                or row["raw_bits"] != bits.take_bytes(width)):
            raise WireError("rpc_argument_bits")
        arg = _parameter(build, declarations, method, fields, source, i, handle, offset, origin)
        _children(row, source[first_child:i], arg.value)
        args.append(arg)
        i += 1
    bits.finish()
    handles = tuple(a.handle for a in args)
    matches = [m for m in options if m.parameters == group and m.handles == handles]
    if not args or i != len(source) or len(matches) != 1:
        raise WireError("rpc_layout")
    return MethodCall(matches[0], bit_count, sum(a.bit_count for a in args), tuple(args), origin)
