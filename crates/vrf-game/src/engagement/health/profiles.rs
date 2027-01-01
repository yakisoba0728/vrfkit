#![forbid(unsafe_code)]

//! The observed causer-to-ability chains. Only the Phoenix wall projectile
//! may already have closed at the time of the heal.
use crate::classes::Agent;

macro_rules! asset {
    ($folder:literal, $name:literal) => {
        concat!("/Game/Characters/", $folder, "/", $name, ".", $name, "_C")
    };
}

pub(super) const UTILITY: [&str; 2] = [
    asset!("Pine/S0/Ability_E", "Pawn_Pine_E_RadEater"),
    asset!("AggroBot/S0/Ability_Q", "Pawn_Aggrobot_SeekerNade"),
];
const THUMPER: &str = asset!("Iris/S0/Ability_4", "Ability_Iris_Thumper");
const ORB: &str = asset!(
    "Phoenix/S0/Ability_4/Production",
    "Ability_Phoenix_4_Molotov_Production"
);
pub(super) const PROJECTILE: &str = asset!(
    "Phoenix/S0/Ability_Q/Production",
    "Projectile_Phoenix_Q_FlameWall_ThroughWall"
);

pub(super) type Chain = &'static [&'static str];
pub(super) const CHAINS: &[(Agent, Chain)] = &[
    (
        Agent::Guide,
        &[
            asset!("Guide/S0/Ability_4", "GameObject_Guide_4_Heal_AOE"),
            asset!("Guide/S0/Ability_4", "Ability_Guide_4_Heal"),
        ],
    ),
    (Agent::Iris, &[THUMPER]),
    (
        Agent::Iris,
        &[
            asset!("Iris/S0/Ability_4", "GameObject_Thumper_Heal"),
            THUMPER,
        ],
    ),
    (Agent::Phoenix, &[ORB]),
    (
        Agent::Phoenix,
        &[
            asset!(
                "Phoenix/S0/Ability_4/Production/NewMolotov",
                "Patch_Phoenix_MolotovFire"
            ),
            ORB,
        ],
    ),
    (
        Agent::Phoenix,
        &[
            asset!(
                "Phoenix/S0/Ability_Q/Production",
                "GameObject_Phoenix_Q_FlameWallManager_Production"
            ),
            PROJECTILE,
            asset!(
                "Phoenix/S0/Ability_Q/Production",
                "Ability_Phoenix_Q_FireballWall_Production"
            ),
        ],
    ),
    (
        Agent::Pine,
        &[asset!(
            "Pine/S0/Ability_X",
            "Ability_Pine_X_SelfBuffVers_Engineering"
        )],
    ),
    (
        Agent::Smonk,
        &[asset!(
            "Smonk/S0/Ability_4/ReactiveArmor",
            "Ability_Smonk_BFArmor_Reactive"
        )],
    ),
    (
        Agent::Thorne,
        &[asset!(
            "Thorne/S0/Ability_Q",
            "Ability_Thorne_Q_Heal_Production_New"
        )],
    ),
    (
        Agent::Vampire,
        &[asset!("Vampire/S0/Ability_Q", "Ability_Vampire_Q_Heal")],
    ),
    (
        Agent::Vampire,
        &[asset!("Vampire/S0/Ability_X", "Ability_Vampire_X_Frenzy")],
    ),
];
