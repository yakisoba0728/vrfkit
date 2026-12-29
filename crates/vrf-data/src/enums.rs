//! The observed code set is separate from the unsigned domain of each field.
//! Numeric FNames are rendered differently from their checksum spellings.

use crate::{enum_checksum, generated_name};
mod arrays;
mod context;
mod names;
pub use arrays::{CONTAINERS, ROOTS, container, container_matches, root};
pub use context::Projection;
pub use names::candidates;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Signature {
    pub compatible_checksum: u32,
    pub property: &'static str,
    pub cpp_type: &'static str,
    pub parent: u32,
    pub width: u8,
    pub generated: bool,
    pub nested: bool,
    pub codes: &'static [u8],
}

impl Signature {
    pub const fn rendered(&self) -> &'static str {
        match self.compatible_checksum {
            2250887200 => "200",
            1710918439 => "215",
            4109980037 => "216",
            965928656 => "241",
            _ => self.property,
        }
    }

    pub fn verifies(&self, name: &str) -> bool {
        let actual = if name == self.rendered() {
            self.property
        } else {
            name
        };
        let spelling = if self.generated {
            actual
                .strip_prefix(self.property)
                .is_some_and(|tail| generated_name(tail, "_"))
        } else {
            actual == self.property
        };
        spelling
            && enum_checksum(actual, self.cpp_type, self.parent, self.width)
                == Some(self.compatible_checksum)
    }

    pub fn accepts(&self, rendered: &str) -> bool {
        if self.generated {
            self.verifies(rendered)
        } else {
            self.rendered() == rendered
        }
    }

    pub fn observed(&self, code: u8) -> bool {
        self.codes.binary_search(&code).is_ok()
    }
}

enum Source {
    Direct,
    Nested,
    /// The full generated name is only available in a live export.
    Generated(u32),
}

use Source::*;

const fn descriptor(
    source: Source,
    property: &'static str,
    cpp_type: &'static str,
    parent: u32,
    width: u8,
    codes: &'static [u8],
) -> Signature {
    assert!(width > 0 && width <= 8 && !codes.is_empty());
    let mut i = 0;
    while i < codes.len() {
        assert!((codes[i] as u16) < (1u16 << width));
        assert!(i == 0 || codes[i] > codes[i - 1]);
        i += 1;
    }
    let compatible_checksum = match source {
        Generated(crc) => crc,
        _ => enum_checksum(property, cpp_type, parent, width).unwrap(),
    };
    Signature {
        compatible_checksum,
        property,
        cpp_type,
        parent,
        width,
        codes,
        generated: matches!(source, Generated(_)),
        nested: !matches!(source, Direct),
    }
}

const ITEM: &str = "EAresItemSlot";
const PHASE: &str = "EAresGamePhase";
const DAMAGE: &str = "EAresRegionalDamage";
const ROLE: &str = "EAresTeamRole";
const PARTICLE: &str = "EAresParticleVariantColor";
const DILATION: &str = "TEnumAsByte<EAres_ParticleTimeDilationOverrideBehaviour>";
const TEAM: u32 = 3706871991;
const RESULT: u32 = 2344899009;
const ROLE_BYTE: &str = "TEnumAsByte<ENetRole>";

/// Root, parent seed, generated variant CRC and time-dilation CRC, in table order.
pub const PARTICLES: &[(u32, u32, u32, u32)] = &[
    (2128990497, 2477473199, 1865242507, 3109464256),
    (641767524, 507684172, 1469509420, 1785262224),
    (1307891182, 3233482759, 4092523408, 585227713),
    (3082188509, 1658024473, 3249809017, 1747296000),
    (1006746728, 2845895341, 3773712020, 384910933),
];

const fn particle(i: usize, dilation: bool) -> Signature {
    let (_, parent, variant, time) = PARTICLES[i];
    if dilation {
        descriptor(
            Generated(time),
            "TimeDilationOverrideBehaviour_91",
            DILATION,
            parent,
            2,
            &[0],
        )
    } else {
        let codes: &[u8] = if i == 1 || i == 4 {
            &[0, 2, 3]
        } else {
            &[0, 1, 2, 3]
        };
        descriptor(Generated(variant), "Variant_87", PARTICLE, parent, 3, codes)
    }
}

#[rustfmt::skip]
const STATS: &[u8] = &[0,1,2,3,4,5,6,7,8,9,10,12,13,14,15,16,17,18,19,25,27,35,36,50,51,53,56,57,62,65];
#[rustfmt::skip]
const EXPANDED_STATS: &[u8] = &[0,1,2,3,4,5,6,7,8,9,10,12,13,14,15,16,17,18,19,25,27,35,36,50,51,53,56,57,62,65,67,68,73];
#[rustfmt::skip]
const ACTIONS: &[u8] = &[4,6,7,9,10,14,15,16,17,18,35,36,39,41,42,43,44,45,58,61,64,66,75,80,81,83,85,86,87,88,96,97];

/// Declaration order is stable for contract export. Static checksums are
/// computed at compile time from the full spellings, including wrappers.
#[rustfmt::skip]
pub const SIGNATURES: &[Signature] = &[
    descriptor(Direct, "AddedCompatibility", ITEM, 0, 8, &[1]),
    descriptor(Nested, "TargetSlot", ITEM, 3445281665, 8, &[14,15,16]),
    descriptor(Nested, "AddedCompatibility", ITEM, 3445281665, 8, &[0,1]),
    descriptor(Direct, "VariantColor", PARTICLE, 0, 3, &[1,2,3]),
    particle(0,false),particle(1,false),particle(2,false),particle(3,false),particle(4,false),
    particle(0,true),particle(1,true),particle(2,true),particle(3,true),particle(4,true),
    descriptor(Direct, "DoorState", "EAresDoorState", 1562472373, 3, &[0,1,2,3]),
    descriptor(Direct, "Transition", "EAresDoorTransition", 1562472373, 2, &[0,1]),
    descriptor(Nested, "Status", "EGroundVolumeFragmentStatus", 1254803148, 3, &[0,1,2,3]),
    descriptor(Direct, "Status", "EMissionStatus", 1190129640, 8, &[1,2]),
    descriptor(Direct, "Status", "EObjectiveStatus", 4138210737, 8, &[1,2]),
    descriptor(Direct, "State", "TEnumAsByte<SmokeState>", 0, 3, &[1]),
    descriptor(Direct, "ExternalSlot", ITEM, 0, 8, &[4]),
    descriptor(Generated(2902927578), "Statistic_2", "TEnumAsByte<ECharacterAbilityStatisticList>", 2611805390, 7, STATS),
    descriptor(Generated(1046360960), "Statistic_2", "ECharacterAbilityStatisticList", 2611805390, 7, EXPANDED_STATS),
    descriptor(Direct, "StopEffectType", "EStopEffectType", 0, 2, &[1]),
    descriptor(Direct, "Priority", "EVOLinePriority", 0, 3, &[1,2,3,4,5,6]),
    descriptor(Direct, "CooldownOption", "EZoomCooldownOption", 2303398978, 2, &[0,1]),
    descriptor(Direct, "CommActionEnum", "TEnumAsByte<NonVerbalCommTypesEnum>", 0, 7, ACTIONS),
    descriptor(Direct, "Team", "EAresTeam", 0, 8, &[0,1]),
    descriptor(Direct, "BombTickState", "TEnumAsByte<EBombTickState>", 0, 3, &[1,2,3,4]),
    descriptor(Direct, "Priority", "TEnumAsByte<VOPriorityEnum>", 0, 3, &[1,2,3,5]),
    descriptor(Direct, "RequestState", "EAresGunRequestState", 858683953, 2, &[0,1]),
    descriptor(Direct, "TeamRole", ROLE, 0, 3, &[1]),
    descriptor(Direct, "TeamRole", ROLE, TEAM, 3, &[1,2]),
    descriptor(Direct, "InitialRole", ROLE, TEAM, 3, &[1,2]),
    descriptor(Direct, "TargetSlot", ITEM, 0, 8, &[12,13,14,15]),
    descriptor(Direct, "TraceChannel", "TEnumAsByte<ECollisionChannel>", 0, 6, &[2]),
    descriptor(Direct, "CurrentState", "EVoteState", 0, 3, &[1,2,3,4]),
    descriptor(Direct, "EquipSpeedOverride", "EEquipSpeed", 0, 3, &[0,3]),
    descriptor(Direct, "Type", "EAresRoundBannerType", 341672381, 3, &[0,1,2,3,4,5]),
    descriptor(Direct, "New State", "EAresDoorState", 0, 3, &[1,2,3]),
    descriptor(Direct, "NewState", "EAresDoorState", 0, 3, &[1,2,3]),
    descriptor(Direct, "Old State", "EAresDoorState", 0, 3, &[1,2,3]),
    descriptor(Direct, "OldState", "EAresDoorState", 0, 3, &[1,2,3]),
    descriptor(Direct, "Type", "EAresRoundBannerType", 580549937, 3, &[0,1,2,3,4,5]),
    descriptor(Direct, "AuthCurrentState", "ETrapState", 0, 3, &[1,2,3,4,5]),
    descriptor(Direct, "EquipSpeed", "EEquipSpeed", 0, 3, &[1]),
    descriptor(Direct, "SpeedUnit", "ESplineMovementSpeedUnit", 0, 2, &[0,1]),
    descriptor(Direct, "RegionalDamage", DAMAGE, 1947608646, 8, &[5]),
    descriptor(Direct, "RegionalDamage", DAMAGE, 1211885522, 8, &[0,1,2]),
    descriptor(Direct, "NewState", "ETrapState", 0, 3, &[2,4,5,6]),
    descriptor(Direct, "DownedTimerState", "EDownedTimerState", 0, 2, &[0,1,2]),
    descriptor(Direct, "NewGamePhase", PHASE, 0, 8, &[2,3,4,5]),
    descriptor(Direct, "RequestState", "EAresGunRequestState", 629964580, 2, &[0]),
    descriptor(Direct, "MatchTimeoutState", "EAresMatchTimeoutState", 4262375574, 3, &[0,1,2]),
    descriptor(Direct, "AllianceFilter", "TEnumAsByte<EAresAlliance>", 0, 3, &[1,3]),
    descriptor(Direct, "RemoteRole", ROLE_BYTE, 0, 3, &[1,2]),
    descriptor(Direct, "Role", ROLE_BYTE, 0, 3, &[3]),
    descriptor(Direct, "ModuleType", "EForceModuleType", 1037888158, 3, &[0,1,2]),
    descriptor(Direct, "EquipSource", "EEquipSource", 0, 4, &[0,1,2,4,5,6,9]),
    descriptor(Direct, "AuthEquipSpeed", "EEquipSpeed", 0, 3, &[0,1,2]),
    descriptor(Direct, "AutoEquipSpeed", "EEquipSpeed", 0, 3, &[0,1,2]),
    descriptor(Direct, "RegionalDamage", DAMAGE, 1880502250, 8, &[0,1,2,5]),
    descriptor(Direct, "RegionalDamage", DAMAGE, 1789087146, 8, &[5]),
    descriptor(Direct, "UseFinishType", "EUseFinishType", 2337057398, 2, &[0,1,2]),
    descriptor(Direct, "NewPhase", PHASE, 0, 8, &[2,3,4,5,6]),
    descriptor(Direct, "PurchasableTransactionSource", "EInventoryTransaction", 0, 5, &[2,12,14]),
    descriptor(Direct, "BombState", "TEnumAsByte<EAresBombStates>", 0, 4, &[0,1,2,3,4,5,6]),
    descriptor(Direct, "OldPhase", PHASE, 0, 8, &[1,2,3,4,5,6]),
    descriptor(Direct, "Phase", PHASE, 0, 8, &[1,2]),
    descriptor(Direct, "PlantSite", "TEnumAsByte<BombSiteEnum>", 0, 2, &[1,2]),
    descriptor(Direct, "BombDefuseState", "TEnumAsByte<BombDefusingState>", 0, 2, &[0,1,2]),
    descriptor(Direct, "PlantedAtSite", "TEnumAsByte<BombSiteEnum>", 0, 2, &[1,2]),
    descriptor(Direct, "CompletionState", "EMatchCompletionState", 1977073318, 4, &[1,5,6]),
    descriptor(Nested, "AssistType", "EAresAssistType", 426317549, 5, &[0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15]),
    descriptor(Nested, "GamePhase", PHASE, 3246620999, 8, &[2,3,4,5,254]),
    descriptor(Nested, "Region", DAMAGE, 3770526108, 8, &[0,1,2,5]),
    descriptor(Nested, "Region", DAMAGE, 3819518531, 8, &[0,1,2,5]),
    descriptor(Nested, "GamePhase", PHASE, 2655781272, 8, &[2,3,4,5,254]),
    descriptor(Nested, "GamePhase", PHASE, 3992278563, 8, &[2,3,4,5]),
    descriptor(Nested, "GamePhase", PHASE, 1714215072, 8, &[2,3,4,5,254]),
    descriptor(Nested, "GamePhase", PHASE, 4113976507, 8, &[2,3,4,5]),
    descriptor(Nested, "ConnectionStatus", "EConnectionStatus", 1861471231, 3, &[1,2,3,4]),
    descriptor(Nested, "GamePhase", PHASE, 1618826215, 8, &[2,3,4,5,254]),
    descriptor(Nested, "GamePhase", PHASE, 3648181842, 8, &[4,5,254]),
    descriptor(Nested, "GamePhase", PHASE, 302131849, 8, &[2,4,5,254]),
    descriptor(Nested, "DamageRegion", DAMAGE, 895438692, 8, &[0,1,2,5]),
    descriptor(Nested, "Source", "ERewardSource", 2893392948, 3, &[0,1,2,3]),
    descriptor(Nested, "RewardGrantStrategy", "EAresRewardGrantStrategy", 2893392948, 2, &[0,1]),
    descriptor(Nested, "Type", "EAbilityTuningValueType", 2149152977, 3, &[0,1,2,3]),
    descriptor(Generated(4228208913), "Slot_12", ITEM, 580831892, 8, &[0,3,4,5,9]),
    descriptor(Generated(2267879547), "RoundPhase_25", PHASE, 580831892, 8, &[2,3,4,5]),
    descriptor(Nested, "AllianceFilter", "TEnumAsByte<EAresAlliance>", 965586717, 3, &[0,3]),
    descriptor(Nested, "RoundResult", "EAresRoundOutcome", RESULT, 4, &[0,1,2,3,5]),
    descriptor(Nested, "WinningTeamMode", "EAresRoundWinningTeamMode", RESULT, 3, &[1]),
    descriptor(Nested, "WinningTeamRole", ROLE, RESULT, 3, &[1,2]),
    descriptor(Nested, "Status", "ENodeStatus", 2244131408, 3, &[0,2,3,4]),
    descriptor(Nested, "ModuleType", "EForceModuleType", 114903008, 3, &[0,1,2,3]),
    descriptor(Nested, "AssistType", "EAresAssistType", 2328598778, 5, &[1,2,3,4,5,6,7,8,9,10,11,12,13,14,15]),
    descriptor(Nested, "TeamRole", ROLE, 317912611, 3, &[1,2]),
    descriptor(Nested, "TeamOutcome", "EAresRoundTeamOutcome", 317912611, 3, &[1,2]),
    descriptor(Nested, "TeamRole", ROLE, 699197927, 3, &[1,2]),
    descriptor(Nested, "InitialRole", ROLE, 699197927, 3, &[1,2]),
];

const BY_CHECKSUM: [u8; SIGNATURES.len()] = {
    assert!(SIGNATURES.len() <= 256);
    let mut index = [0u8; SIGNATURES.len()];
    let mut i = 0;
    while i < index.len() {
        let mut j = i;
        let crc = SIGNATURES[i].compatible_checksum;
        while j > 0 {
            let previous = SIGNATURES[index[j - 1] as usize].compatible_checksum;
            assert!(previous != crc);
            if previous < crc {
                break;
            }
            index[j] = index[j - 1];
            j -= 1;
        }
        index[j] = i as u8;
        i += 1;
    }
    index
};

pub fn signature(crc: u32) -> Option<&'static Signature> {
    let i = BY_CHECKSUM
        .binary_search_by_key(&crc, |&i| SIGNATURES[i as usize].compatible_checksum)
        .ok()?;
    Some(&SIGNATURES[BY_CHECKSUM[i] as usize])
}

pub fn particle_variant(root: u32) -> Option<&'static Signature> {
    signature(PARTICLES.iter().find(|r| r.0 == root)?.2)
}

pub fn particle_time_dilation(root: u32) -> Option<&'static Signature> {
    signature(PARTICLES.iter().find(|r| r.0 == root)?.3)
}
