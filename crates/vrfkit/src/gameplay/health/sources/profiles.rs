//! Measured full class paths. Every chain starts at the causer and ends
//! at the ability whose Owner must be the instigating character.

pub(super) struct Profile {
    pub character: &'static str,
    pub chain: &'static [&'static str],
}

macro_rules! asset {
    ($agent:literal,$path:literal,$name:literal) => {
        concat!(
            "/Game/Characters/",
            $agent,
            "/S0/Ability_",
            $path,
            "/",
            $name,
            ".",
            $name,
            "_C"
        )
    };
}

macro_rules! profile {
    ($agent:literal, $($part:expr),+ $(,)?) => {
        Profile {
            character: concat!("/Game/Characters/", $agent, "/", $agent, "_PC.", $agent, "_PC_C"),
            chain: &[$($part),+],
        }
    };
}

pub(super) const UTILITY: &[&str] = &[
    asset!("Pine", "E", "Pawn_Pine_E_RadEater"),
    asset!("AggroBot", "Q", "Pawn_Aggrobot_SeekerNade"),
];
pub(super) const PROJECTILE: &str = asset!(
    "Phoenix",
    "Q/Production",
    "Projectile_Phoenix_Q_FlameWall_ThroughWall"
);
const ORB: &str = asset!(
    "Phoenix",
    "4/Production",
    "Ability_Phoenix_4_Molotov_Production"
);
const THUMPER: &str = asset!("Iris", "4", "Ability_Iris_Thumper");

pub(super) const ALL: &[Profile] = &[
    profile!("Vampire", asset!("Vampire", "Q", "Ability_Vampire_Q_Heal")),
    profile!(
        "Vampire",
        asset!("Vampire", "X", "Ability_Vampire_X_Frenzy")
    ),
    profile!(
        "Smonk",
        asset!("Smonk", "4/ReactiveArmor", "Ability_Smonk_BFArmor_Reactive")
    ),
    profile!(
        "Thorne",
        asset!("Thorne", "Q", "Ability_Thorne_Q_Heal_Production_New")
    ),
    profile!(
        "Pine",
        asset!("Pine", "X", "Ability_Pine_X_SelfBuffVers_Engineering")
    ),
    profile!("Iris", THUMPER),
    profile!(
        "Iris",
        asset!("Iris", "4", "GameObject_Thumper_Heal"),
        THUMPER
    ),
    profile!(
        "Guide",
        asset!("Guide", "4", "GameObject_Guide_4_Heal_AOE"),
        asset!("Guide", "4", "Ability_Guide_4_Heal")
    ),
    profile!("Phoenix", ORB),
    profile!(
        "Phoenix",
        asset!(
            "Phoenix",
            "4/Production/NewMolotov",
            "Patch_Phoenix_MolotovFire"
        ),
        ORB
    ),
    profile!(
        "Phoenix",
        asset!(
            "Phoenix",
            "Q/Production",
            "GameObject_Phoenix_Q_FlameWallManager_Production"
        ),
        PROJECTILE,
        asset!(
            "Phoenix",
            "Q/Production",
            "Ability_Phoenix_Q_FireballWall_Production"
        )
    ),
];
