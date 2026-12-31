#![forbid(unsafe_code)]

//! RPC arguments use the parameter owner's path, including inherited calls.
//! Keep compact codes at their declared widths without assigning labels.

use super::{FieldType::*, Overlay, character, game, native};

pub(super) fn register(db: &mut Overlay) {
    for (owner, name, crc, ty) in [
        (
            "EffectManagerComponent:MulticastStopContinuousEffect",
            "StopEffectType",
            2591136279,
            SerializedInt { max: 4 },
        ),
        (
            "SyncedTimerComponent:MulticastSetTimerDuration",
            "NewDuration",
            4069010149,
            Float,
        ),
        (
            "TrapComponent:MulticastTransitionToState",
            "NewState",
            1194457553,
            SerializedInt { max: 8 },
        ),
        (
            "AbilitySubequippableComponent",
            "Subequippable",
            3069725431,
            ObjectNetGuid,
        ),
    ] {
        db.record_only(&native(owner), name, crc, ty);
    }
    db.record_only(
        &character("_Core/BasePlayerCharacter:UpdateHalosEvent"),
        "CommActionEnum",
        2753932650,
        SerializedInt { max: 128 },
    );
    db.record_only(
        &character("Cashew/S0/Ability_E/GameObject_Cashew_E_MapMissileMarker:Trigger Zone Warning"),
        "DistanceRemaining",
        2765052769,
        Double,
    );
    db.record_only(
        &game("GameObjects/SegmentedGameObject/GameObject_Segment:Reset Segment"),
        "NewLocation",
        1845417484,
        VectorDouble,
    );
    for manager in [
        "Pandemic/S0/Ability_E/GameObject_Pandemic_E_SmokeScreenManager",
        "Phoenix/S0/Ability_Q/Production/GameObject_Phoenix_Q_FlameWallManager_Production",
    ] {
        // ValveSetTransform.Rotation is the three stored quaternion components.
        // The following Translation argument carries the world position.
        let owner = character(&format!("{manager}:MulticastAddSmokeScreenPoint"));
        db.record_only(&owner, "249", 177696787, VectorDouble);
    }
    for smoke in [
        "Mage/S0/Ability_E/GameObject_Mage_E_WorldSmoke",
        "Smonk/S0/Ability_E/MapTargetSmoke/GameObject_Smonk_NewSmoke",
        "Smonk/S0/Ability_E/MapTargetSmoke/GameObject_Smonk_NewSmoke_PDS",
        "Wraith/S0/Ability_4/Zone_Wraith_4_Smoke",
    ] {
        db.record_only(
            &character(smoke),
            "200",
            2250887200,
            SerializedInt { max: 8 },
        );
    }
}
