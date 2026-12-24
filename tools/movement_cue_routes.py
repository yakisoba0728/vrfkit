"""Measured movement cue routes. Offsets are movement tick minus cue start tick."""
from __future__ import annotations

from dataclasses import dataclass

from continuous_effects import PLAY
from movement_controls import PREFIX

SHOT = "MulticastPlayOneShotEffect"
SLIDE = "FXC_Sprinter_CrouchSlide_C"


@dataclass(frozen=True)
class Cue:
    function: str
    package: str
    offset: int
    builds: frozenset[str]


def _rule(fn, package, offset, versions):
    return Cue(fn, "/Game/" + package, offset, frozenset(PREFIX + s for s in versions.split()))


ARENA = "11.06 11.08 12.00 12.01 12.03 12.07 12.09 13.01 13.02 13.04 13.05 13.06 13.10 13.11"
RULES = {
    "FXC_Deadeye_E_Teleport_Arrive_C": _rule(
        SHOT, "Characters/Deadeye/S0/Ability_E/FXC_Deadeye_E_Teleport_Arrive", 0,
        "11.06 11.07 11.08 11.09 11.10 12.00 12.01 12.02 12.03 12.04 12.05 12.06 12.07 12.09 "
        "13.01 13.02 13.04 13.05 13.06 13.08 13.10 13.11 china-13.11"),
    "FXC_Phoenix_X_SelfRes_Production_C": _rule(
        PLAY, "Characters/Phoenix/S0/Ability_X/Production/FXC_Phoenix_X_SelfRes_Production", 0,
        "11.07 11.08 11.09 11.10 11.11 12.00 12.01 12.02 12.03 12.04 12.05 12.08 12.09 13.01 "
        "13.02 13.04 13.05 13.06 13.08 13.09 13.10 13.11 china-13.11"),
    "FXC_Pine_4_Teleport_ArriveDelay_C": _rule(
        PLAY, "Characters/Pine/S0/Ability_4/FXC_Pine_4_Teleport_ArriveDelay", 0,
        "11.07 11.11 12.03 13.01 13.02 13.04 13.05 13.10 13.11 china-13.11"),
    "FXC_Sequoia_X_TeleportFromArena_C": _rule(
        SHOT, "Characters/Sequoia/S0/Ability_X/FXC_Sequoia_X_TeleportFromArena", 64,
        ARENA),
    "FXC_Sequoia_X_TeleportTo_NonSequoia_PostTeleportAnims_C": _rule(
        PLAY, "Characters/Sequoia/S0/Ability_X/FXC_Sequoia_X_TeleportTo_NonSequoia_PostTeleportAnims", 0,
        ARENA),
    "FXC_Sequoia_X_TeleportTo_Sequoia_PostTeleportAnims_C": _rule(
        PLAY, "Characters/Sequoia/S0/Ability_X/FXC_Sequoia_X_TeleportTo_Sequoia_PostTeleportAnims", 0,
        ARENA),
    SLIDE: _rule(
        PLAY, "Characters/Sprinter/S0/Ability_E/FXC_Sprinter_CrouchSlide", 0,
        "11.06 11.07 12.01 12.02 12.03 12.05 12.06 12.07 13.01 13.02 13.04 13.05 13.06 13.08 "
        "13.10 13.11 china-13.11"),
    "FXC_Stealth_E_Teleport_TeleportCast_C": _rule(
        SHOT, "Characters/Stealth/S0/Ability_E/FXC_Stealth_E_Teleport_TeleportCast", 65,
        "11.06 11.07 12.00 12.02 12.03 12.04 12.09 13.01 13.02 13.04 13.05 13.06 13.10 13.11 "
        "china-13.11"),
    "FXC_Teleporter_CharacterEnter_1P_C": _rule(
        SHOT, "Blueprints/Environment/FXC_Teleporter_CharacterEnter_1P", 1,
        "11.06 11.09 11.11 12.03 12.07 13.01 13.02 13.04 13.05 13.10 13.11"),
    "FXC_Teleporter_ProjectileTeleport_1P_C": _rule(
        SHOT, "Blueprints/Environment/FXC_Teleporter_ProjectileTeleport_1P", 1,
        "11.06 11.09 11.11 13.01 13.05 13.11"),
    "FXC_Terra_E_RewindTime_UnequipDelay_C": _rule(
        SHOT, "Characters/Terra/S0/Ability_E/FXC_Terra_E_RewindTime_UnequipDelay", -1,
        "11.07 11.09 12.01 12.02 12.04 12.09 13.01 13.02 13.04 13.05 13.06 13.10 13.11 china-13.11"),
    "FXC_Wraith_E_ShortTeleport_Arrive_C": _rule(
        SHOT, "Characters/Wraith/S0/Ability_E/FXC_Wraith_E_ShortTeleport_Arrive", 0,
        "11.06 11.07 11.08 11.09 11.10 11.11 12.00 12.01 12.02 12.04 12.05 12.07 13.01 13.02 "
        "13.04 13.05 13.06 13.08 13.10 13.11 china-13.11"),
    "FXC_Wraith_X_GlobalTeleport_EtherealFormMovementLocked_C": _rule(
        PLAY, "Characters/Wraith/S0/Ability_X/FXC_Wraith_X_GlobalTeleport_EtherealFormMovementLocked", 0,
        "11.06 11.08 11.09 11.10 11.11 12.00 12.01 12.02 12.04 12.05 12.07 13.01 13.02 13.04 "
        "13.05 13.06 13.08 13.10 13.11 china-13.11"),
}
