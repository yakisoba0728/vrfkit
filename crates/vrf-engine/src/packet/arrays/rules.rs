#![forbid(unsafe_code)]

//! Identity checks for individual measured members. A known handle with
//! conflicting evidence contributes a refusal. An unknown one is untyped.

use super::{ArrayRoute, Group, declares, leaves::Leaf};
use vrf_decode::{EffectArrayKind, FieldType, continuous_effects::Layout};
use vrf_records::NetFieldExport;

#[derive(Clone, Copy)]
enum Requirement {
    Compatible,
    Identical,
    Absent,
    Raw,
}

#[derive(Clone, Copy)]
struct Rule {
    name: Option<&'static str>,
    crc: Option<u32>,
    widths: &'static [u32],
    value: Leaf,
    check: Requirement,
}

impl Rule {
    fn named(name: &'static str, crc: u32, ty: FieldType) -> Self {
        Self {
            name: Some(name),
            crc: Some(crc),
            widths: &[],
            value: Leaf::Scalar(ty),
            check: Requirement::Compatible,
        }
    }

    fn inferred(ty: FieldType) -> Self {
        Self {
            name: None,
            crc: None,
            widths: &[],
            value: Leaf::Scalar(ty),
            check: Requirement::Identical,
        }
    }

    fn extra(name: &'static str, crc: u32, value: Leaf) -> Self {
        Self {
            name: Some(name),
            crc: Some(crc),
            widths: &[],
            value,
            check: Requirement::Absent,
        }
    }

    fn widths(self, widths: &'static [u32]) -> Self {
        Self { widths, ..self }
    }
    fn exact(self) -> Self {
        Self {
            check: Requirement::Identical,
            ..self
        }
    }
    fn no_entry(self) -> Self {
        Self {
            check: Requirement::Absent,
            ..self
        }
    }

    fn matches(self, d: Option<&NetFieldExport>, bits: u32, overlay: Option<FieldType>) -> bool {
        let ty = match self.value {
            Leaf::Scalar(ty) => Some(ty),
            _ => None,
        };
        let compatible = match self.check {
            Requirement::Compatible => overlay.is_none() || overlay == ty,
            Requirement::Identical => overlay.is_some() && overlay == ty,
            Requirement::Absent => overlay.is_none(),
            Requirement::Raw => overlay == Some(FieldType::Raw),
        };
        compatible
            && (self.widths.is_empty() || self.widths.contains(&bits))
            && self
                .name
                .is_none_or(|name| d.is_some_and(|d| d.name == name))
            && self
                .crc
                .is_none_or(|crc| d.is_some_and(|d| d.compatible_checksum == crc))
    }
}

fn blind(layout: Layout, slot: u32) -> Option<Rule> {
    use FieldType::*;
    let named = Rule::named;
    Some(match slot {
        3 => named("BlindId", 2_836_858_544, UInt32).widths(&[32]),
        4 | 5 if (slot == 4) == layout.source_first() => {
            let widths: &[u32] = if layout.source_id().bit_count() == 9 {
                &[9]
            } else {
                &[297]
            };
            named("SourceID", 4_130_766_059, FName).widths(widths)
        }
        4 | 5 => named("EffectID", 3_321_413_110, Int64).widths(&[64]),
        6 => named("bLocalEffect", 2_802_682_995, Bool).widths(&[1]),
        7 => named("bTransient", 815_378_154, Bool).widths(&[1]),
        8 => named("InitialDuration", 1_370_668_337, Float).widths(&[32]),
        9 => named("StartNetMovementTime", 2_358_118_895, Float).widths(&[32]),
        10 => named("BlindConfig", 4_121_438_116, ObjectNetGuid).widths(&[16]),
        11 => named("CausingActor", 2_370_661_694, ObjectNetGuid).widths(&[8, 16, 24]),
        _ => return None,
    })
}

pub(super) fn blind_group(layout: Layout, group: &Group) -> bool {
    (3..=11).all(|h| {
        let Some(rule) = blind(layout, h) else {
            return false;
        };
        rule.name
            .zip(rule.crc)
            .is_some_and(|(name, crc)| declares(group, h, name, crc))
    })
}

fn equipment(h: u32) -> Option<Rule> {
    use FieldType::*;
    const PARTS: [(&str, u32); 6] = [
        ("EquippableDataAsset", 1_793_937_854),
        ("EquippableSkinDataAsset", 3_765_038_216),
        ("EquippableSkinLevelDataAsset", 603_923_741),
        ("EquippableSkinChromaDataAsset", 3_166_589_204),
        ("EquippableCharmDataAsset", 3_345_806_642),
        ("EquippableCharmLevelDataAsset", 1_087_985_310),
    ];
    const KEYS: [(&str, u32); 4] = [
        ("A", 3_055_317_389),
        ("B", 3_032_643_242),
        ("C", 3_044_510_647),
        ("D", 2_977_855_716),
    ];
    Some(match h {
        3..=8 => {
            let (name, crc) = PARTS[(h - 3) as usize];
            Rule::named(name, crc, ObjectNetGuid)
        }
        9..=12 => {
            let (name, crc) = KEYS[(h - 9) as usize];
            Rule::named(name, crc, Int32).widths(&[32])
        }
        13 => Rule::extra("EquippableAttachments", 3_137_596_882, Leaf::Nested),
        _ => return None,
    })
}

fn kill(h: u32) -> Option<Rule> {
    use FieldType::*;
    let named = Rule::named;
    Some(match h {
        3 => named("Victim", 3_990_035_472, ObjectNetGuid),
        4 => named("KillingEquippableClass", 2_071_131_011, ObjectNetGuid),
        5 => Rule::extra("WeaponTheme", 1_839_952_321, Leaf::Weapon),
        6 => Rule::extra("AssistingPlayers", 1_689_463_717, Leaf::Nested),
        9 => named("DamageType", 2_992_423_760, ObjectNetGuid),
        10 => named("DamageTaken", 2_001_471_495, Float),
        11 => named("DamageRegion", 3_229_265_809, Byte),
        12 => named("GameTimeElapsed", 3_684_431_363, Float),
        13 => named("RoundTimestamp", 2_328_473_242, Float),
        14 => named("RoundNumber", 843_024_485, Int32),
        15 => named("bDidKillTriggerFinisher", 2_795_684_046, Bool),
        _ => return None,
    })
}

fn effect(h: u32, d: Option<&NetFieldExport>) -> Option<Rule> {
    use FieldType::*;
    let named = Rule::named;
    Some(match h {
        3 | 4 if d.is_some_and(|d| d.name == "SourceID") => named("SourceID", 1_889_256_837, FName)
            .exact()
            .widths(if h == 3 { &[9] } else { &[9, 297] }),
        3 | 4 => named("EffectID", 1_129_645_208, Int64)
            .exact()
            .widths(&[64]),
        5 | 6 => Rule::inferred(Bool),
        7 | 8 => Rule::inferred(ObjectNetGuid),
        9 => Rule::extra(
            "FloatValues",
            3_597_032_544,
            Leaf::Effect(EffectArrayKind::Float),
        ),
        17 => Rule::extra(
            "ObjectValues",
            865_691_585,
            Leaf::Effect(EffectArrayKind::Object),
        ),
        29 => named("249", 4_117_640_325, VectorDouble).widths(&[192]),
        30 | 31 => Rule {
            name: Some(if h == 30 { "Translation" } else { "Scale3D" }),
            check: Requirement::Compatible,
            ..Rule::inferred(VectorDouble)
        },
        32 => named("Socket", 1_606_293_411, FName)
            .exact()
            .widths(&[9, 105, 161, 201]),
        33 => Rule::inferred(Float),
        34 => Rule::inferred(EnumByte),
        _ => return None,
    })
}

fn lookup(route: ArrayRoute, h: u32, d: Option<&NetFieldExport>, layout: Layout) -> Option<Rule> {
    use ArrayRoute::*;
    use FieldType::*;
    let named = Rule::named;
    Some(match (route, h) {
        (AllPlayersObfuscatedPlayerInformation, 48) => {
            named("SubjectUniqueId", 436_080_552, UniqueNetIdRepl).widths(&[408])
        }
        (AllPlayersObfuscatedPlayerInformation, 49) => Rule::inferred(Bool),
        (AllPlayersObfuscatedPlayerInformation, 50) => Rule::inferred(EnumByte),
        (TrackedRewards, 28) => named("RewardName", 1_337_472_711, FName).exact(),
        (TrackedRewards, 29) => Rule {
            check: Requirement::Raw,
            ..named("LocalizedRewardName", 483_770_233, FTextTree)
        },
        (TrackedRewards, 30) => named("InstancesOfReward", 2_922_243_316, Int32).exact(),
        (TrackedRewards, 31) => named("RewardGrantStrategy", 3_589_631_714, EnumByte).exact(),
        (TrackedRewards, 32) => named("Source", 1_118_571_008, EnumByte).exact(),
        (SelectedV2, _) => return equipment(h),
        (KillData, _) => return kill(h),
        (ServerActiveEffects, _) => return effect(h, d),
        (ActiveBlinds, _) => return blind(layout, h),
        (RequestedIgnoreActors, 5) => named("RequestedIgnoreActors", 3_344_674_359, ObjectNetGuid),
        (VisibleCharacterOverrides, 3) => {
            named("VisibleCharacterOverrides", 3_002_942_450, ObjectNetGuid)
                .no_entry()
                .widths(&[16, 24])
        }
        (AuthUsingCharacters, 6) => named("User", 467_255_569, ObjectNetGuid)
            .no_entry()
            .widths(&[16, 24]),
        (SpawnedAttributes, 55) => named("SpawnedAttributes", 3_229_084_341, ObjectNetGuid)
            .no_entry()
            .widths(&[8, 16, 24]),
        _ => return None,
    })
}

pub(super) fn strict_handles(route: ArrayRoute) -> &'static [u32] {
    use ArrayRoute::*;
    match route {
        ActiveBlinds => &[3, 4, 5, 6, 7, 8, 9, 10, 11],
        VisibleCharacterOverrides => &[3],
        AuthUsingCharacters => &[6],
        SpawnedAttributes => &[55],
        _ => &[],
    }
}

pub(super) fn nested_handles(route: ArrayRoute) -> &'static [u32] {
    match route {
        ArrayRoute::KillData => &[7],
        ArrayRoute::SelectedV2 => &[14, 15],
        _ => &[],
    }
}

fn nested(route: ArrayRoute, h: u32) -> Option<Rule> {
    let (name, crc) = match (route, h) {
        (ArrayRoute::KillData, 7) => ("AssistingPlayers", 1_417_448_159),
        (ArrayRoute::SelectedV2, 14) => ("SocketAsset", 3_666_994_016),
        (ArrayRoute::SelectedV2, 15) => ("AttachmentAsset", 856_446_005),
        _ => return None,
    };
    Some(Rule::named(name, crc, FieldType::ObjectNetGuid))
}

pub(super) fn select(
    route: ArrayRoute,
    layout: Layout,
    nested_member: bool,
    field: &vrf_decode::FlattenedField,
    declaration: Option<&NetFieldExport>,
    mut overlay: Option<FieldType>,
    refusals: &mut u64,
) -> Option<Leaf> {
    let slot = field.handle;
    let rule = if nested_member {
        nested(route, slot)?
    } else {
        lookup(route, slot, declaration, layout)?
    };
    if route == ArrayRoute::AllPlayersObfuscatedPlayerInformation
        && slot == 48
        && overlay == Some(FieldType::Raw)
    {
        overlay = None;
    }
    if rule.matches(declaration, field.bit_count, overlay) {
        Some(rule.value)
    } else {
        *refusals += 1;
        None
    }
}

pub(super) fn combat(h: u32, declared: Option<&str>, legacy: bool) -> Option<FieldType> {
    use FieldType::*;
    let (name, ty) = match h {
        3 => ("RoundNum", Int32),
        5 => ("RoundNumber", Int32),
        11 => ("ParticipantSubject", FString),
        12 => ("ParticipantTeamName", FName),
        13 => ("ParticipantCharacterIcon", ObjectNetGuid),
        18 => ("DamageDealt", Float),
        19 => ("HitsDealt", Int32),
        20 => ("DamageRecieved", Float),
        21 => ("HitsRecieved", Int32),
        22 => ("bDidKill", Bool),
        23 => ("AssistType", EnumByte),
        24 => ("ParticipantsKillerState", ObjectNetGuid),
        25 => ("bWasKiller", Bool),
        45 | 80 => ("Region", EnumByte),
        46 | 81 => ("Hits", Int32),
        47 | 82 => ("Damage", Float),
        48 | 83 => ("bIsWallPen", Bool),
        49 | 84 => ("bIsKill", Bool),
        50 | 85 => ("DestroyedArmor", ObjectNetGuid),
        96 => ("CombatReportIndex", Int32),
        98 => ("ResurrectorPlayerState", ObjectNetGuid),
        103 => ("bDied", Bool),
        _ => return None,
    };
    declared.map_or(legacy, |n| n == name).then_some(ty)
}
