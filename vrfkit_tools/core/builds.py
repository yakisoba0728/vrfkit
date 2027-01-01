"""Public release labels and the exact receiver paths shared by intake readers."""

from __future__ import annotations

from .privacy import RELEASE_PREFIX


def releases(versions: str) -> frozenset[str]:
    return frozenset(RELEASE_PREFIX + v for v in versions.split())


SAMPLED_29 = releases("""
11.06 11.07 11.08 11.09 11.10 11.11 12.00 12.01 12.02 12.03 12.04 12.05 12.06 12.07 12.08 12.09
12.10 12.11 13.00 13.01 13.02 13.04 13.05 13.06 13.08 13.09 13.10 13.11 china-13.11
""")
# Additional transform keys share existing coverage columns. Use the full
# registry for public branch labels and the measured set for evidence masks.
SHARED_BRANCHES = releases("china-13.02 china-13.04 china-13.05 china-13.08 china-13.09 china-13.10")
SUPPORTED_BRANCHES = SAMPLED_29 | SHARED_BRANCHES
SWIFT_ROOT = "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/Swiftplay_EoRCredits_"
BOMB_ROOT = "/Game/GameModes/Bomb/Bomb"
GAME_STATES = (
    BOMB_ROOT + "GameState.BombGameState_C",
    SWIFT_ROOT + "GameState.Swiftplay_EoRCredits_GameState_C",
)
PLAYER_STATES = (
    BOMB_ROOT + "PlayerState.BombPlayerState_C",
    SWIFT_ROOT + "PlayerState.Swiftplay_EoRCredits_PlayerState_C",
)
SHOOTER = "/Script/ShooterGame."
TEAM_STATE = SHOOTER + "BaseTeamState"
TEAM_COMPONENT = SHOOTER + "BombTeamComponent"
INVENTORY = SHOOTER + "AresInventory"
SCORE = SHOOTER + "PlayerScoreComponent"
CNC = "_ClassNetCache"
