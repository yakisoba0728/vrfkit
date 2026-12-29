//! Effect origins have independent stream coverage. The same item can move
//! between component sources, so an origin is not part of the item identity.

use super::{BuildId, BuildMask, Scope};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EffectSource {
    IndexedZero,
    DedicatedServerWorld,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LocationSupport {
    Absent,
    Legacy,
    PlayOnly,
    Full,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EffectLayout {
    pub source_first: bool,
    pub source: EffectSource,
    pub stop_type: bool,
    pub sparse_first: bool,
    pub fourth_blind: bool,
    pub location: LocationSupport,
    pub empty_checkpoint_vectors: bool,
}

impl BuildId {
    pub fn effects(self) -> EffectLayout {
        let v = self.version();
        EffectLayout {
            source_first: v <= "12.04",
            source: if v <= "13.00" {
                EffectSource::IndexedZero
            } else {
                EffectSource::DedicatedServerWorld
            },
            stop_type: !matches!(v, "12.10" | "13.00"),
            sparse_first: v == "13.04",
            fourth_blind: v == "13.11",
            location: match v {
                "13.00" => LocationSupport::Absent,
                "12.10" | "12.11" => LocationSupport::PlayOnly,
                v if v.starts_with("11.") => LocationSupport::Legacy,
                _ => LocationSupport::Full,
            },
            empty_checkpoint_vectors: matches!(v, "13.01" | "13.02" | "13.04" | "13.05"),
        }
    }
}

const BUFFS: &str = "AbilitiesAndBuffsComponent";
const SYSTEM: &str = "/Script/ShooterGame.AresAbilitySystemComponent";
const CACHE: &str = "/Script/ShooterGame.AresAbilitySystemComponent_ClassNetCache";
const TRAP: &str = "AbilitySystemComp";
const TAIL: &str = "__vrfkit_unparsed_rep_layout_tail__";
const UNRESOLVED: &str = "__vrfkit_unresolved_class_net_cache_payload__";

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum GameplayEffectSource {
    AbilitiesAndBuffs,
    Chained,
    RepLayoutTail,
    Named,
    WallTrap,
    WallTrapTail,
}

impl GameplayEffectSource {
    pub const ALL: [Self; 6] = [
        Self::AbilitiesAndBuffs,
        Self::Chained,
        Self::RepLayoutTail,
        Self::Named,
        Self::WallTrap,
        Self::WallTrapTail,
    ];

    pub const fn coverage(self) -> BuildMask {
        match self {
            Self::AbilitiesAndBuffs => BuildMask::parse("MMMMMMMMMMMMMMMM--MMMMMMMMMMM").unwrap(),
            Self::Chained => BuildMask::ALL,
            Self::RepLayoutTail => BuildMask::parse("MMMMMMMMMMMBMMMM---BBBBMMMBBB").unwrap(),
            Self::Named => BuildMask::parse("MMMMMMMMMMMMMMMM---MMMMMMMMMM").unwrap(),
            Self::WallTrap => BuildMask::parse("-M-M---M--M---M----MMMM---MM-").unwrap(),
            Self::WallTrapTail => BuildMask::parse("----------------------M------").unwrap(),
        }
    }

    /// Identify the direct transport row. An independently retained original
    /// is checked with [Self::retained] to avoid counting the same update twice.
    pub fn identify(group: &str, field: &str) -> Option<Self> {
        match (group, field) {
            (BUFFS, "_cnc_h1") => Some(Self::AbilitiesAndBuffs),
            (SYSTEM, "__vrfkit_chained_cnc_h1__") => Some(Self::Chained),
            (SYSTEM, TAIL) => Some(Self::RepLayoutTail),
            (CACHE, "ActiveGameplayEffects") => Some(Self::Named),
            (TRAP, UNRESOLVED) => Some(Self::WallTrap),
            (TRAP, TAIL) => Some(Self::WallTrapTail),
            _ => None,
        }
    }

    pub fn retained(group: &str, name: &str, handle: u32) -> bool {
        group == BUFFS && name == UNRESOLVED && handle == u32::MAX
    }

    /// Transport handle and expected registered component name.
    pub const fn identity(self) -> (u32, &'static str) {
        match self {
            Self::AbilitiesAndBuffs | Self::Chained => (1, BUFFS),
            Self::RepLayoutTail => (0, "AresAbilitySystem"),
            Self::Named => (1, "AresAbilitySystem"),
            Self::WallTrap => (u32::MAX, TRAP),
            Self::WallTrapTail => (0, TRAP),
        }
    }

    pub const fn trap_class(self) -> Option<&'static str> {
        match self {
            Self::WallTrap | Self::WallTrapTail => Some(
                "/Game/Characters/Nox/S0/Ability_Q/GameObject_Nox_WallTrap.GameObject_Nox_WallTrap_C",
            ),
            _ => None,
        }
    }

    pub const fn profile(build: BuildId, scope: Scope) -> &'static str {
        let tail = Self::RepLayoutTail.coverage().contains(build, scope);
        if matches!(scope, Scope::Checkpoint) {
            return if tail { "chained_tail" } else { "chained" };
        }
        if Self::WallTrapTail.coverage().contains(build, scope) {
            "common_trap_tail"
        } else if Self::WallTrap.coverage().contains(build, scope) {
            "common_trap"
        } else if Self::Named.coverage().contains(build, scope) {
            "common"
        } else if Self::AbilitiesAndBuffs.coverage().contains(build, scope) {
            "chained_bare"
        } else {
            "chained"
        }
    }
}
