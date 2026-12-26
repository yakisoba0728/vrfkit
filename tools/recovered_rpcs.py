"""Strict, opt-in reader for single-call ClassNetCache payloads.

An actor or component name identifies a candidate. Select a measured layout
before reading any bits. The call must exhaust the raw row and each leaf
must exhaust its declared interval. Parameter offsets include the outer
envelope and start at bit zero of the original raw row.
"""
from __future__ import annotations

from dataclasses import dataclass
import math
import struct

import rpc_signatures as sig
from export_scan import is_u32
from replication_schema import main_declarations
from wire_bits import ExactBits, WireError, check_typed_column, field_scope, same_coordinates


def check_field(row, column, reason, *, expected=None):
    """Check both the main stream coordinates and any supplied scalar evidence."""
    if (not field_scope(row, None) or not same_coordinates(row, row)
            or not is_u32(row["bit_count"])):
        raise WireError(reason)
    check_typed_column(row, column, reason, expected=expected)


@dataclass(frozen=True)
class Schema:
    build: str
    declarations: dict
    checkpoint_slots: dict

    @classmethod
    def read(cls, manifest, checkpoint_slots):
        """Only the main manifest supplies member names and checksums.
        Checkpoint groups can corroborate or contradict a slot count."""
        return cls(manifest["replay_build"], main_declarations(manifest), checkpoint_slots)

    def require(self, path, handle, name, checksum):
        declarations = self.declarations.get(path)
        if declarations is None or declarations.get(handle) != (name, checksum):
            raise WireError("declaration_mismatch")


# Recent exports bind these calls directly to the Blueprint. Only older
# unresolved rows carry the outer envelope that decode() expects.
ARMOR_CACHE = sig.DAMAGE_CLASSES[sig.ARMOR] + sig.CNC


def armor_function(schema, handle):
    """Check the Blueprint declaration before reading a split call or an old body."""
    if not is_u32(handle) or handle not in sig.DAMAGE:
        raise WireError("armor_function")
    fn = sig.DAMAGE[handle]
    schema.require(ARMOR_CACHE, handle, fn.name, fn.checksum)
    return fn


_ARRAY_LIMITS = {"WorldLocation": 2, "DamageResponseList": 3, "AkSwitchArray": 1}
_DAGGER_PATHS = frozenset(f"Projectile_Wushu_X_Dagger{i}_C" for i in range(1, 6))
_BURST_DAGGER_PATHS = frozenset(f"Projectile_Wushu_X_Dagger{i}_BurstFalloff_C" for i in range(1, 6))


def _members(bits):
    """One-based increasing handles and a mandatory zero terminator."""
    fields = {}
    previous = -1
    while encoded := bits.packed():
        handle = encoded - 1
        if handle <= previous or len(fields) == 8:
            raise WireError("member_order")
        previous = handle
        width = bits.packed()
        if not width:
            raise WireError("empty_member")
        fields[handle] = bits.take(width)
    return fields


def _finite(bits, fmt, width):
    values = struct.unpack(fmt, bits.take_bytes(width))
    if not all(math.isfinite(v) for v in values):
        raise WireError("nonfinite_number")
    return values


def _vector(bits, name):
    xyz = _finite(bits, "<ddd", 192)
    length2 = sum(v * v for v in xyz)
    if name == "249" and length2 > 1.000001:
        raise WireError("quaternion_norm")
    if name == "Scale3D" and xyz != (1.0, 1.0, 1.0):
        raise WireError("unmeasured_scale")
    if name == "FiringDireciton" and abs(length2 - 1.0) > 0.00001:
        raise WireError("direction_norm")
    return list(xyz)


def _reference(bits, static):
    ref = bits.packed()
    if not ref or ref % 2 != int(static):
        raise WireError("reference_kind")
    return ref


def _array(bits, name, nested):
    size = bits.packed()
    limit = _ARRAY_LIMITS[name]
    if not 1 <= size <= limit:
        raise WireError("array_count")
    expected = tuple(h for h, _, _ in nested)
    result = []
    for i in range(size):
        if bits.packed() != i + 1:
            raise WireError("array_index")
        members = _members(bits)
        if tuple(members) != expected:
            raise WireError("array_members")
        if name == "WorldLocation":
            value = _vector(members[1], name)
        elif name == "DamageResponseList":
            # Explicit null pointers are transmitted. Their count alone
            # cannot identify a victim or establish the number of hits.
            value = members[4].packed()
            if value:
                raise WireError("unmeasured_damage_response")
        else:
            # The two Blueprint switch members are always zero here. Keep
            # their 32-bit words without assigning a C++ type or an enum.
            first, second = expected
            value = {"group_word": members[first].read(32), "state_word": members[second].read(32)}
            if any(value.values()):
                raise WireError("unmeasured_switch")
        for member in members.values():
            member.finish()
        result.append(value)
    if bits.packed():
        raise WireError("array_terminator")
    return result


def _value(leaf, name, bits, nested, registry):
    if name in ("NewLife", "NewNetExpireTime", "NewDuration"):
        number, = _finite(bits, "<f", 32)
        if number <= 0 or (name == "NewLife" and leaf == sig.ARMOR and number > 50):
            raise WireError("number_range")
        return number
    if name in ("bNewAlive", "bShouldPlayFXC", "ToSelf", "ToAllies", "ToEnemies", "NewGameplayActive"):
        if not bits.read(1):
            raise WireError("unmeasured_flag")
        return True
    if name == "NewDamageOwner":
        ref = _reference(bits, False)
        path, outer = registry.get(ref, (None, None))
        if path != "DamageHandlerComponent" or not outer:
            raise WireError("damage_handler")
        return {"net_guid": ref, "outer_net_guid": outer}
    if name == "DamageCauser":
        if bits.remaining() not in (16, 24):
            raise WireError("causer_width")
        return _reference(bits, False)
    if name == "VictimCharacter":
        return _reference(bits, False)
    if name == "NewState":
        value = bits.read(3)
        if value not in (2, 3, 4, 5, 6):
            raise WireError("trap_state")
        return value
    if name == "NewPhase":
        value = bits.read(8)
        if value not in (2, 3, 4, 5, 6):
            raise WireError("unmeasured_phase")
        return value
    if name == "Response":
        value = bits.read(8)
        if value:
            raise WireError("unmeasured_response")
        return value
    if name in ("Event", "ProjectileFired"):
        ref = _reference(bits, True)
        path, outer = registry.get(ref, (None, None))
        if name == "Event":
            if not path or not path.startswith("Play_VO_Announcer_"):
                raise WireError("static_reference")
            package = registry.get(outer, (None, None))[0]
            if not package or package.rsplit("/", 1)[-1] != path:
                raise WireError("event_package")
        else:
            allowed = (_BURST_DAGGER_PATHS if leaf == "BurstProjectileFireState"
                       else _DAGGER_PATHS)
            if path not in allowed:
                raise WireError("static_reference")
        return {"net_guid": ref, "path": path}
    if name == "Priority":
        value = bits.read(3)
        if value != 3:
            raise WireError("unmeasured_priority")
        return value
    if name == "QueueTimeout":
        number, = _finite(bits, "<d", 64)
        if number not in (1.0, 5.0):
            raise WireError("unmeasured_timeout")
        return number
    if name == "RandomSeed":
        return bits.i32()
    if name == "RandomInt":
        value = bits.i32()
        # This is a signed integer on the wire. Every observed value was
        # positive and exactly representable at binary32 precision.
        if value <= 0 or struct.unpack("<f", struct.pack("<f", value))[0] != value:
            raise WireError("ambient_integer")
        return value
    if name in ("ClickedLocation", "BombLocation", "FiringLocation", "FiringDireciton",
                "249", "Translation", "Scale3D"):
        return _vector(bits, name)
    if name in ("WorldLocation", "DamageResponseList", "AkSwitchArray"):
        return _array(bits, name, nested)
    raise WireError("unsupported_parameter")


def _parameters(leaf, bits, function, schema, registry):
    path = function.path
    if path is None:
        bits.finish()
        return []
    if bits.read(1):
        raise WireError("parameter_checksums")
    fields = _members(bits)
    bits.finish()
    if tuple(fields) not in function.handle_sequences:
        raise WireError("parameter_handles")
    if function == sig.DURATION and not fields and leaf != "ExpandTimer":
        raise WireError("missing_duration")
    if function == sig.LIFE and 0 in fields and leaf in (sig.BLOOD, sig.PREVENT):
        raise WireError("unmeasured_life")
    parameters = []
    for h, name, checksum in function.fields:
        if h not in fields:
            continue
        schema.require(path, h, name, checksum)
        if name == "NewPhase":
            for group in ("ShooterGameState:MulticastSetPhase", "AresPlayerController:ClientGamePhaseBegin"):
                schema.require(sig.SHOOTER + group, *sig.PHASE)
        if name in ("WorldLocation", "DamageResponseList", "AkSwitchArray"):
            for entry in function.nested:
                schema.require(path, *entry)
        field = fields[h]
        offset, width = field.pos, field.remaining()
        value = _value(leaf, name, field, function.nested, registry)
        field.finish()
        parameters.append({"handle": h, "name": name, "compatible_checksum": checksum,
                           "bit_offset": offset, "bit_count": width, "value": value})
    return parameters


def _object_layout(schema, path):
    if schema.checkpoint_slots.get(path) != {sig.OBJECT_SLOTS[path]}:
        raise WireError("slot_count_conflict")
    schema.require(path, 3, "216", 4109980037)
    schema.require(path, 12, "215", 1710918439)
    if path == sig.SOUND:
        if schema.checkpoint_slots.get(sig.GAMEPLAY.path) != {2}:
            raise WireError("slot_count_conflict")
        schema.require(sig.GAMEPLAY.path, *sig.GAMEPLAY.fields[0])
    elif path == sig.EVAC:
        schema.require(path, 17, "DoorState", 1168757683)
        schema.require(path, 18, "Transition", 3431642597)
    else:
        schema.require(path, 1, "bHidden", 4123802426)


def decode(leaf, raw, width, schema, registry):
    """Read a complete call or raise WireError. The caller checks the actor,
    object name, stream and any additional evidence required by the route."""
    is_level, path, slots, functions = sig.resolve_layout(leaf, schema.build)
    observed = schema.checkpoint_slots.get(path)
    if observed is None and is_level:
        raise WireError("level_slots_missing")
    if observed is not None and observed != {slots}:
        raise WireError("slot_count_conflict")
    if leaf in sig.OBJECT_LEVELS:
        _object_layout(schema, path.removesuffix(sig.CNC))
    if path == sig.GYM + sig.CNC:
        schema.require(sig.GYM, 3, "216", 4109980037)
        schema.require(sig.GYM, 12, "215", 1710918439)
        schema.require(sig.USABLE, 1, "bIsActive", 2967469237)
        if any(schema.checkpoint_slots.get(p) != {n} for p, n in sig.PANEL_SLOTS.items()):
            raise WireError("slot_count_conflict")
    if leaf in sig.TRAPS:
        schema.require(sig.TRAP, 2, "AuthCurrentState", 419838340)
        if any(schema.checkpoint_slots.get(p) != {n} for p, n in sig.TRAP_SLOTS.items()):
            raise WireError("slot_count_conflict")
    bits = ExactBits(raw, width)
    if width % 8 and raw[-1] >> (width % 8):
        raise WireError("nonzero_padding")
    # ClassNetCache clamps a single declared slot to a two-value range.
    handle = bits.serialize_int(max(slots, 2))
    function = functions.get(handle)
    if function is None:
        raise WireError("unsupported_function")
    schema.require(path, handle, function.name, function.checksum)
    function_path = function.path
    audio_slots = sig.AUDIO_PARAM_SLOTS.get(function_path)
    if audio_slots is not None and schema.checkpoint_slots.get(function_path) != {audio_slots}:
        raise WireError("slot_count_conflict")
    body = bits.packed()
    if body != bits.remaining():
        raise WireError("call_length")
    offset = bits.pos
    parameters = _parameters(leaf, bits, function, schema, registry)
    return {
        "declaration_group": path, "slots": slots,
        "slot_evidence": "checkpoints" if observed else "measured_build",
        "function_handle": handle, "function": function.name, "function_checksum": function.checksum,
        "body_bit_offset": offset, "body_bit_count": body, "parameter_group": function_path,
        "parameters": parameters,
    }
