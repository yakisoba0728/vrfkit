"""Numeric observations with release, receiver and live member checks.

Use the declarations of the row's own stream or checkpoint. Numeric smoke
state is independent of a smoke lifetime. An external resource slot does
not select an agent hotkey. Statistic labels need separate table evidence.
"""
from __future__ import annotations

import re

from checksum_model import EnumSignature, compatible_checksum, compatible_enum_checksum
from export_scan import SAMPLED_29, release_builds
from reflection_schema import declares, resolve
from wire_bits import WireError, check_typed_column

SMOKE_BUILDS = release_builds("13.10 13.11 china-13.11")
RESOURCE_BUILDS = SMOKE_BUILDS | release_builds("13.02 13.04 13.05 13.06 13.08 13.09")
LEGACY_STATISTIC = release_builds("11.06 11.07 11.08 11.09 11.10 11.11 12.00 12.01 12.02")
RESOURCE = "/Script/ShooterGame.ExternalResourceComponent"
SMOKES = frozenset({
    "/Game/Characters/Iris/S0/Ability_E/GameObject_Iris_E_Smoke.GameObject_Iris_E_Smoke_C",
    "/Game/Characters/Mage/S0/Ability_E/GameObject_Mage_E_WorldSmoke.GameObject_Mage_E_WorldSmoke_C",
    "/Game/Characters/Sarge/S0/Ability_MapTargetSmoke/GameObject_Sarge_4_Smoke_ProductionNEW.GameObject_Sarge_4_Smoke_ProductionNEW_C",
    "/Game/Characters/Smonk/S0/Ability_E/MapTargetSmoke/GameObject_Smonk_NewSmoke.GameObject_Smonk_NewSmoke_C",
    "/Game/Characters/Smonk/S0/Ability_E/MapTargetSmoke/GameObject_Smonk_NewSmoke_PDS.GameObject_Smonk_NewSmoke_PDS_C",
    "/Game/Characters/Wraith/S0/Ability_4/Zone_Wraith_4_Smoke.Zone_Wraith_4_Smoke_C",
})

STATE = EnumSignature("State", "TEnumAsByte<SmokeState>", 3, 0, 2250887200)
EXTERNAL = EnumSignature("ExternalSlot", "EAresItemSlot", 8, 0, 4096927958)
MISSION = EnumSignature("Status", "EMissionStatus", 8, 1190129640, 2280432031)
OBJECTIVE = EnumSignature("Status", "EObjectiveStatus", 8, 4138210737, 3401222917)
DOOR = EnumSignature("DoorState", "EAresDoorState", 3, 1562472373, 1168757683)
TRANSITION = EnumSignature("Transition", "EAresDoorTransition", 2, 1562472373, 3431642597)
FRAGMENT = EnumSignature("Status", "EGroundVolumeFragmentStatus", 3, 1254803148, 2380676387)
STATISTIC = EnumSignature("Statistic_2", "ECharacterAbilityStatisticList", 7, 2611805390, 1046360960, True)
BYTE_STATISTIC = STATISTIC._replace(cpp_type="TEnumAsByte<ECharacterAbilityStatisticList>", checksum=2902927578)


def _byte(raw, bits, width):
    if (type(raw) is not bytes or len(raw) != 1 or type(bits) is not int
            or bits != width or raw[0] >= 1 << width):
        raise WireError("enum_width_or_padding")
    return raw[0]


def status(row, build, declarations, *, saved):
    """Return (descriptor, code) for a mission or objective, with its own counter seed."""
    crc = row["compatible_checksum"]
    if crc not in (MISSION.checksum, OBJECTIVE.checksum):
        return None
    binding = resolve("properties", row, build, declarations, saved=saved)
    if binding is None:
        return None
    spec = MISSION if crc == MISSION.checksum else OBJECTIVE
    counter = compatible_checksum("Counter", "uint32", parent=spec.parent)
    fields = declarations.members[binding.receiver]
    if (spec.classify(binding.name, crc) != "accepted"
            or not declares(fields, binding.handle + 1, "Counter", counter)):
        raise WireError("status_declaration")
    value = _byte(row["raw_bits"], row["bit_count"], spec.width)
    check_typed_column(row, "value_i64", "enum_projection", expected=value)
    return spec, value


def direct(row, build, members, *, saved):
    """Return (property, unsigned code) or None for an unrelated source."""
    if build not in SAMPLED_29:
        return None
    crc = row["compatible_checksum"]
    if crc not in (STATE.checksum, EXTERNAL.checksum):
        return None
    actor, obj = row["actor_net_guid"], row["object_net_guid"]
    group = row["group_path"]
    if type(actor) is not int or not 0 < actor < 2**32 or type(saved) is not bool:
        raise WireError("enum_source")
    if crc == STATE.checksum:
        if build not in SMOKE_BUILDS or saved or obj is not None or group not in SMOKES:
            raise WireError("smoke_scope")
        descriptor, h, rendered = STATE, 15, "200"
    else:
        if (build not in RESOURCE_BUILDS or group != RESOURCE
                or type(obj) is not int or not 0 < obj < 2**32 or obj == actor):
            raise WireError("external_scope")
        descriptor, h, rendered = EXTERNAL, 3, EXTERNAL.name
    if (type(crc) is not int or type(row["handle"]) is not int
            or (row["handle"], row["field_name"]) != (h, rendered)
            or members.get(group, {}).get(h) != (rendered, crc)
            or compatible_enum_checksum(descriptor.name, descriptor.cpp_type, descriptor.width) != crc):
        raise WireError("enum_declaration")
    value = _byte(row["raw_bits"], row["bit_count"], descriptor.width)
    check_typed_column(row, "value_i64", "enum_projection", expected=value)
    return descriptor.name, value


def statistic_signature(build):
    """Expected h14 descriptor for a measured branch, before checking the wire."""
    if build not in SAMPLED_29:
        return None
    return BYTE_STATISTIC if build in LEGACY_STATISTIC else STATISTIC


def statistic(build, fields, raw, bits):
    """Check one explicit h14 of a validated h2 -> h13 cast array edit."""
    sig = statistic_signature(build)
    if sig is None:
        return None
    if fields.get(2) != ("AbilityCastsThisRound", 576266545) or not all(h in fields for h in (13, 14)):
        raise WireError("statistic_edge")
    root, root_crc = fields[2]
    effects, effects_crc = fields[13]
    name, crc = fields[14]
    if (not isinstance(effects, str) or not re.fullmatch("Effects_16_[0-9a-fA-F]{32}", effects)
            or type(effects_crc) is not int or effects_crc != 4212215710
            or compatible_checksum(root, "TArray") != root_crc):
        raise WireError("statistic_edge")
    cast_seed = compatible_checksum(root, "FCharacterAbilityCastInfo", parent=root_crc)
    seed = compatible_checksum(effects, "FCharacterAbilityEffectInfo", parent=effects_crc)
    if (compatible_checksum(effects, "TArray", parent=cast_seed) != effects_crc
            or seed != sig.parent or sig.classify(name, crc) != "accepted"):
        raise WireError("statistic_parent")
    return _byte(raw, bits, sig.width)
