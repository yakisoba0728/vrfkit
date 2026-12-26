//! Additive decoders for two payload shapes the field stream hands over whole:
//! the parent row keeps its `raw_bits` and is emitted either way, these only
//! add rows, and a decoder that fails leaves the export as it would have been.
//!
//! - **Flattened arrays.** UE flattens a `TArray` element's members onto
//!   consecutive handles of the enclosing group, whose net field exports name
//!   them; `decode_struct_array` walks that, and this module types the leaves.
//! - **Struct blobs.** `RoundResults`, `TeamEconomy` and `RoundInfos`, opaque
//!   to the overlay, have dedicated decoders in `vrf-decode`.
//!
//! This file decides which decoder a field belongs to ([`classify_field_route`]
//! and the measured route identities); `blobs/` holds the decoders.

mod flattened;
mod framing;
mod leaves;
mod nested;
mod rules;
mod single_object;
mod struct_blobs;
#[cfg(test)]
mod tests;

use smallvec::SmallVec;
use vrf_decode::FlattenedField;
use vrf_export::FieldValue;
use vrf_schema::NetFieldExportGroup;

use super::{ExportSink, FieldValues, MeasuredArrayRoute};
use crate::groups::{BOMB_GAME_STATE, OWNER_EXCLUSIVE_PLAYER_INFO};

pub(super) use framing::strict_nested_array_preflight;
pub(super) use leaves::{decode_leaf_with_stats, finite_vector};

/// Over 99% of the declaration lists on the reference builds fit inline.
/// Larger groups keep all their slots, including unnamed gaps.
type DeclaredNames<'g> = SmallVec<[Option<&'g str>; 128]>;

/// What the replay declares at `handle`.
fn declared_at<T: Copy>(slots: &[Option<T>], handle: u32) -> Option<T> {
    slots.get(handle as usize).copied().flatten()
}

/// The measured identity of `MeasuredArrayRoute::AbilityEffectLocations`: the
/// replicating component group, the one declared array name and its checksum.
/// `tools/check_entry_survival.py` reads this triple.
const ABILITY_EFFECT_LOCATIONS_ROUTE: (&str, &str, u32) = (
    "/Game/Characters/_Core/Comp_AbilityStatisticsReplicator.Comp_AbilityStatisticsReplicator_C",
    "EffectLocations_43_87E1E5154C2FB9C8A2D7FABF07AB5AF2",
    4_177_120_669,
);

/// The measured route a flattened-array parent belongs to, from its exact
/// group, name and checksum. Whether the replay's branch admits that route is
/// a separate question, answered by `ExportSink::admits`.
fn measured_array_route(
    group: &str,
    parent: &str,
    checksum: Option<u32>,
) -> Option<MeasuredArrayRoute> {
    let route = match (group, parent, checksum) {
        (
            "/Script/ShooterGame.OwnerExclusivePlayerInfo",
            "AllPlayersObfuscatedPlayerInformation",
            Some(1_349_268_968),
        ) => MeasuredArrayRoute::AllPlayersObfuscatedPlayerInformation,
        ("/Script/ShooterGame.OwnerExclusivePlayerInfo", "TrackedRewards", Some(976_048_801)) => {
            MeasuredArrayRoute::TrackedRewards
        }
        ("/Script/ShooterGame.PersonalizationComponent", "SelectedV2", Some(4_218_721_055)) => {
            MeasuredArrayRoute::SelectedV2
        }
        ("/Script/ShooterGame.PlayerMatchStatsComponent", "KillData", Some(1_493_759_848)) => {
            MeasuredArrayRoute::KillData
        }
        (
            "/Script/ShooterGame.EffectManagerComponent",
            "ServerActiveEffects",
            Some(3_301_618_856),
        ) => MeasuredArrayRoute::ServerActiveEffects,
        (
            "/Script/ShooterGame.FiniteSpeedMovementComponent",
            "RequestedIgnoreActors",
            Some(1_063_739_204),
        ) => MeasuredArrayRoute::RequestedIgnoreActors,
        ("/Script/ShooterGame.BlindManagerComponent", "ActiveBlinds", Some(3_853_965_310)) => {
            MeasuredArrayRoute::ActiveBlinds
        }
        (_, "FocusProjectiles", Some(957_945_936)) => MeasuredArrayRoute::FocusProjectiles,
        ("/Script/ShooterGame.ActorListTransitionContext", "Actors", Some(898_531_397)) => {
            MeasuredArrayRoute::ActorListActors
        }
        ("/Script/ShooterGame.PlayspaceComponent", "AuthPlayspaces", Some(3_019_321_445)) => {
            MeasuredArrayRoute::PlayspaceAuthPlayspaces
        }
        (
            "/Script/InputTooling.AimToolingPointsTargetComponent",
            "AttachChildren",
            Some(810_359_350),
        ) => MeasuredArrayRoute::AttachChildren,
        (_, "AttachmentDataAssets", Some(1_096_870_928)) => {
            MeasuredArrayRoute::AttachmentDataAssets
        }
        (
            "/Script/ShooterGame.ShooterCharacterVisionComponent",
            "VisibleCharacterOverrides",
            Some(2_906_939_783),
        ) => MeasuredArrayRoute::VisibleCharacterOverrides,
        ("/Script/ShooterGame.UsableComponent", "AuthUsingCharacters", Some(2_354_322_982)) => {
            MeasuredArrayRoute::AuthUsingCharacters
        }
        (
            "/Script/ShooterGame.AresAbilitySystemComponent",
            "SpawnedAttributes",
            Some(3_532_347_751),
        ) => MeasuredArrayRoute::SpawnedAttributes,
        _ => return None,
    };
    Some(route)
}

/// Which `PlayerIdentity` field a row is, on a BombPlayerState group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(super) enum PlayerField {
    /// Not a BombPlayerState group (through `canonical_group`), or no name:
    /// nothing is recorded.
    NotPlayerState,
    /// Another named field of that group: it still opens the actor's entry.
    Other,
    Subject,
    SpawnedCharacter,
}

/// Every additive pass's verdict on one declared field, a pure function of the
/// group path, the field's name and its declared checksum, so the memo computes
/// it once per handle instead of string-matching each row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct FieldRoute {
    pub(super) expansion: Option<Expansion>,
    pub(super) player: PlayerField,
}

impl FieldRoute {
    /// A field no additive pass owns.
    pub(super) const PLAIN: Self = Self {
        expansion: None,
        player: PlayerField::NotPlayerState,
    };
}

/// Only one decoder expands a given parent. Player tracking is independent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Expansion {
    Array(ArrayKind),
    Blob(StructBlob),
    MultiContents,
}

/// The two component arrays also occur under class names with a Blueprint
/// suffix. A function name or the package prefix cannot supply the class.
fn component_class(group: &str) -> Option<&str> {
    if group.contains(':') {
        return None;
    }
    let class = group.rsplit_once('.').map_or(group, |(_, name)| name);
    Some(class.strip_suffix("_C").unwrap_or(class))
}

/// Classify a field of `group` named `name` with declared `checksum`. Must stay
/// the one place these tests live: the memo's cached copy and the differential
/// test both call it.
pub(super) fn classify_field_route(
    group: &str,
    name: Option<&str>,
    checksum: Option<u32>,
) -> FieldRoute {
    let Some(parent) = name else {
        return FieldRoute::PLAIN;
    };
    let canonical = vrf_decode::canonical_group(group);
    let player = if canonical == super::stream::BOMB_PLAYER_STATE {
        match parent {
            "Subject" => PlayerField::Subject,
            "SpawnedCharacter" => PlayerField::SpawnedCharacter,
            _ => PlayerField::Other,
        }
    } else {
        PlayerField::NotPlayerState
    };
    // A class name can also occur in a ClassNetCache or RPC path.
    // Only the declaring class (including its exact aliases) owns these blobs.
    let expansion = match parent {
        "RoundResults" if canonical == BOMB_GAME_STATE => {
            Some(Expansion::Blob(StructBlob::RoundResults))
        }
        "TeamEconomy" if canonical == BOMB_GAME_STATE => {
            Some(Expansion::Blob(StructBlob::TeamEconomy))
        }
        "RoundInfos" if canonical == OWNER_EXCLUSIVE_PLAYER_INFO => {
            Some(Expansion::Blob(StructBlob::RoundInfos))
        }
        "MultiContents" if canonical == "/Script/ShooterGame.MultiItemSlot" => {
            Some(Expansion::MultiContents)
        }
        "Rounds"
            if component_class(canonical).is_some_and(|class| {
                class == "CombatReportComponent" || class.ends_with("_CombatReportComponent")
            }) =>
        {
            Some(Expansion::Array(ArrayKind::Rounds))
        }
        "AbilityCastsThisRound"
            if component_class(canonical) == Some("Comp_AbilityStatisticsReplicator") =>
        {
            Some(Expansion::Array(ArrayKind::AbilityCasts))
        }
        _ => measured_array_route(group, parent, checksum)
            .map(|route| Expansion::Array(ArrayKind::Measured(route))),
    };
    FieldRoute { expansion, player }
}

/// A flattened array this module expands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ArrayKind {
    /// `CombatReportComponent.Rounds`: the overlay, then
    /// [`combat_report_fallback`] where it has no entry.
    Rounds,
    /// `AbilityCastsThisRound`, whose `Effects` array the walker sees only
    /// through [`ABILITY_CASTS_SCHEMA`].
    AbilityCasts,
    /// A checksum-gated route this replay's branch admits.
    Measured(MeasuredArrayRoute),
}

/// The struct-blob fields that have a dedicated decoder in `vrf-decode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StructBlob {
    RoundResults,
    TeamEconomy,
    RoundInfos,
}

/// Replay names by handle. Read checksums directly from the same group.
fn declared_names(group: Option<&NetFieldExportGroup>) -> DeclaredNames<'_> {
    let Some(group) = group else {
        return DeclaredNames::new();
    };
    group
        .fields
        .iter()
        .map(|slot| slot.as_ref().map(|field| field.name.as_str()))
        .collect()
}

impl ExportSink<'_> {
    /// Emit the children of a routed parent before the unmodified raw row.
    #[cold]
    pub(super) fn expand_field(
        &mut self,
        handle: u32,
        parent: &str,
        expansion: Expansion,
        raw: &[u8],
        bit_count: u32,
    ) {
        match expansion {
            Expansion::Array(kind) => self.with_array_decoders(|sink, arrays| {
                sink.emit_flattened_array(arrays, handle, parent, kind, raw, bit_count)
            }),
            Expansion::Blob(kind) => self.decode_struct_blob(parent, kind, raw, bit_count),
            Expansion::MultiContents => self.emit_multi_contents(raw, bit_count),
        }
    }

    /// Push one row decoded out of a parent payload, named by concatenating
    /// `name`. Addressed inside the payload, not by a declared handle, so its
    /// checksum is null.
    pub(super) fn push_child(
        &mut self,
        handle: u32,
        name: &[&str],
        field: &FlattenedField,
        value: FieldValue,
    ) {
        self.push_field(|names| FieldValues {
            handle,
            field_name: Some(names.intern_fmt(|out| {
                for part in name {
                    out.push_str(part);
                }
            })),
            compatible_checksum: None,
            bit_count: field.bit_count,
            raw_bits: Some(SmallVec::from_slice(&field.raw_bits)),
            value,
        });
    }
}
