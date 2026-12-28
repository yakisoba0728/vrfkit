//! Canonical class paths shared by field expansion and gameplay projections.

pub(crate) const BOMB_GAME_STATE: &str = "/Game/GameModes/Bomb/BombGameState.BombGameState_C";
pub(crate) const BOMB_PLAYER_STATE: &str = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C";
pub(crate) const OWNER_EXCLUSIVE_PLAYER_INFO: &str = "/Script/ShooterGame.OwnerExclusivePlayerInfo";
pub(crate) const BOMB_COMBAT_REPORT: &str =
    "/Game/GameModes/Bomb/Bomb_CombatReportComponent.Bomb_CombatReportComponent_C";
pub(crate) const ARES_INVENTORY: &str = "/Script/ShooterGame.AresInventory";
pub(crate) const GRENADIER: &str = "/Game/Characters/Grenadier/Grenadier_PC.Grenadier_PC_C";

pub(crate) const JANUS_CONTROLLER: &str =
    "/Game/Characters/_Core/BaseJanusController.BaseJanusController_C";
pub(crate) const REPLAY_CONTROLLER: &str =
    "/Game/Characters/_Core/BaseReplayController.BaseReplayController_C";

pub(crate) fn replay_controller(version: &str) -> &'static str {
    if version.starts_with("11.")
        || matches!(
            version,
            "12.00" | "12.01" | "12.02" | "12.03" | "12.04" | "12.05" | "12.06"
        )
    {
        JANUS_CONTROLLER
    } else {
        REPLAY_CONTROLLER
    }
}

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

/// Complete ActiveBlinds element declarations, in physical handle order from 3.
pub(crate) const fn blind_members(source_first: bool) -> [(&'static str, u32); 9] {
    const SOURCE: (&str, u32) = ("SourceID", 4_130_766_059);
    const EFFECT: (&str, u32) = ("EffectID", 3_321_413_110);
    [
        ("BlindId", 2_836_858_544),
        if source_first { SOURCE } else { EFFECT },
        if source_first { EFFECT } else { SOURCE },
        ("bLocalEffect", 2_802_682_995),
        ("bTransient", 815_378_154),
        ("InitialDuration", 1_370_668_337),
        ("StartNetMovementTime", 2_358_118_895),
        ("BlindConfig", 4_121_438_116),
        ("CausingActor", 2_370_661_694),
    ]
}

pub(crate) fn declares(
    group: &vrf_schema::NetFieldExportGroup,
    start: u32,
    fields: &[(&str, u32)],
) -> bool {
    fields.iter().enumerate().all(|(i, &(name, crc))| {
        start
            .checked_add(i as u32)
            .and_then(|handle| group.get_field(handle))
            .is_some_and(|f| f.name == name && f.compatible_checksum == crc)
    })
}
