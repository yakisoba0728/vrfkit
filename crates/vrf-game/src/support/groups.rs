#![forbid(unsafe_code)]

//! Exact class names used by several independent projections.
pub const STATE: &str = "/Game/GameModes/Bomb/BombGameState.BombGameState_C";
pub const PLAYER: &str = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C";
pub const INFO: &str = "/Script/ShooterGame.OwnerExclusivePlayerInfo";
pub const REPORT: &str =
    "/Game/GameModes/Bomb/Bomb_CombatReportComponent.Bomb_CombatReportComponent_C";
pub const INVENTORY: &str = "/Script/ShooterGame.AresInventory";
pub const STATE_RPC: &str = "/Game/GameModes/Bomb/BombGameState.BombGameState_C_ClassNetCache";
pub const SWIFT_RPC: &str = "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/Swiftplay_EoRCredits_GameState.Swiftplay_EoRCredits_GameState_C_ClassNetCache";

pub const BASE_REPORT: &str = "/Script/ShooterGame.CombatReportComponent";
pub const SKIRMISH_STATE: &str = "/Game/GameModes/Skirmish/SkirmishGameState.SkirmishGameState_C";
pub const SKIRMISH_RPC: &str =
    "/Game/GameModes/Skirmish/SkirmishGameState.SkirmishGameState_C_ClassNetCache";
pub const SKIRMISH_PLAYER: &str =
    "/Game/GameModes/Skirmish/SkirmishPlayerState.SkirmishPlayerState_C";

pub fn player_state(path: &str) -> bool {
    matches!(vrf_decode::canonical_group(path), PLAYER | SKIRMISH_PLAYER)
}
