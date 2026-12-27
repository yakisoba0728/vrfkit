//! Canonical class paths shared by field expansion and gameplay projections.

pub(crate) const BOMB_GAME_STATE: &str = "/Game/GameModes/Bomb/BombGameState.BombGameState_C";
pub(crate) const BOMB_PLAYER_STATE: &str = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C";
pub(crate) const OWNER_EXCLUSIVE_PLAYER_INFO: &str = "/Script/ShooterGame.OwnerExclusivePlayerInfo";
pub(crate) const BOMB_COMBAT_REPORT: &str =
    "/Game/GameModes/Bomb/Bomb_CombatReportComponent.Bomb_CombatReportComponent_C";
pub(crate) const ARES_INVENTORY: &str = "/Script/ShooterGame.AresInventory";
pub(crate) const GRENADIER: &str = "/Game/Characters/Grenadier/Grenadier_PC.Grenadier_PC_C";

pub(crate) const BOMB_STATE_CNC: &str =
    "/Game/GameModes/Bomb/BombGameState.BombGameState_C_ClassNetCache";
pub(crate) const SWIFT_STATE_CNC: &str = "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/Swiftplay_EoRCredits_GameState.Swiftplay_EoRCredits_GameState_C_ClassNetCache";
pub(crate) const TEMPORARY_BASE: &str =
    "/Script/ShooterGame.ShooterGameState:MulticastReceivePlayerTemporaryDeathEvent_Base";
pub(crate) const TEMPORARY_POINT: &str =
    "/Script/ShooterGame.ShooterGameState:MulticastReceivePlayerTemporaryDeathEvent_Point";
pub(crate) const DOWNED_BASE: &str =
    "/Script/ShooterGame.LifeStateEventsComponent:MulticastReceivePlayerDownedEvent_Base";
pub(crate) const DOWNED_POINT: &str =
    "/Script/ShooterGame.LifeStateEventsComponent:MulticastReceivePlayerDownedEvent_Point";
