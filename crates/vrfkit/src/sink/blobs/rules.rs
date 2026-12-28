//! Which wire type a flattened leaf has, per route, handle and declared name.

use smallvec::SmallVec;
use vrf_decode::{EffectArrayKind, FieldType};

use crate::sink::MeasuredArrayRoute;

/// How a measured-route leaf is typed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Leaf {
    Field(FieldType),
    /// KillData `WeaponTheme`: an FString that must carry its null terminator.
    WeaponTheme,
    /// An `FEffectData*` array, as the RPC parameters of the same name.
    Effect(EffectArrayKind),
    /// A raw container whose own array is typed by [`NESTED_RULES`].
    Nested,
}

/// An unmeasured handle is expected to stay raw. A known handle that fails
/// any guard is reportable even on routes that keep emitting raw children.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum LeafDecision {
    Typed(Leaf),
    Unmeasured,
    Refused,
}

impl LeafDecision {
    pub(super) fn record(self, refusals: &mut u64) -> Option<Leaf> {
        match self {
            Self::Typed(leaf) => Some(leaf),
            Self::Unmeasured => None,
            Self::Refused => {
                *refusals += 1;
                None
            }
        }
    }
}

/// What the overlay may say about a leaf a rule types.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Overlay {
    NoEntry,
    NoneOrSame,
    SameType,
    /// Exactly `Raw`: a descriptor kept raw in the table that the rule reads.
    RawEntry,
}

/// `(route, handle, declared name, declared checksum, leaf, overlay, widths)`.
/// A leaf is typed only when every column matches; `None` and `&[]` leave that
/// column unchecked. Anything else stays an exact raw child.
pub(super) type LeafRule = (
    MeasuredArrayRoute,
    u32,
    Option<&'static str>,
    Option<u32>,
    Leaf,
    Overlay,
    &'static [u32],
);

/// The leaf windows the measured routes type: wire types measured across the
/// corpus, not the values' meaning or units.
#[rustfmt::skip]
pub(super) const LEAF_RULES: &[LeafRule] = {
    use FieldType::{Bool, Byte, EnumByte, FName, FTextTree, Float, Int32, Int64, ObjectNetGuid, UniqueNetIdRepl, VectorDouble};
    use EffectArrayKind::{Float as Floats, Object as Objects};
    use Leaf::{Effect, Field, Nested, WeaponTheme};
    use MeasuredArrayRoute::*;
    use Overlay::*;
    &[
        (AllPlayersObfuscatedPlayerInformation, 48, Some("SubjectUniqueId"), Some(436_080_552), Field(UniqueNetIdRepl), NoneOrSame, &[408]),
        (AllPlayersObfuscatedPlayerInformation, 49, None, None, Field(Bool), SameType, &[]),
        (AllPlayersObfuscatedPlayerInformation, 50, None, None, Field(EnumByte), SameType, &[]),
        (TrackedRewards, 28, Some("RewardName"), Some(1_337_472_711), Field(FName), SameType, &[]),
        (TrackedRewards, 29, Some("LocalizedRewardName"), Some(483_770_233), Field(FTextTree), RawEntry, &[]),
        (TrackedRewards, 30, Some("InstancesOfReward"), Some(2_922_243_316), Field(Int32), SameType, &[]),
        (TrackedRewards, 31, Some("RewardGrantStrategy"), Some(3_589_631_714), Field(EnumByte), SameType, &[]),
        (TrackedRewards, 32, Some("Source"), Some(1_118_571_008), Field(EnumByte), SameType, &[]),
        (SelectedV2, 3, Some("EquippableDataAsset"), Some(1_793_937_854), Field(ObjectNetGuid), NoneOrSame, &[]),
        (SelectedV2, 4, Some("EquippableSkinDataAsset"), Some(3_765_038_216), Field(ObjectNetGuid), NoneOrSame, &[]),
        (SelectedV2, 5, Some("EquippableSkinLevelDataAsset"), Some(603_923_741), Field(ObjectNetGuid), NoneOrSame, &[]),
        (SelectedV2, 6, Some("EquippableSkinChromaDataAsset"), Some(3_166_589_204), Field(ObjectNetGuid), NoneOrSame, &[]),
        (SelectedV2, 7, Some("EquippableCharmDataAsset"), Some(3_345_806_642), Field(ObjectNetGuid), NoneOrSame, &[]),
        (SelectedV2, 8, Some("EquippableCharmLevelDataAsset"), Some(1_087_985_310), Field(ObjectNetGuid), NoneOrSame, &[]),
        // The four words of an `FGuid`. Declared `int32`: the four checksums imply
        // one parent seed only under the int32 spelling (uint32 implies four).
        (SelectedV2, 9, Some("A"), Some(3_055_317_389), Field(Int32), NoneOrSame, &[32]),
        (SelectedV2, 10, Some("B"), Some(3_032_643_242), Field(Int32), NoneOrSame, &[32]),
        (SelectedV2, 11, Some("C"), Some(3_044_510_647), Field(Int32), NoneOrSame, &[32]),
        (SelectedV2, 12, Some("D"), Some(2_977_855_716), Field(Int32), NoneOrSame, &[32]),
        (SelectedV2, 13, Some("EquippableAttachments"), Some(3_137_596_882), Nested, NoEntry, &[]),
        (KillData, 3, Some("Victim"), Some(3_990_035_472), Field(ObjectNetGuid), NoneOrSame, &[]),
        (KillData, 4, Some("KillingEquippableClass"), Some(2_071_131_011), Field(ObjectNetGuid), NoneOrSame, &[]),
        (KillData, 5, Some("WeaponTheme"), Some(1_839_952_321), WeaponTheme, NoEntry, &[]),
        (KillData, 6, Some("AssistingPlayers"), Some(1_689_463_717), Nested, NoEntry, &[]),
        (KillData, 9, Some("DamageType"), Some(2_992_423_760), Field(ObjectNetGuid), NoneOrSame, &[]),
        (KillData, 10, Some("DamageTaken"), Some(2_001_471_495), Field(Float), NoneOrSame, &[]),
        // The observed byte code; no enum label is claimed.
        (KillData, 11, Some("DamageRegion"), Some(3_229_265_809), Field(Byte), NoneOrSame, &[]),
        (KillData, 12, Some("GameTimeElapsed"), Some(3_684_431_363), Field(Float), NoneOrSame, &[]),
        (KillData, 13, Some("RoundTimestamp"), Some(2_328_473_242), Field(Float), NoneOrSame, &[]),
        (KillData, 14, Some("RoundNumber"), Some(843_024_485), Field(Int32), NoneOrSame, &[]),
        (KillData, 15, Some("bDidKillTriggerFinisher"), Some(2_795_684_046), Field(Bool), NoneOrSame, &[]),
        // The identifiers trade handles. SourceID at 3 was only an index;
        // at 4 it can also be the unnumbered DedicatedServerWorldSourceID.
        (ServerActiveEffects, 3, Some("EffectID"), Some(1_129_645_208), Field(Int64), SameType, &[64]),
        (ServerActiveEffects, 3, Some("SourceID"), Some(1_889_256_837), Field(FName), SameType, &[9]),
        (ServerActiveEffects, 4, Some("EffectID"), Some(1_129_645_208), Field(Int64), SameType, &[64]),
        (ServerActiveEffects, 4, Some("SourceID"), Some(1_889_256_837), Field(FName), SameType, &[9, 297]),
        (ServerActiveEffects, 5, None, None, Field(Bool), SameType, &[]),
        (ServerActiveEffects, 6, None, None, Field(Bool), SameType, &[]),
        (ServerActiveEffects, 7, None, None, Field(ObjectNetGuid), SameType, &[]),
        (ServerActiveEffects, 8, None, None, Field(ObjectNetGuid), SameType, &[]),
        (ServerActiveEffects, 9, Some("FloatValues"), Some(3_597_032_544), Effect(Floats), NoEntry, &[]),
        (ServerActiveEffects, 17, Some("ObjectValues"), Some(865_691_585), Effect(Objects), NoEntry, &[]),
        // No top-level overlay; the exact 192-bit windows decode on every measured build.
        (ServerActiveEffects, 29, Some("249"), Some(4_117_640_325), Field(VectorDouble), NoneOrSame, &[192]),
        (ServerActiveEffects, 30, Some("Translation"), None, Field(VectorDouble), NoneOrSame, &[]),
        (ServerActiveEffects, 31, Some("Scale3D"), None, Field(VectorDouble), NoneOrSame, &[]),
        (ServerActiveEffects, 32, Some("Socket"), Some(1_606_293_411), Field(FName), SameType, &[9, 105, 161, 201]),
        (ServerActiveEffects, 33, None, None, Field(Float), SameType, &[]),
        (ServerActiveEffects, 34, None, None, Field(EnumByte), SameType, &[]),
        (RequestedIgnoreActors, 5, Some("RequestedIgnoreActors"), Some(3_344_674_359), Field(ObjectNetGuid), NoneOrSame, &[]),
        // The property arrays hold one object reference per element, at the
        // widths measured on every build that declares them (no table entry).
        (VisibleCharacterOverrides, 3, Some("VisibleCharacterOverrides"), Some(3_002_942_450), Field(ObjectNetGuid), NoEntry, &[16, 24]),
        (AuthUsingCharacters, 6, Some("User"), Some(467_255_569), Field(ObjectNetGuid), NoEntry, &[16, 24]),
        (SpawnedAttributes, 55, Some("SpawnedAttributes"), Some(3_229_084_341), Field(ObjectNetGuid), NoEntry, &[8, 16, 24]),
    ]
};

/// The source and signed effect ID exchange slots after 12.04. The source
/// changes from indexed to literal on the later character builds.
pub(super) fn blind_rules(layout: vrf_decode::continuous_effects::Layout) -> [LeafRule; 9] {
    use FieldType::{Bool, FName, Float, Int64, ObjectNetGuid, UInt32};
    let members = crate::groups::blind_members(layout.source_first());
    let rule = |h: usize, ty, widths: &'static [u32]| {
        let (name, checksum) = members[h - 3];
        (
            MeasuredArrayRoute::ActiveBlinds,
            h as u32,
            Some(name),
            Some(checksum),
            Leaf::Field(ty),
            Overlay::NoneOrSame,
            widths,
        )
    };
    let id = |h| {
        if (h == 4) == layout.source_first() {
            let widths: &'static [u32] = if layout.source_id().bit_count() == 9 {
                &[9]
            } else {
                &[297]
            };
            rule(h, FName, widths)
        } else {
            rule(h, Int64, &[64])
        }
    };
    [
        rule(3, UInt32, &[32]),
        id(4),
        id(5),
        rule(6, Bool, &[1]),
        rule(7, Bool, &[1]),
        rule(8, Float, &[32]),
        rule(9, Float, &[32]),
        rule(10, ObjectNetGuid, &[16]),
        rule(11, ObjectNetGuid, &[8, 16, 24]),
    ]
}

/// The members of a [`Leaf::Nested`] container's array, apart from
/// [`LEAF_RULES`] so a top-level leaf at the same handle is never typed.
#[rustfmt::skip]
pub(super) const NESTED_RULES: &[LeafRule] = {
    use FieldType::ObjectNetGuid;
    use Leaf::Field;
    use MeasuredArrayRoute::{KillData, SelectedV2};
    use Overlay::NoneOrSame;
    &[
        (SelectedV2, 14, Some("SocketAsset"), Some(3_666_994_016), Field(ObjectNetGuid), NoneOrSame, &[]),
        (SelectedV2, 15, Some("AttachmentAsset"), Some(856_446_005), Field(ObjectNetGuid), NoneOrSame, &[]),
        (KillData, 7, Some("AssistingPlayers"), Some(1_417_448_159), Field(ObjectNetGuid), NoneOrSame, &[]),
    ]
};

/// A handle can move between declarations. Match its name too, and then
/// check the checksum, width and overlay of that particular declaration.
pub(super) fn leaf_rule(
    rules: &[LeafRule],
    route: MeasuredArrayRoute,
    handle: u32,
    width: u32,
    name: Option<&str>,
    checksum: Option<u32>,
    resolved: Option<FieldType>,
) -> LeafDecision {
    let mut decision = LeafDecision::Unmeasured;
    for &(r, h, want_name, want_checksum, leaf, overlay, widths) in rules {
        if r != route || h != handle {
            continue;
        }
        decision = LeafDecision::Refused;
        if want_name.is_some_and(|want| name != Some(want)) {
            continue;
        }
        let wanted = match leaf {
            Leaf::Field(field_type) => Some(field_type),
            _ => None,
        };
        let overlay_agrees = match overlay {
            Overlay::NoEntry => resolved.is_none(),
            Overlay::NoneOrSame => resolved.is_none() || resolved == wanted,
            Overlay::SameType => resolved.is_some() && resolved == wanted,
            Overlay::RawEntry => resolved == Some(FieldType::Raw),
        };
        if overlay_agrees
            && want_checksum.is_none_or(|want| checksum == Some(want))
            && (widths.is_empty() || widths.contains(&width))
        {
            return LeafDecision::Typed(leaf);
        }
    }
    decision
}

/// The handles `rules` types for `route`: all a strict preflight admits.
pub(super) fn rule_handles(rules: &[LeafRule], route: MeasuredArrayRoute) -> SmallVec<[u32; 16]> {
    rules
        .iter()
        .filter(|rule| rule.0 == route)
        .map(|rule| rule.1)
        .collect()
}

/// The CombatRoundReports members, by their pre-13.10 handle and name
/// (`tools/combat_reports.py` `NAMES`): the fallback for leaves the overlay has
/// no entry for. A handle alone does not identify a member, because 13.10
/// inserts members and moves the later ones (`Hits` sits where `Damage` did),
/// so a row applies only to its own name, or to an undeclared handle on the
/// legacy layout.
pub(super) fn combat_report_fallback(
    handle: u32,
    declared: Option<&str>,
    legacy: bool,
) -> Option<FieldType> {
    let (name, field_type) = match handle {
        3 => ("RoundNum", FieldType::Int32),
        5 => ("RoundNumber", FieldType::Int32),
        11 => ("ParticipantSubject", FieldType::FString),
        12 => ("ParticipantTeamName", FieldType::FName),
        13 => ("ParticipantCharacterIcon", FieldType::ObjectNetGuid),
        18 => ("DamageDealt", FieldType::Float),
        19 => ("HitsDealt", FieldType::Int32),
        20 => ("DamageRecieved", FieldType::Float),
        21 => ("HitsRecieved", FieldType::Int32),
        22 => ("bDidKill", FieldType::Bool),
        23 => ("AssistType", FieldType::EnumByte),
        24 => ("ParticipantsKillerState", FieldType::ObjectNetGuid),
        25 => ("bWasKiller", FieldType::Bool),
        45 | 80 => ("Region", FieldType::EnumByte),
        46 | 81 => ("Hits", FieldType::Int32),
        47 | 82 => ("Damage", FieldType::Float),
        48 | 83 => ("bIsWallPen", FieldType::Bool),
        49 | 84 => ("bIsKill", FieldType::Bool),
        50 | 85 => ("DestroyedArmor", FieldType::ObjectNetGuid),
        96 => ("CombatReportIndex", FieldType::Int32),
        98 => ("ResurrectorPlayerState", FieldType::ObjectNetGuid),
        103 => ("bDied", FieldType::Bool),
        _ => return None,
    };
    declared
        .map_or(legacy, |declared| declared == name)
        .then_some(field_type)
}
