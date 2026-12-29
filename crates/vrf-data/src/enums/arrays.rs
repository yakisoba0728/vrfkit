//! Enum projection traverses only specific array edges. This is a different
//! operation from materializing the full edit or producing child rows.

use super::{Signature, particle_time_dilation, particle_variant, signature};
use crate::{BuildId, Catalog, ModifierLayout, Scope, generated_name, property_checksum};

macro_rules! names {
    ($table:ident, $find:ident, $($crc:literal $name:literal),+ $(,)?) => {
        pub const $table: &[(u32, &str)] = &[$(($crc, $name),)+];

        #[deny(unreachable_patterns)]
        pub const fn $find(crc: u32) -> Option<&'static str> {
            match crc {
                $($crc => Some($name),)+
                _ => None,
            }
        }
    };
}

names! {
    ROOTS, root,
    94312920 "SlotModifiers",
    2128990497 "Begin VFX Particle Info",
    641767524 "Duration VFX Particle Info",
    1307891182 "End Ground VFX Particle Info",
    3082188509 "End VFX Particle Info",
    1006746728 "Get Damage VFX Particle Info",
    3363157907 "Rounds",
    1349268968 "AllPlayersObfuscatedPlayerInformation",
    1493759848 "KillData",
    976048801 "TrackedRewards",
    1374206702 "ReplicatedAbilityTunings",
    576266545 "AbilityCastsThisRound",
    3301618856 "ServerActiveEffects",
    1690573007 "RoundResults",
    303536822 "NodeArray",
    3644336026 "ModulesCleanedUpByServer",
    785905880 "AssistsList",
    3860219720 "TeamComponents",
}

names! {
    CONTAINERS, container,
    385022507 "Reports",
    1722537436 "Interactions",
    2666639944 "DealtIteractions",
    3232674248 "ReceivedInteractions",
    1079137736 "RegionalDamageInteractions",
    2511148387 "RegionalDamageInteractions",
    1689463717 "AssistingPlayers",
    4177120669 "EffectLocations_43_",
    4212215710 "Effects_16_",
    1657992962 "AffectedTargetsArray_29_",
    3597032544 "FloatValues",
    3133045507 "VectorValues",
    865691585 "ObjectValues",
    2407415955 "TeamResults",
    2026293610 "EliminatedTeams",
}

/// The generated Effects name contributes to both the container and its element.
pub fn container_matches(crc: u32, actual: &str) -> bool {
    let Some(name) = container(crc) else {
        return false;
    };
    if !name.ends_with('_') {
        return actual == name;
    }
    generated_name(actual, name)
        && (crc != 4_212_215_710
            || (property_checksum(actual, "TArray", 580_831_892) == Some(crc)
                && property_checksum(actual, "FCharacterAbilityEffectInfo", crc)
                    == Some(2_611_805_390)))
}

impl Catalog {
    /// Main-stream enum walks allow a trailing zero byte on these empty edits.
    pub const fn enum_resize(self, parent: u32) -> bool {
        matches!(self.scope, Scope::Main) && matches!(parent, 976048801 | 4177120669 | 1657992962)
    }
}

impl BuildId {
    /// Older SlotModifiers elements reference components without inline codes.
    pub fn enum_root(self, crc: u32) -> Option<&'static str> {
        if crc == 94_312_920 && self.modifiers() == ModifierLayout::Components {
            return None;
        }
        root(crc)
    }

    pub fn ability_statistic(self) -> &'static Signature {
        let checksum = if self.version() < "12.03" {
            2_902_927_578
        } else {
            1_046_360_960
        };
        signature(checksum).expect("both Statistic spellings are measured")
    }

    /// Expected checksum at a zero-based physical member handle. Some layouts
    /// use absolute slots and others use offsets from the parent declaration.
    /// Other non-enum scalars can remain opaque to this projection.
    pub fn enum_member(self, parent: u32, slot: u32, handle: u32) -> Option<u32> {
        let relative = handle.checked_sub(slot);
        let shift = u32::from(self.version() >= "13.10");
        let expanded = self.rounds().expanded;
        let result = if expanded { 10 } else { 3 };
        let expected = match (parent, handle, relative) {
            (94312920, _, Some(1)) => 117149320,
            (94312920, _, Some(2)) => 615017706,

            (3363157907, 4, _) => 385022507,
            (385022507, 9, _) => 115065496,
            (385022507, 10, _) => 1722537436,
            (385022507, h, _) if h == 102 + 2 * shift => 2349523235,
            (385022507, h, _) if h == 108 + 2 * shift => 1731223731,
            (1722537436, 17, _) => 4074180758,
            (1722537436, 23, _) => 1378464178,
            (1722537436, 26, _) => 2666639944,
            (1722537436, h, _) if h == 61 + shift => 3232674248,
            (2666639944, 30, _) => 3500230988,
            (2666639944, 34, _) => 4144175145,
            (2666639944, h, _) if h == 44 + shift => 1079137736,
            (3232674248, h, _) if h == 65 + shift => 1930347418,
            (3232674248, h, _) if h == 69 + shift => 2063140407,
            (3232674248, h, _) if h == 79 + 2 * shift => 2511148387,
            (1079137736, h, _) if h == 45 + shift => 2237993796,
            (2511148387, h, _) if h == 80 + 2 * shift => 6302035,

            (1349268968, _, Some(3)) => 2394924769,
            (1493759848, 6, _) => 1689463717,
            (1493759848, 11, _) => 3229265809,
            (976048801, _, Some(13)) => 3589631714,
            (976048801, _, Some(14)) => 1118571008,
            (1374206702, 4, _) => 1038463158,
            (576266545, 4, _) => 4228208913,
            (576266545, 6, _) => 2267879547,
            (576266545, 9, _) => 4177120669,
            (576266545, 13, _) => 4212215710,
            (4212215710, 14, _) => self.ability_statistic().compatible_checksum,
            (4212215710, 18, _) => 1657992962,
            (3301618856, 9, _) => 3597032544,
            (3301618856, 13, _) => 3133045507,
            (3301618856, 17, _) => 865691585,
            (3301618856, 34, _) => 4140995033,

            (1690573007, _, Some(1)) if expanded => 3386225255,
            (1690573007, _, Some(2)) if !expanded => 1956960439,
            (1690573007, _, Some(3)) if expanded => 1956960439,
            (1690573007, _, Some(4)) if expanded => 2407415955,
            (1690573007, _, Some(offset)) if offset == result => 933158172,
            (1690573007, _, Some(offset)) if offset == result + 1 => 2026293610,
            (2407415955, _, Some(3)) => 2303278884,
            (2407415955, _, Some(4)) if expanded => 188413519,
            (303536822, 13, _) => 2922277532,
            (3644336026, 2, _) => 2697682273,
            (785905880, _, Some(1)) => 3629164937,
            (3860219720, _, Some(2)) => 3499119048,
            (3860219720, _, Some(3)) => 1663795092,
            (_, _, Some(26)) => particle_variant(parent)?.compatible_checksum,
            (_, _, Some(27)) => particle_time_dilation(parent)?.compatible_checksum,
            _ => return None,
        };
        Some(expected)
    }
}
