//! Structured child-row expansion, independent of opt-in observations.
//! A parent may have a companion value without admitting child rows.

use crate::{BuildId, BuildMask, Catalog, DeclarationKey, DeclarationKind};
use DeclarationKind::{Member, Parameter, Property};

use crate::versions::CHARACTERS;
const PATH: BuildMask = BuildMask::parse("-BBBBBBBBBBB--BB---BBBBBBBBBB").unwrap();
const OWNER: BuildMask = BuildMask::parse("----------BBBBBBBBBBBBBBBBBBB").unwrap();
const SELECTED: BuildMask = BuildMask::parse("---BBBBBBBBBBBBBBBBBBBBBBBBBB").unwrap();
const ALL: BuildMask = BuildMask::ALL;
const INFO: &str = "/Script/ShooterGame.OwnerExclusivePlayerInfo";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Expansion {
    pub label: &'static str,
    pub kind: DeclarationKind,
    /// An absent group means the parent can occur under different declaring classes.
    pub group: Option<&'static str>,
    pub name: &'static str,
    pub crc: u32,
    pub coverage: BuildMask,
    pub exact_members: bool,
}

macro_rules! families {
    ($($route:ident, $label:literal, $kind:ident, $group:expr, $name:literal, $crc:literal, $coverage:ident, $exact:literal;)+) => {
        #[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
        #[repr(u8)]
        pub enum ArrayRoute { $($route,)+ }

        impl ArrayRoute {
            pub const ALL: &'static [Self] = &[$(Self::$route,)+];

            pub const fn expansion(self) -> &'static Expansion {
                &EXPANSIONS[self as usize]
            }

            /// Check the declaring kind, name and group before selecting a walker.
            /// The walker must still verify the live member handles and widths.
            #[deny(unreachable_patterns)]
            pub fn identify(key: DeclarationKey<'_>) -> Option<Self> {
                let route = match key.crc() { $($crc => Self::$route,)+ _ => return None };
                let spec = route.expansion();
                (key.kind() == spec.kind && key.name() == spec.name &&
                    spec.group.is_none_or(|s| s == key.group())).then_some(route)
            }
        }

        pub static EXPANSIONS: &[Expansion] = &[
            $(Expansion { label:$label, kind:$kind, group:$group, name:$name, crc:$crc,
                coverage:$coverage, exact_members:$exact },)+
        ];
    };
}

families! {
    AllPlayersObfuscatedPlayerInformation, "player info", Property, Some(INFO), "AllPlayersObfuscatedPlayerInformation", 1349268968, OWNER, false;
    TrackedRewards, "rewards", Property, Some(INFO), "TrackedRewards", 976048801, OWNER, false;
    SelectedV2, "selected", Property, Some("/Script/ShooterGame.PersonalizationComponent"), "SelectedV2", 4218721055, SELECTED, false;
    KillData, "kills", Property, Some("/Script/ShooterGame.PlayerMatchStatsComponent"), "KillData", 1493759848, CHARACTERS, false;
    ServerActiveEffects, "active effects", Property, Some("/Script/ShooterGame.EffectManagerComponent"), "ServerActiveEffects", 3301618856, ALL, false;
    RequestedIgnoreActors, "ignore actors", Property, Some("/Script/ShooterGame.FiniteSpeedMovementComponent"), "RequestedIgnoreActors", 1063739204, CHARACTERS, false;
    ActiveBlinds, "blinds", Property, Some("/Script/ShooterGame.BlindManagerComponent"), "ActiveBlinds", 3853965310, CHARACTERS, true;
    NetworkedProjectilePath, "projectile path", Parameter, Some("/Script/ShooterGame.PrecalculatedProjectileMovementComponent:MulticastSetPath"), "NetworkedProjectilePath", 2930105559, PATH, false;
    FocusProjectiles, "focus projectiles", Property, None, "FocusProjectiles", 957945936, CHARACTERS, false;
    VisibleCharacterOverrides, "visible overrides", Property, Some("/Script/ShooterGame.ShooterCharacterVisionComponent"), "VisibleCharacterOverrides", 2906939783, CHARACTERS, true;
    AuthUsingCharacters, "using characters", Property, Some("/Script/ShooterGame.UsableComponent"), "AuthUsingCharacters", 2354322982, CHARACTERS, true;
    SpawnedAttributes, "spawned attributes", Property, Some("/Script/ShooterGame.AresAbilitySystemComponent"), "SpawnedAttributes", 3532347751, ALL, true;
    SpottedCharactersOnDeath, "spotted characters", Parameter, Some("/Game/GameModes/Bomb/BombGameState.BombGameState_C:SoundTheAlarm"), "SpottedCharactersOnDeath", 3592556648, CHARACTERS, false;
    AbilityEffectLocations, "effect locations", Member, Some("/Game/Characters/_Core/Comp_AbilityStatisticsReplicator.Comp_AbilityStatisticsReplicator_C"), "EffectLocations_43_87E1E5154C2FB9C8A2D7FABF07AB5AF2", 4177120669, CHARACTERS, false;
    ActorListActors, "actor list actors", Property, Some("/Script/ShooterGame.ActorListTransitionContext"), "Actors", 898531397, CHARACTERS, false;
    PlayspaceAuthPlayspaces, "playspace auth playspaces", Property, Some("/Script/ShooterGame.PlayspaceComponent"), "AuthPlayspaces", 3019321445, ALL, false;
    AttachChildren, "attach children", Property, Some("/Script/InputTooling.AimToolingPointsTargetComponent"), "AttachChildren", 810359350, CHARACTERS, false;
    AttachmentDataAssets, "attachment data assets", Property, None, "AttachmentDataAssets", 1096870928, CHARACTERS, false;
}

impl Catalog {
    pub fn expansion(self, key: DeclarationKey<'_>) -> Option<ArrayRoute> {
        ArrayRoute::identify(key).filter(|r| self.admits(r.expansion().coverage))
    }
}

impl BuildId {
    pub const fn connection_parent(self) -> u32 {
        if OWNER.streams(self) == 0 { 50 } else { 47 }
    }

    pub fn replay_controller(self) -> &'static str {
        if self.version() <= "12.06" {
            "/Game/Characters/_Core/BaseJanusController.BaseJanusController_C"
        } else {
            "/Game/Characters/_Core/BaseReplayController.BaseReplayController_C"
        }
    }

    pub fn combat_rounds(self) -> &'static Schema {
        if self.version() >= "13.10" {
            &COMBAT_1310
        } else {
            &COMBAT
        }
    }
}

/// Cellular patch calls are main-stream only. Even a measured call still
/// requires the complete method, parameter and node declarations.
pub const PANDEMIC: BuildMask = BuildMask::parse("---M--M----------------------").unwrap();
pub const THORNE: BuildMask = BuildMask::parse("M-MMMMMMMMMMMMMM---MMMM--MMMM").unwrap();
/// Thorne's explicit invalid form has no node array and a one-cell extent.
pub const THORNE_INVALID: BuildMask = BuildMask::parse("---M---------------M--M------").unwrap();

/// Nested arrays use physical handles. Labels for non-container fields are
/// present only where the schema supplies them independently of the replay.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Schema {
    pub arrays: &'static [(u32, &'static str, &'static Schema)],
    pub leaves: &'static [(u32, &'static str)],
}

impl Schema {
    pub fn nested(&self, h: u32) -> Option<&'static Schema> {
        self.arrays.iter().find(|a| a.0 == h).map(|a| a.2)
    }

    pub fn name(&self, h: u32) -> Option<&'static str> {
        self.arrays
            .iter()
            .find(|a| a.0 == h)
            .map(|a| a.1)
            .or_else(|| self.leaves.iter().find(|a| a.0 == h).map(|a| a.1))
    }
}

const EMPTY: Schema = Schema {
    arrays: &[],
    leaves: &[],
};

macro_rules! combat {
    ($received:literal, $a:literal, $b:literal, $label:literal) => {
        Schema {
            arrays: &[(
                4,
                "Reports",
                &Schema {
                    arrays: &[(
                        10,
                        "Interactions",
                        &Schema {
                            arrays: &[
                                (
                                    26,
                                    "DealtInteractions",
                                    &Schema {
                                        arrays: &[($a, $label, &EMPTY)],
                                        ..EMPTY
                                    },
                                ),
                                (
                                    $received,
                                    "ReceivedInteractions",
                                    &Schema {
                                        arrays: &[($b, $label, &EMPTY)],
                                        ..EMPTY
                                    },
                                ),
                            ],
                            ..EMPTY
                        },
                    )],
                    ..EMPTY
                },
            )],
            ..EMPTY
        }
    };
}

pub static COMBAT: Schema = combat!(61, 44, 79, "Regions");
pub static COMBAT_1310: Schema = combat!(62, 45, 81, "RegionalDamageInteractions");
pub static ABILITY_EFFECTS: Schema = Schema {
    arrays: &[(
        18,
        "AffectedTargetsArray",
        &Schema {
            arrays: &[],
            leaves: &[(19, "AffectedPlayer"), (20, "Value")],
        },
    )],
    leaves: &[
        (14, "Statistic"),
        (15, "LocalizedStat"),
        (16, "Value"),
        (17, "Time"),
    ],
};
pub static ABILITY_CASTS: Schema = Schema {
    arrays: &[(13, "Effects", &ABILITY_EFFECTS)],
    ..EMPTY
};

/// Section life changes are carried by six distinct parent slots.
pub fn life_changes(parent: u32) -> Option<&'static Schema> {
    macro_rules! section {
        ($slot:literal) => {
            &Schema {
                arrays: &[],
                leaves: &[
                    ($slot + 1, "ChangedComponent"),
                    ($slot + 2, "LifeResult"),
                    ($slot + 3, "DeltaLife"),
                    ($slot + 4, "bAliveAfterChange"),
                ],
            }
        };
    }
    Some(match parent {
        0 => section!(0),
        1 => section!(1),
        9 => section!(9),
        10 => section!(10),
        11 => section!(11),
        12 => section!(12),
        _ => return None,
    })
}
