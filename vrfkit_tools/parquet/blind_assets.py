"""Measured blind configurations, recipient effects and eligible source classes."""
from __future__ import annotations

from typing import NamedTuple

from ..wire import WireError
from .export_scan import character_asset
from .parameters import class_package


class Rule(NamedTuple):
    config: tuple[str, str]
    effect: tuple[str, str]
    causers: tuple[str, ...]
    item: str
    body: str


def _rule(agent, slot, config, effect, ability, *actors):
    path = f"{agent}/S0/Ability_{slot}/"

    def asset(name):
        return name + "_C", "/Game/Characters/" + path + name

    return Rule(asset(f"BlindConfig_{config}_Flash"), asset("FXC_" + effect),
                tuple(character_asset(path + leaf) for leaf in actors), character_asset(path + "Ability_" + ability),
                character_asset(f"{agent}/{agent}_PC"))


HAWK = character_asset("Guide/S0/Ability_E/Projectile_Guide_E_HawkFlash")
GUIDE = _rule("Guide", "E", "Guide_E", "Guide_E_HawkFlash_Blinded", "Guide_E_HawkFlash",
              "GameObject_Guide_E_HawkFlash_FlashSource")
DECOY = _rule("Stealth", "4", "Stealth_4", "Stealth_4_Blinded", "Stealth_4_Decoy", "Pawn_Stealth_4_Decoy_V2")
RULES = (GUIDE, DECOY,
         _rule("Breach", "Q", "Breach_Q", "Breach_Q_Blind", "Breach_Q_Flash", "Projectile_Breach_Q_ThroughWalls_Flash"),
         _rule("Grenadier", "4", "Grenadier", "Grenadier_Flash_Blinded", "Grenadier_C_Flash",
               "Projectile_C_Grenadier_Flash", "Projectile_C_Grenadier_Flash_Underhand"),
         _rule("Nox", "E", "Nox", "Nox_Flash_Blinded", "Nox_FlashTrap", "GameObject_Nox_StealthingTrap_Flash_2"),
         _rule("Paprika", "Q", "Paprika_Q", "Paprika_Q_Blinded", "Paprika_Q_RedirectFlash",
               "Projectile_Paprika_Q_RedirectFlash", "Projectile_Paprika_Q_RedirectFlash_Underhand"),
         _rule("Phoenix", "E/Production", "Phoenix_E", "Phoenix_E_Blinded_Production", "Phoenix_E_FlareCurve_Production",
               "Projectile_Phoenix_E_FlareCurve_Synced", "Projectile_Phoenix_E_FlareCurve_Synced_Right"),
         _rule("Stealth", "Q", "Stealth_Q", "Stealth_Q_Blinded", "Stealth_Q_BounceFlash", "Projectile_Stealth_Q_BounceFlash"))
CONFIGS = {r.config[0]: r for r in RULES}
EFFECTS = {r.effect[0]: r for r in RULES}
CAUSERS = {actor: r for r in RULES for actor in r.causers}
ITEMS = {r.item: r for r in RULES}


def resolve(registry, guid):
    label = class_package(registry, guid)
    rule = CONFIGS.get(label[0])
    if not rule or label != rule.config:
        raise WireError("blind_asset")
    return rule
