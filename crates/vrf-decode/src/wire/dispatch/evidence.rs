#![forbid(unsafe_code)]

//! Owned companions. Ranges always address the original packet field buffer.
//! Only successfully validated observations contribute to the width totals.

use crate::wire::{ArmorUpdate, LocationPlay, Resurrection, Route, Routes, health, reflection};
pub use crate::{
    FTextArgument, FTextArgumentValue, FTextName, FTextNumberFormat, FTextTree,
    continuous_effects::{
        ActiveBlinds, ActiveEffect, BlindWrite, EffectId, EffectSocket, EffectSource, EffectStop,
        Error as EffectError, LocationPlay as LocationValues, LocationStop, Tagged,
    },
    gameplay_effects::{
        ActiveGameplayEffect, Delta as GameplayEffectDelta, EffectContext,
        Error as GameplayEffectError, ModifiedAttribute,
    },
    input_event::{Error as InputError, InputCapture, InputEvent},
    melee::{Error as MeleeError, HitResult, MeleeImpact},
    notifications::Error as NotificationError,
    replicated::{
        AbilityTuningValues, AssetId, Error as ArrayError, ForceHandle, MultiContents,
        PredictedForceModule, ReferenceList, RevealDelta, RevealDuration, RevealWrite, RewardWrite,
        RiftTimer, RiftUpdate, Selection, SelectionAttachment, SlotModifier, SlotModifiers,
        TrackedRewards, VoiceSwitch,
    },
    reset_pose::ResetPose,
    structs::{EliminatedTeam, RoundResultUpdate},
};
use std::{ops::Range, sync::Arc};
pub use vrf_data::GameplayEffectSource;
use vrf_records::FieldRecord;

#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct AbilityTuning {
    pub tag_name: String,
    pub values: AbilityTuningValues,
    pub class_package: Option<Arc<str>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum VoiceRequest {
    ToTeam,
    ToAll,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct VoiceEvent {
    pub request: VoiceRequest,
    pub net_guid: u32,
    pub name: Arc<str>,
    pub package: Arc<str>,
}

#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Value {
    SlotModifiers(SlotModifiers),
    MultiContents(MultiContents),
    Attachments(Vec<AssetId>),
    VoiceSwitches(Vec<VoiceSwitch>),
    SpecificAllies([u32; 2]),
    PredictedForceModule(Option<PredictedForceModule>),
    ForceCleanup(Vec<ForceHandle>),
    Asset(AssetId),
    TrackedRewards(TrackedRewards),
    InputCapture(InputCapture),
    EffectStop(EffectStop),
    MeleeImpact(Box<MeleeImpact>),
    ActiveEffects(Vec<ActiveEffect>),
    AbilityTunings(Vec<AbilityTuning>),
    HaloAction(Option<u8>),
    BombBeep(Option<u8>),
    ZoomCode(u8),
    VoiceEvent(VoiceEvent),
    VoicePriority {
        request: VoiceRequest,
        code: u8,
    },
    GameplayEffects {
        source: GameplayEffectSource,
        delta: Box<GameplayEffectDelta>,
    },
    Health(health::Call),
    ActiveBlinds(ActiveBlinds),
    SelectedV2(Vec<Selection>),
    RoundResults(Vec<RoundResultUpdate>),
    TripWire(Box<[HitResult; 2]>),
    Hit(Box<HitResult>),
    ActorList(ReferenceList),
    RequestedIgnoreActors(ReferenceList),
    LifeNotification(Vec<health::Change>),
    RiftReplenishTimes(RiftUpdate),
    RiftStartTimer(RiftTimer<f64>),
    Revealed(RevealDelta),
    LastRevealSource(u32),
    Armor(ArmorUpdate),
    LocationPlay(Box<LocationPlay>),
    LocationStop(LocationStop),
    ResetForRespawn(ResetPose),
    Resurrect(Resurrection),
    DeclaredRpc(Box<reflection::MethodCall>),
}

impl Value {
    /// Number of elements and terminal values carried by this write. Sparse
    /// deltas count only the transmitted elements and their actual members.
    pub fn dimensions(&self) -> (u64, u64) {
        fn flat(n: usize, width: u64) -> (u64, u64) {
            (n as u64, n as u64 * width)
        }
        fn sparse<T>(entries: &[T], count: impl Fn(&T) -> u64) -> (u64, u64) {
            (entries.len() as u64, entries.iter().map(count).sum())
        }
        use Value as V;
        match self {
            V::SlotModifiers(SlotModifiers::Inline(_)) => (2, 4),
            V::SlotModifiers(_) | V::SpecificAllies(_) => (2, 2),
            V::ActorList(r) | V::RequestedIgnoreActors(r) => flat(r.writes().len(), 1),
            V::MultiContents(r) => flat(r.writes.len(), 1),
            V::Attachments(r) => flat(r.len(), 4),
            V::VoiceSwitches(r) => flat(r.len(), 2),
            V::PredictedForceModule(m) => flat(usize::from(m.is_some()), 7),
            V::ForceCleanup(r) => flat(r.len(), 2),
            V::Asset(_) | V::ResetForRespawn(_) => (1, 4),
            V::TrackedRewards(r) => sparse(&r.writes, |v| v.leaf_count() as u64),
            V::RiftReplenishTimes(RiftUpdate::Clear) => (0, 0),
            V::RiftStartTimer(_)
            | V::RiftReplenishTimes(_)
            | V::InputCapture(_)
            | V::TripWire(_) => (1, 2),
            V::EffectStop(r) => (
                1,
                4 + u64::from(r.stop_effect_type.is_some())
                    + u64::from(r.stop_movement_time.is_some()),
            ),
            V::MeleeImpact(r) => (1, 1 + u64::from(r.was_backstab.is_some())),
            V::AbilityTunings(r) => flat(r.len(), 6),
            V::HaloAction(v) | V::BombBeep(v) => (1, u64::from(v.is_some())),
            V::ZoomCode(_)
            | V::LastRevealSource(_)
            | V::Hit(_)
            | V::VoiceEvent(_)
            | V::VoicePriority { .. } => (1, 1),
            V::GameplayEffects { delta, .. } => {
                let deletes = delta.deleted_replication_ids.len() as u64;
                let writes = delta.changed_items.len() as u64;
                (deletes + writes, deletes + 15 * writes)
            }
            V::Health(r) => (1, u64::from(r.parameter_count)),
            V::Armor(r) => (1, r.parameters() as u64),
            V::LifeNotification(r) => flat(r.len(), 4),
            V::ActiveEffects(r) => sparse(r, |v| v.leaf_count().into()),
            V::ActiveBlinds(r) => sparse(&r.writes, |v| v.leaf_count().into()),
            V::SelectedV2(r) => sparse(r, |v| v.leaf_count() as u64),
            V::RoundResults(r) => sparse(r, |v| v.leaf_count() as u64),
            V::Revealed(r) => sparse(r.writes(), |v| v.leaf_count().into()),
            V::LocationPlay(r) => (1, r.values.handles().count() as u64),
            V::LocationStop(_) => (1, 5),
            V::Resurrect(r) => (1, r.parameter_count() as u64),
            V::DeclaredRpc(r) => (1, r.arguments.len() as u64),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("route not measured on this branch")]
    Unmeasured,
    #[error("group, handle, checksum or live member declaration mismatch")]
    Declaration,
    #[error("missing, split or malformed asset words")]
    Asset,
    #[error("unmeasured numeric code, width or raw field")]
    Code,
    #[error("invalid damage or health RPC framing")]
    Health,
    #[error(transparent)]
    Array(#[from] ArrayError),
    #[error(transparent)]
    ContinuousEffect(#[from] EffectError),
    #[error(transparent)]
    GameplayEffect(#[from] GameplayEffectError),
    #[error(transparent)]
    DeclaredRpc(reflection::Error),
    #[error(transparent)]
    Hit(crate::hit_result::Error),
    #[error(transparent)]
    Melee(#[from] MeleeError),
    #[error(transparent)]
    Input(#[from] InputError),
    #[error(transparent)]
    LifeChange(#[from] crate::life_changes::Error),
    #[error(transparent)]
    DamageAssists(#[from] crate::damage_assists::Error),
    #[error(transparent)]
    LifeNotification(#[from] crate::temporary_death::Error),
    #[error(transparent)]
    ResetPose(#[from] crate::reset_pose::Error),
    #[error(transparent)]
    Notification(#[from] NotificationError),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Observation {
    pub fields: Range<usize>,
    pub route: Route,
    pub value: Result<Value, Error>,
}

impl Observation {
    pub fn source<'a>(&self, packet: &'a [FieldRecord]) -> Option<&'a [FieldRecord]> {
        packet.get(self.fields.clone())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct RouteCounts {
    pub observed: u64,
    pub decoded: u64,
    pub unmeasured: u64,
    pub declaration_refusals: u64,
    pub wire_errors: u64,
    pub consumed_bits: u64,
    pub elements: u64,
    pub leaves: u64,
}

impl RouteCounts {
    pub fn observe(&mut self, fields: &[FieldRecord], value: &Result<Value, Error>) {
        self.observed += 1;
        match value {
            Err(Error::Unmeasured) => self.unmeasured += 1,
            Err(Error::Declaration) => self.declaration_refusals += 1,
            Err(_) => self.wire_errors += 1,
            Ok(v) => {
                self.decoded += 1;
                self.consumed_bits += match v {
                    Value::DeclaredRpc(c) => u64::from(c.parameter_bits),
                    Value::Health(c) => u64::from(c.parameter_bits),
                    _ => fields.iter().map(|f| u64::from(f.bit_count)).sum(),
                };
                let (n, k) = v.dimensions();
                self.elements += n;
                self.leaves += k;
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Counts {
    pub routes: Routes,
    counters: Box<[RouteCounts; Route::ALL.len()]>,
}

impl Default for Counts {
    fn default() -> Self {
        Self::new(Routes::NONE)
    }
}

impl Counts {
    pub fn new(routes: Routes) -> Self {
        Self {
            routes,
            counters: Box::new([RouteCounts::default(); Route::ALL.len()]),
        }
    }
    pub fn get(&self, route: Route) -> &RouteCounts {
        &self.counters[route as usize]
    }
    pub fn get_mut(&mut self, route: Route) -> &mut RouteCounts {
        &mut self.counters[route as usize]
    }
    pub fn iter(&self) -> impl ExactSizeIterator<Item = (Route, &RouteCounts)> {
        Route::all().zip(self.counters.iter())
    }
}
