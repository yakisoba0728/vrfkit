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

LEGACY_STATISTIC = release_builds("11.06 11.07 11.08 11.09 11.10 11.11 12.00 12.01 12.02")
STATE = EnumSignature("State", "TEnumAsByte<SmokeState>", 3, 0, 2250887200)
EXTERNAL = EnumSignature("ExternalSlot", "EAresItemSlot", 8, 0, 4096927958)
COMPATIBILITY = EnumSignature("AddedCompatibility", "EAresItemSlot", 8, 0, 916064802)
INLINE_SLOT = EnumSignature("TargetSlot", "EAresItemSlot", 8, 3445281665, 117149320)
INLINE_COMPATIBILITY = EnumSignature("AddedCompatibility", "EAresItemSlot", 8, 3445281665, 615017706)
WINNING_TEAM_MODE = EnumSignature("WinningTeamMode", "EAresRoundWinningTeamMode", 3, 2344899009, 3386225255)
TEAM_OUTCOME = EnumSignature("TeamOutcome", "EAresRoundTeamOutcome", 3, 317912611, 188413519)
VARIANT_COLOR = EnumSignature("VariantColor", "EAresParticleVariantColor", 3, 0, 1744653283)
_DIRECT = {s.checksum: s for s in (STATE, EXTERNAL, COMPATIBILITY, VARIANT_COLOR)}
MISSION = EnumSignature("Status", "EMissionStatus", 8, 1190129640, 2280432031)
OBJECTIVE = EnumSignature("Status", "EObjectiveStatus", 8, 4138210737, 3401222917)
DOOR = EnumSignature("DoorState", "EAresDoorState", 3, 1562472373, 1168757683)
TRANSITION = EnumSignature("Transition", "EAresDoorTransition", 2, 1562472373, 3431642597)
FRAGMENT = EnumSignature("Status", "EGroundVolumeFragmentStatus", 3, 1254803148, 2380676387)
STATISTIC = EnumSignature("Statistic_2", "ECharacterAbilityStatisticList", 7, 2611805390, 1046360960, True)
BYTE_STATISTIC = STATISTIC._replace(cpp_type="TEnumAsByte<ECharacterAbilityStatisticList>", checksum=2902927578)
_PARTICLE = {
    root: EnumSignature("TimeDilationOverrideBehaviour_91",
                        "TEnumAsByte<EAres_ParticleTimeDilationOverrideBehaviour>", 2, parent, crc, True)
    for root, parent, crc in [
        (2128990497, 2477473199, 3109464256),
        (641767524, 507684172, 1785262224),
        (1307891182, 3233482759, 585227713),
        (3082188509, 1658024473, 1747296000),
        (1006746728, 2845895341, 384910933),
    ]
}


def particle_time_dilation(root_checksum):
    """Descriptor of the generated two-bit member at relative slot 27."""
    return _PARTICLE.get(root_checksum) if type(root_checksum) is int else None


_VARIANTS = {
    root: EnumSignature("Variant_87", VARIANT_COLOR.cpp_type, 3, _PARTICLE[root].parent, crc, True)
    for root, crc in [
        (2128990497, 1865242507), (641767524, 1469509420), (1307891182, 4092523408),
        (3082188509, 3249809017), (1006746728, 3773712020),
    ]
}


def particle_variant(root_checksum):
    """Generated variant at relative slot 26, before checking its live suffix."""
    return _VARIANTS.get(root_checksum) if type(root_checksum) is int else None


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


def direct(row, build, declarations, *, saved):
    """Return (property, unsigned code) or None for an unrelated source."""
    crc = row["compatible_checksum"]
    descriptor = _DIRECT.get(crc)
    if descriptor is None:
        return None
    binding = resolve("properties", row, build, declarations, saved=saved)
    if binding is None:
        return None
    rendered = "200" if descriptor is STATE else descriptor.name
    if (binding.name != rendered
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
