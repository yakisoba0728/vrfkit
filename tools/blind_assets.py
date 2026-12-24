"""Measured blind configurations and their distinct class and effect assets."""
from __future__ import annotations

from dataclasses import dataclass

from continuous_effects import class_package
from wire_bits import WireError


@dataclass(frozen=True)
class Rule:
    config: tuple[str, str]
    effect: tuple[str, str]
    causers: tuple[str, ...]
    item: str
    body: str


def _rule(agent, ability, config, effect, item, *causers):
    root = "/Game/Characters/" + agent + "/"
    folder = root + "S0/Ability_" + ability + "/"

    def actor(name):
        return folder + name + "." + name + "_C"

    def asset(name):
        return name + "_C", folder + name

    return Rule(asset("BlindConfig_" + config + "_Flash"), asset("FXC_" + effect),
                tuple(map(actor, causers)), actor("Ability_" + item), root + agent + "_PC." + agent + "_PC_C")


GUIDE = _rule("Guide", "E", "Guide_E", "Guide_E_HawkFlash_Blinded", "Guide_E_HawkFlash",
              "GameObject_Guide_E_HawkFlash_FlashSource")
HAWK = "/Game/Characters/Guide/S0/Ability_E/Projectile_Guide_E_HawkFlash.Projectile_Guide_E_HawkFlash_C"
DECOY = _rule("Stealth", "4", "Stealth_4", "Stealth_4_Blinded", "Stealth_4_Decoy", "Pawn_Stealth_4_Decoy_V2")
RULES = (
    GUIDE, DECOY,
    _rule("Phoenix", "E/Production", "Phoenix_E", "Phoenix_E_Blinded_Production", "Phoenix_E_FlareCurve_Production",
          "Projectile_Phoenix_E_FlareCurve_Synced", "Projectile_Phoenix_E_FlareCurve_Synced_Right"),
    _rule("Stealth", "Q", "Stealth_Q", "Stealth_Q_Blinded", "Stealth_Q_BounceFlash",
          "Projectile_Stealth_Q_BounceFlash"),
    _rule("Breach", "Q", "Breach_Q", "Breach_Q_Blind", "Breach_Q_Flash", "Projectile_Breach_Q_ThroughWalls_Flash"),
    _rule("Grenadier", "4", "Grenadier", "Grenadier_Flash_Blinded", "Grenadier_C_Flash",
          "Projectile_C_Grenadier_Flash", "Projectile_C_Grenadier_Flash_Underhand"),
    _rule("Paprika", "Q", "Paprika_Q", "Paprika_Q_Blinded", "Paprika_Q_RedirectFlash",
          "Projectile_Paprika_Q_RedirectFlash", "Projectile_Paprika_Q_RedirectFlash_Underhand"),
    _rule("Nox", "E", "Nox", "Nox_Flash_Blinded", "Nox_FlashTrap", "GameObject_Nox_StealthingTrap_Flash_2"),
)
CONFIGS = {r.config[0]: r for r in RULES}
EFFECTS = {r.effect[0]: r for r in RULES}
CAUSERS = {c: r for r in RULES for c in r.causers}
ITEMS = {r.item: r for r in RULES}


def resolve(registry, guid):
    config = class_package(registry, guid)
    rule = CONFIGS.get(config[0])
    if not rule or config != rule.config:
        raise WireError("blind_asset")
    return rule
