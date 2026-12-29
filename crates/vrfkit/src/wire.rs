//! Opt-in, declaration-checked values alongside the reader's raw field rows.
//!
//! Select routes with [`crate::ReadOptions::with_wire_routes`] or request
//! every route with [`crate::ReadOptions::with_wire_values`]. For each observation,
//! `observation.source(batch.fields)` is the complete source in that
//! callback. Indices start over with each packet. Main-stream observations
//! and each checkpoint have independent counters and NetGUID namespaces.
//! For complete declared calls on methods that already expose individual
//! argument routes, use [`Routes::grouped_rpcs`].
//! No inferred item names, asset catalogue or audio playback are involved.

pub mod aliases;
mod declarations;
/// Additional direct and nested codes available on demand.
pub mod enums;
pub mod reflection;
#[cfg(test)]
mod tests;

use std::ops::Range;

use vrf_bitio::BitReader;
use vrf_schema::NetGuidCache;

use crate::FieldRecord;
pub use declarations::armor::ArmorUpdate;
pub use declarations::gameplay::GameplayEffectSource;
pub(crate) use declarations::gameplay::{
    ABILITIES_AND_BUFFS_COMPONENT, CHAINED_CNC_H1_FIELD_NAME, UNPARSED_REP_LAYOUT_TAIL_FIELD_NAME,
};
pub use declarations::health;
pub use declarations::location::{FiringParameters, LocationPlay};
use declarations::notifications::{self, BEEP_RPC, HALO_RPC};
pub use declarations::spawns::Resurrection;
pub(crate) use declarations::{INPUT_RPC, MELEE_RPC, STOP_RPC, input_rows};
use declarations::{Plan, armor, asset, gameplay, hits, location, parameter, property, rift};
#[cfg(test)]
pub(crate) use declarations::{location::tests::example_location, spawns::tests::example_spawn};
pub use vrf_decode::reset_pose::ResetPose;

use vrf_decode::continuous_effects::SnapshotScope;
pub use vrf_decode::continuous_effects::{
    ActiveBlinds, ActiveEffect, BlindWrite, EffectId, EffectSocket, EffectSource, EffectStop,
    Error as EffectError, LocationPlay as LocationValues, LocationStop, Tagged,
};
pub use vrf_decode::gameplay_effects::{
    ActiveGameplayEffect, Delta as GameplayEffectDelta, EffectContext,
    Error as GameplayEffectError, ModifiedAttribute,
};
pub use vrf_decode::input_event::{Error as InputError, InputCapture, InputEvent};
pub use vrf_decode::melee::{Error as MeleeError, HitResult, MeleeImpact};
pub use vrf_decode::notifications::Error as NotificationError;
pub use vrf_decode::replicated::{
    AbilityTuningValues, AssetId, Error as ArrayError, ForceHandle, MultiContents,
    PredictedForceModule, ReferenceList, RevealDelta, RevealDuration, RevealWrite, RewardWrite,
    RiftTimer, RiftUpdate, Selection, SelectionAttachment, SlotModifier, SlotModifiers,
    TrackedRewards, VoiceSwitch,
};
pub use vrf_decode::structs::{EliminatedTeam, RoundResultUpdate};
pub use vrf_decode::{FTextArgument, FTextArgumentValue, FTextName, FTextNumberFormat, FTextTree};

fn generated_name(rendered: &str, prefix: &str) -> bool {
    rendered
        .strip_prefix(prefix)
        .is_some_and(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
}

macro_rules! routes {
    ($($legacy:ident,)+ ; $($variant:ident,)+) => {
        /// One observed wire identity, with independent zero-inclusive counts.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        #[non_exhaustive]
        pub enum Route { $($legacy,)+ $($variant,)+ }

        impl Route {
            /// The original 31 routes, retained for callers using the fixed array.
            /// See [`Self::SUPPORTED`] for the complete slice in counter order.
            #[deprecated(note = "use Route::all() or Route::SUPPORTED to include new routes")]
            pub const ALL: [Self; 31] = [$(Self::$legacy,)+];

            /// Every supported route, in [`Counts::iter`] order.
            pub const SUPPORTED: &'static [Self] = &[$(Self::$legacy,)+ $(Self::$variant,)+];

            /// Iterate all supported routes without depending on their count.
            pub fn all() -> impl ExactSizeIterator<Item = Self> + DoubleEndedIterator {
                Self::SUPPORTED.iter().copied()
            }
        }

        const _: () = assert!(Route::SUPPORTED.len() <= u64::BITS as usize);
    };
}

routes! {
    SlotModifiers,
    MultiContents,
    AttachmentDataAssetIds,
    TeamSwitches,
    AllSwitches,
    SpecificAllies,
    PredictedForceModules,
    ForceCleanup,
    Skin,
    SkinLevel,
    Charm,
    CharmLevel,
    Chroma,
    TrackedRewards,
    InputCapture,
    EffectStop,
    MeleeImpact,
    ActiveEffects,
    AbilityTunings,
    HaloAction,
    BombBeep,
    ZoomTransition,
    ZoomCooldown,
    VoiceEvent,
    VoicePriority,
    GameplayEffects,
    DamageBase,
    DamagePoint,
    Heal,
    OverhealDecay,
    SectionLifeChange,
    ;
    ActiveBlinds,
    SelectedV2,
    RoundResults,
    TripWire,
    EntranceResults,
    ExitResults,
    ActorList,
    RequestedIgnoreActors,
    TemporaryDeathBase,
    TemporaryDeathPoint,
    DownedBase,
    DownedPoint,
    RiftReplenishTimes,
    RiftStartTimer,
    DebuffRevealedCharacters,
    DebuffRevealedActors,
    LastRevealSource,
    ArmorClearOwner,
    ArmorSetOwner,
    ArmorSetLife,
    LocationPlay,
    LocationStop,
    ResetForRespawn,
    Resurrect,
    DeclaredRpc,
}

impl Route {
    const fn is_life_notification(self) -> bool {
        matches!(
            self,
            Self::TemporaryDeathBase
                | Self::TemporaryDeathPoint
                | Self::DownedBase
                | Self::DownedPoint
        )
    }
}

/// Set of selected wire identities. Selection only affects companion values.
/// The default set is empty. Raw fields and source indices are unchanged.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Routes {
    selected: u64,
    grouped: bool,
}

impl Routes {
    pub const NONE: Self = Self {
        selected: 0,
        grouped: false,
    };
    /// Includes every route in [`Route::SUPPORTED`].
    pub const ALL: Self = Self::only(Route::SUPPORTED);

    /// Build a set from the named identities, ignoring repetitions.
    #[must_use]
    pub const fn only(routes: &[Route]) -> Self {
        let mut bits = 0;
        let mut i = 0;
        while i < routes.len() {
            bits |= 1 << routes[i] as usize;
            i += 1;
        }
        Self {
            selected: bits,
            grouped: false,
        }
    }

    /// Select [`Route::DeclaredRpc`] with complete calls for voice, life
    /// notifications and force cleanup, including their array arguments.
    /// Ordinary selections retain the original individual routes for these
    /// arguments. A call with no such argument is available in both modes.
    ///
    /// Assign this to [`crate::ReadOptions::wire_routes`]. When combining
    /// selections, a requested individual route takes priority on its own
    /// calls. No two observations can claim the same field.
    #[must_use]
    pub const fn grouped_rpcs() -> Self {
        Self {
            grouped: true,
            ..Self::only(&[Route::DeclaredRpc])
        }
    }

    /// Whether the selection also requests complete calls for methods
    /// with individually routed arguments. This consumes no route bit.
    #[must_use]
    pub const fn groups_rpc_arguments(self) -> bool {
        self.grouped
    }

    #[must_use]
    pub const fn contains(self, route: Route) -> bool {
        self.selected & (1 << route as usize) != 0
    }

    /// Combine selections, retaining each identity once.
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self {
            selected: self.selected | other.selected,
            grouped: self.grouped || other.grouped,
        }
    }

    #[must_use]
    pub const fn len(self) -> usize {
        self.selected.count_ones() as usize
    }

    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.selected == 0
    }

    /// Selected routes in the same order as [`Route::all`].
    pub fn iter(self) -> impl Iterator<Item = Route> {
        Route::all().filter(move |&route| self.contains(route))
    }
}

impl std::fmt::Debug for Routes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.grouped {
            f.write_str("grouped_rpcs ")?;
        }
        f.debug_set().entries(self.iter()).finish()
    }
}

/// A replicated tuning resolved in the same stream as its owning component.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct AbilityTuning {
    /// Exact spelling of the declared gameplay tag.
    pub tag_name: String,
    /// All six transmitted members, including the original tag index.
    pub values: AbilityTuningValues,
    /// The referenced class's outer package. Only a zero reference has no package.
    pub class_package: Option<std::sync::Arc<str>>,
}

/// Which function the source called. Neither implies playback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum VoiceRequest {
    ToTeam,
    ToAll,
}

/// The Wwise event reference in a request. The name and outer package
/// are resolved in the same registry as the component in the source row.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct VoiceEvent {
    pub request: VoiceRequest,
    pub net_guid: u32,
    pub name: std::sync::Arc<str>,
    pub package: std::sync::Arc<str>,
}

/// A value copied only when the entire observation is supported.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Value {
    /// A measured ClassNetCache method at its original call boundary.
    /// One argument can have several earlier, derived child rows.
    DeclaredRpc(Box<reflection::MethodCall>),
    SlotModifiers(SlotModifiers),
    MultiContents(MultiContents),
    /// The transition context's stored slots, even when the active context is null.
    ActorList(ReferenceList),
    /// A projectile's ordered ignore list. Includes repetitions and unresolved IDs.
    RequestedIgnoreActors(ReferenceList),
    /// The array update, including explicit clears. A preceding timer
    /// call can describe the same event at higher precision.
    RiftReplenishTimes(RiftUpdate),
    /// Both arguments of one complete MultiCastStartTimer call.
    RiftStartTimer(RiftTimer<f64>),
    /// A team reveal list. Changes in list membership require applying the
    /// whole delta, including any truncation or movement between slots.
    Revealed(RevealDelta),
    /// A component's source actor or an explicit zero. This property can
    /// follow the new list in the same packet.
    LastRevealSource(u32),
    Attachments(Vec<AssetId>),
    /// One explicit empty pair or two group/state pairs, in wire order.
    VoiceSwitches(Vec<VoiceSwitch>),
    /// Two distinct actor references from the team voice request.
    SpecificAllies([u32; 2]),
    /// `None` is an explicitly empty array.
    PredictedForceModule(Option<PredictedForceModule>),
    ForceCleanup(Vec<ForceHandle>),
    /// Four adjacent, same-block words. [`Observation::route`] identifies
    /// the asset property to which the words belong.
    Asset(AssetId),
    /// A sparse delta. Each Rewards word retains its four original bytes.
    TrackedRewards(TrackedRewards),
    /// One main-stream controller RPC. The two parameter rows are the
    /// PlayerID and InputEventData of that call, in wire order.
    InputCapture(InputCapture),
    /// One main-stream EffectManager stop. The parameter rows carry the
    /// manager (object NetGUID) and the target (actor NetGUID).
    EffectStop(EffectStop),
    /// A complete replay-controller play, including non-firing effects.
    LocationPlay(Box<LocationPlay>),
    /// A stop on the controller's ReplayEffect component.
    LocationStop(LocationStop),
    /// One melee hit result and the optional backstab parameter. The
    /// source actor is the weapon. The hit actor may be null.
    MeleeImpact(Box<MeleeImpact>),
    /// Both marker results from one call, in parameter order. Mirrored
    /// actors can send the same two markers in reverse order.
    TripWire(Box<[HitResult; 2]>),
    /// A Breach entrance or exit property. The route identifies the trace
    /// direction. These properties alone cannot establish a damage result.
    Hit(Box<HitResult>),
    /// One complete damage, heal, decay or section call. The source
    /// range includes the original parameters and any expanded children.
    Health(health::Call),
    /// One call on an attached armor section. Kept independent of the
    /// player's damage, healing and section broadcasts.
    Armor(ArmorUpdate),
    /// Complete yaw-only reset pose. Body ownership is a separate gameplay join.
    ResetForRespawn(ResetPose),
    /// The two player states and any transmitted per-round kill counters.
    Resurrect(Resurrection),
    /// One present LifeChangeEvents array from a temporary-death or downed
    /// notification. An accompanying damage call can repeat these changes.
    LifeNotification(Vec<health::Change>),
    /// One entire ServerActiveEffects array, including empty arrays and
    /// sparse checkpoint observations. The source range covers the parent.
    ActiveEffects(Vec<ActiveEffect>),
    /// Sparse BlindManager update with the complete 15-slot declaration,
    /// owner, named configs and measured framing. Flattened children alone
    /// do not establish this profile. A refusal preserves the parent row.
    ActiveBlinds(ActiveBlinds),
    /// The complete selection table, in zero-based wire order.
    SelectedV2(Vec<Selection>),
    /// Complete round entries, including each optional eliminated-team list.
    RoundResults(Vec<RoundResultUpdate>),
    /// One ActiveGameplayEffects delta on the source component. Each
    /// replication ID belongs to that component, including on deletions.
    GameplayEffects {
        source: GameplayEffectSource,
        delta: Box<GameplayEffectDelta>,
    },
    /// A complete ReplicatedAbilityTunings array in wire order.
    AbilityTunings(Vec<AbilityTuning>),
    /// One UpdateHalosEvent. The action code is absent on an empty call.
    HaloAction(Option<u8>),
    /// One MulticastBeep. The tick state is absent on an empty call.
    BombBeep(Option<u8>),
    /// Two-bit code. The observation's route distinguishes TransitionState
    /// from CooldownOption. The source row identifies the component.
    ZoomCode(u8),
    /// An individual Event parameter with a registered Wwise event.
    VoiceEvent(VoiceEvent),
    /// An individual Priority parameter. No priority names are inferred.
    VoicePriority {
        request: VoiceRequest,
        code: u8,
    },
}

impl Value {
    fn dimensions(&self) -> (u64, u64) {
        let (elements, width) = match self {
            Self::DeclaredRpc(call) => (1, call.arguments.len()),
            Self::SlotModifiers(SlotModifiers::Components(_)) | Self::SpecificAllies(_) => (2, 1),
            Self::SlotModifiers(SlotModifiers::Inline(_)) => (2, 2),
            Self::MultiContents(items) => (items.writes.len(), 1),
            Self::ActorList(list) | Self::RequestedIgnoreActors(list) => (list.writes().len(), 1),
            Self::Attachments(ids) => (ids.len(), 4),
            Self::VoiceSwitches(switches) => (switches.len(), 2),
            Self::PredictedForceModule(module) => (usize::from(module.is_some()), 7),
            Self::ForceCleanup(handles) => (handles.len(), 2),
            Self::Asset(_) | Self::ResetForRespawn(_) => (1, 4),
            Self::Resurrect(r) => (1, r.parameter_count()),
            Self::RiftReplenishTimes(RiftUpdate::Clear) => (0, 0),
            Self::RiftReplenishTimes(_)
            | Self::RiftStartTimer(_)
            | Self::InputCapture(_)
            | Self::TripWire(_) => (1, 2),
            Self::Revealed(list) => {
                let leaves = list
                    .writes()
                    .iter()
                    .map(|w| u64::from(w.leaf_count()))
                    .sum();
                return (list.writes().len() as u64, leaves);
            }
            Self::LastRevealSource(_) | Self::Hit(_) => (1, 1),
            Self::Health(call) => (1, usize::from(call.parameter_count)),
            Self::Armor(call) => (1, call.parameters()),
            Self::LifeNotification(changes) => (changes.len(), 4),
            Self::MeleeImpact(call) => (1, 1 + usize::from(call.was_backstab.is_some())),
            Self::LocationPlay(call) => (1, call.values.handles().count()),
            Self::LocationStop(_) => (1, 5),
            Self::EffectStop(stop) => (
                1,
                4 + usize::from(stop.stop_effect_type.is_some())
                    + usize::from(stop.stop_movement_time.is_some()),
            ),
            Self::HaloAction(code) | Self::BombBeep(code) => (1, usize::from(code.is_some())),
            Self::ZoomCode(_) | Self::VoiceEvent(_) | Self::VoicePriority { .. } => (1, 1),
            Self::AbilityTunings(items) => (items.len(), 6),
            Self::GameplayEffects { delta, .. } => {
                // Deletions carry an ID. Changes carry fifteen direct
                // members, including their two nested array windows.
                let deleted = delta.deleted_replication_ids.len() as u64;
                let changed = delta.changed_items.len() as u64;
                return (deleted + changed, deleted + 15 * changed);
            }
            Self::ActiveEffects(items) => {
                let leaves = items.iter().map(|i| u64::from(i.leaf_count())).sum();
                return (items.len() as u64, leaves);
            }
            Self::SelectedV2(rows) => {
                return (
                    rows.len() as u64,
                    rows.iter().map(|entry| entry.leaf_count() as u64).sum(),
                );
            }
            Self::RoundResults(rows) => {
                return (
                    rows.len() as u64,
                    rows.iter().map(|entry| entry.leaf_count() as u64).sum(),
                );
            }
            Self::ActiveBlinds(delta) => {
                let leaves = delta.writes.iter().map(|w| u64::from(w.leaf_count())).sum();
                return (delta.writes.len() as u64, leaves);
            }
            Self::TrackedRewards(delta) => {
                let leaves = delta.writes.iter().map(|w| w.leaf_count() as u64).sum();
                return (delta.writes.len() as u64, leaves);
            }
        };
        (elements as u64, (elements * width) as u64)
    }
}

/// The original fields remain available for every refusal.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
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
    #[error(transparent)]
    Array(#[from] ArrayError),
    #[error(transparent)]
    Input(#[from] InputError),
    #[error(transparent)]
    ContinuousEffect(#[from] EffectError),
    #[error(transparent)]
    GameplayEffect(#[from] GameplayEffectError),
    #[error(transparent)]
    Melee(#[from] MeleeError),
    #[error(transparent)]
    Hit(vrf_decode::hit_result::Error),
    #[error("invalid damage or health RPC framing")]
    Health,
    #[error(transparent)]
    DeclaredRpc(reflection::Error),
    #[error(transparent)]
    LifeChange(#[from] vrf_decode::life_changes::Error),
    #[error(transparent)]
    LifeNotification(#[from] vrf_decode::temporary_death::Error),
    #[error(transparent)]
    ResetPose(#[from] vrf_decode::reset_pose::Error),
    #[error(transparent)]
    DamageAssists(#[from] vrf_decode::damage_assists::Error),
    #[error(transparent)]
    Notification(#[from] NotificationError),
}

/// A packet-local range and its exact decode or refusal.
#[derive(Debug, Clone, PartialEq)]
pub struct Observation {
    /// Half-open range in [`crate::ReplayRecords::fields`].
    pub fields: Range<usize>,
    pub route: Route,
    pub value: Result<Value, Error>,
}

impl Observation {
    /// Borrow the source from the original packet's field slice. The range
    /// is local to that packet and cannot identify a different batch.
    #[must_use]
    pub fn source<'a>(&self, fields: &'a [FieldRecord]) -> Option<&'a [FieldRecord]> {
        fields.get(self.fields.clone())
    }
}

/// One route's totals. `observed` equals `decoded` plus the three refusal
/// counters. Counts of bits, elements and leaves cover successful values.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct RouteCounts {
    pub observed: u64,
    pub decoded: u64,
    pub unmeasured: u64,
    pub declaration_refusals: u64,
    pub wire_errors: u64,
    pub consumed_bits: u64,
    /// Explicit writes, including one per four-word asset or complete call.
    pub elements: u64,
    /// Individual member windows, including optional arguments when present.
    pub leaves: u64,
}

impl RouteCounts {
    pub(crate) fn observe(&mut self, source: &[FieldRecord], value: &Result<Value, Error>) {
        self.observed += 1;
        match value {
            Ok(v) => {
                self.decoded += 1;
                self.consumed_bits += match v {
                    // Section child rows repeat bits of the original list.
                    Value::Health(call) => u64::from(call.parameter_bits),
                    Value::DeclaredRpc(call) => u64::from(call.parameter_bits),
                    _ => source
                        .iter()
                        .map(|row| u64::from(row.bit_count))
                        .sum::<u64>(),
                };
                let (elements, leaves) = v.dimensions();
                self.elements += elements;
                self.leaves += leaves;
            }
            Err(Error::Unmeasured) => self.unmeasured += 1,
            Err(Error::Declaration) => self.declaration_refusals += 1,
            Err(
                Error::Array(_)
                | Error::Input(_)
                | Error::ContinuousEffect(_)
                | Error::GameplayEffect(_)
                | Error::Health
                | Error::DeclaredRpc(_)
                | Error::LifeChange(_)
                | Error::LifeNotification(_)
                | Error::ResetPose(_)
                | Error::DamageAssists(_)
                | Error::Melee(_)
                | Error::Hit(_)
                | Error::Notification(_)
                | Error::Code
                | Error::Asset,
            ) => self.wire_errors += 1,
        }
    }
}

/// All route counters in one stream or checkpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Counts {
    /// Distinguishes unselected routes from selected routes with no observations.
    pub routes: Routes,
    totals: Box<[RouteCounts; Route::SUPPORTED.len()]>,
}

impl Default for Counts {
    fn default() -> Self {
        Self {
            routes: Routes::NONE,
            totals: Box::new([RouteCounts::default(); Route::SUPPORTED.len()]),
        }
    }
}

impl Counts {
    #[must_use]
    pub fn get(&self, route: Route) -> &RouteCounts {
        &self.totals[route as usize]
    }

    pub(crate) fn get_mut(&mut self, route: Route) -> &mut RouteCounts {
        &mut self.totals[route as usize]
    }

    /// Fixed order, including zeroes for every unselected route.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = (Route, &RouteCounts)> {
        Route::all().map(|route| (route, self.get(route)))
    }
}

/// Only these functions consume a complete call. All other RPC routes
/// retain individual arguments as they arrive, with disjoint function names.
pub(crate) enum Call<'a> {
    Declared(BitReader<'a>),
    Actor {
        route: Route,
        payload: BitReader<'a>,
        actor_class: Option<std::sync::Arc<str>>,
    },
    GameplayEffects,
    Input(BitReader<'a>),
    Stop(BitReader<'a>),
    Melee(BitReader<'a>),
    TripWire(BitReader<'a>),
    Rift(BitReader<'a>),
    Armor(&'static armor::Spec, BitReader<'a>),
    Notification(&'static notifications::Spec, BitReader<'a>),
}

/// One instance per enabled pass. Retain the vector across packet callbacks
/// but never let an asset straddle a content block, a packet or a checkpoint.
#[derive(Debug)]
pub(crate) struct Capture {
    plan: Option<Plan>,
    scope: SnapshotScope,
    start: usize,
    pub rows: Vec<Observation>,
    pub counts: Counts,
}

impl Capture {
    pub fn new(branch: &str, routes: Routes) -> Self {
        Self {
            plan: Plan::new(branch),
            scope: SnapshotScope::Main,
            start: 0,
            rows: Vec::new(),
            counts: Counts {
                routes,
                ..Counts::default()
            },
        }
    }

    pub fn capture_call<'a>(
        &self,
        group: &str,
        handle: u32,
        name: Option<&str>,
        payload: &BitReader<'a>,
    ) -> Option<Call<'a>> {
        let routes = self.counts.routes;
        if let Some(spec) = armor::spec(group, handle) {
            return routes
                .contains(spec.route)
                .then(|| Call::Armor(spec, payload.clone()));
        }
        let name = name.unwrap_or_default();
        if let Some(route) = location::identify(group, handle)
            .or_else(|| declarations::spawns::identify(self.plan.as_ref(), group, handle, name))
            .or_else(|| health::identify(name))
            .or_else(|| self.plan?.health.reserved(group, handle))
        {
            return routes.contains(route).then(|| Call::Actor {
                route,
                payload: payload.clone(),
                actor_class: None,
            });
        }
        match name {
            gameplay::ACTIVE_GAMEPLAY_EFFECTS if routes.contains(Route::GameplayEffects) => {
                Some(Call::GameplayEffects)
            }
            INPUT_RPC if routes.contains(Route::InputCapture) => Some(Call::Input(payload.clone())),
            STOP_RPC if routes.contains(Route::EffectStop) => Some(Call::Stop(payload.clone())),
            MELEE_RPC if routes.contains(Route::MeleeImpact) => Some(Call::Melee(payload.clone())),
            hits::TRIP_RPC if routes.contains(Route::TripWire) => {
                Some(Call::TripWire(payload.clone()))
            }
            rift::RPC if routes.contains(Route::RiftStartTimer) => {
                Some(Call::Rift(payload.clone()))
            }
            BEEP_RPC if routes.contains(Route::BombBeep) => {
                Some(Call::Notification(&notifications::BEEP, payload.clone()))
            }
            HALO_RPC if routes.contains(Route::HaloAction) => {
                Some(Call::Notification(&notifications::HALO, payload.clone()))
            }
            _ if routes.contains(Route::DeclaredRpc)
                && self.scope == SnapshotScope::Main
                && self.plan?.reflection.selects_method(group, handle, name) =>
            {
                Some(Call::Declared(payload.clone()))
            }
            _ => None,
        }
    }

    pub fn set_checkpoint(&mut self) {
        self.scope = SnapshotScope::Checkpoint;
    }

    pub fn clear_packet(&mut self) {
        self.scope = SnapshotScope::Main;
        self.start = 0;
        self.rows.clear();
    }

    fn record(&mut self, source: &[FieldRecord], route: Route, value: Result<Value, Error>) {
        debug_assert!(self.counts.routes.contains(route));
        self.counts.get_mut(route).observe(source, &value);
        let fields = self.start..self.start + source.len();
        self.start = fields.end;
        self.rows.push(Observation {
            fields,
            route,
            value,
        });
    }

    /// Close the preceding block while its schema is still live.
    pub fn block(&mut self, cache: &NetGuidCache, fields: &[FieldRecord]) {
        while let Some(row) = fields.get(self.start) {
            if let Some(route) = property(row) {
                if !self.counts.routes.contains(route) {
                    self.start += 1;
                    continue;
                }
                let value = self
                    .plan
                    .ok_or(Error::Unmeasured)
                    .and_then(|plan| plan.property(cache, route, row, self.scope));
                self.record(std::slice::from_ref(row), route, value);
            } else if let Some((spec, source)) = asset(&fields[self.start..]) {
                if !self.counts.routes.contains(spec.route) {
                    self.start += source.len();
                    continue;
                }
                let value = self
                    .plan
                    .ok_or(Error::Unmeasured)
                    .and_then(|plan| plan.asset(cache, spec, source));
                self.record(source, spec.route, value);
            } else {
                self.start += 1;
            }
        }
    }

    /// Observe the complete parent or the one body just emitted by the
    /// sink, while the original framing and channel identity are available.
    pub fn gameplay_effect(
        &mut self,
        cache: &NetGuidCache,
        fields: &[FieldRecord],
        source: GameplayEffectSource,
        envelope: Option<BitReader<'_>>,
        trap_class: Option<&str>,
    ) {
        let Some((row, earlier)) = fields.split_last() else {
            return;
        };
        self.block(cache, earlier);
        let value = self.plan.ok_or(Error::Unmeasured).and_then(|plan| {
            plan.gameplay
                .decode(cache, self.scope, row, source, envelope, trap_class)
        });
        self.record(std::slice::from_ref(row), Route::GameplayEffects, value);
    }

    /// Finalize the entire call at its own boundary. Pairing adjacent rows
    /// without the original RPC would let two incomplete calls form a pair.
    pub fn call(
        &mut self,
        cache: &NetGuidCache,
        fields: &[FieldRecord],
        start: usize,
        parameters: Option<&str>,
        call: Call<'_>,
    ) {
        let (earlier, rows) = fields.split_at(start);
        // A changed call may introduce a parameter already handled by an
        // individual route. Never claim its source rows a second time.
        if matches!(call, Call::Declared(_))
            && (self.start > start
                || (!self.counts.routes.groups_rpc_arguments()
                    && rows.iter().any(|row| parameter(row).is_some())))
        {
            return;
        }
        self.block(cache, earlier);
        let plan = self
            .plan
            .filter(|_| self.scope == SnapshotScope::Main)
            .ok_or(Error::Unmeasured);
        let (route, value) = match call {
            Call::Declared(bits) => (
                Route::DeclaredRpc,
                plan.and_then(|p| {
                    p.reflection
                        .call_window(
                            crate::PacketSchema(cache),
                            self.scope,
                            rows,
                            parameters,
                            bits,
                        )
                        .map(|call| Value::DeclaredRpc(Box::new(call)))
                        .map_err(|e| match e {
                            reflection::Error::Scope | reflection::Error::Declaration => {
                                Error::Declaration
                            }
                            _ => Error::DeclaredRpc(e),
                        })
                }),
            ),
            Call::Actor {
                route,
                payload,
                actor_class,
            } => (
                route,
                plan.and_then(|p| {
                    let class = actor_class.as_deref();
                    match route {
                        Route::LocationPlay | Route::LocationStop => {
                            p.location(route, cache, rows, parameters, payload, class)
                        }
                        Route::ResetForRespawn | Route::Resurrect => p
                            .spawns
                            .decode(route, cache, rows, parameters, payload, class),
                        _ => p
                            .health
                            .decode(route, cache, rows, parameters, payload, class),
                    }
                }),
            ),
            Call::GameplayEffects => {
                let Some(row) = rows
                    .last()
                    .filter(|r| r.group_path.as_ref() == gameplay::CNC)
                else {
                    return;
                };
                if row.field_name.as_deref() == Some(gameplay::ACTIVE_GAMEPLAY_EFFECTS) {
                    return self.gameplay_effect(
                        cache,
                        fields,
                        GameplayEffectSource::Named,
                        None,
                        None,
                    );
                }
                // The legacy parameter walk can consume a malformed body
                // completely. Its fragments cannot replace the original.
                (Route::GameplayEffects, Err(Error::Declaration))
            }
            Call::Notification(spec, bits) => (
                spec.route,
                plan.and_then(|p| spec.decode(p, cache, rows, parameters, bits)),
            ),
            Call::Input(bits) => (
                Route::InputCapture,
                plan.and_then(|p| p.input(cache, rows, parameters, bits)),
            ),
            Call::Melee(bits) => (
                Route::MeleeImpact,
                plan.and_then(|p| p.melee(cache, rows, parameters, bits)),
            ),
            Call::TripWire(bits) => (
                Route::TripWire,
                plan.and_then(|p| p.hits.trip_wire(cache, rows, parameters, bits)),
            ),
            Call::Armor(spec, bits) => (
                spec.route,
                plan.and_then(|p| spec.decode(p, cache, rows, parameters, bits)),
            ),
            Call::Rift(bits) => (
                Route::RiftStartTimer,
                plan.and_then(|p| p.rift_timer(cache, rows, parameters, bits)),
            ),
            Call::Stop(bits) => (
                Route::EffectStop,
                plan.and_then(|p| p.stop(cache, rows, parameters, bits)),
            ),
        };
        self.record(rows, route, value);
    }

    /// The exported row carries the function handle. Check the parameter's
    /// own handle and its exact group here before that context is lost.
    pub fn rpc(&mut self, cache: &NetGuidCache, fields: &[FieldRecord], group: &str, handle: u32) {
        let Some((row, earlier)) = fields.split_last() else {
            return;
        };
        let Some(route) = parameter(row).filter(|&route| self.counts.routes.contains(route)) else {
            return;
        };
        self.block(cache, earlier);
        let value = self
            .plan
            .filter(|_| {
                self.scope == SnapshotScope::Main
                    || !(route.is_life_notification()
                        || matches!(route, Route::VoiceEvent | Route::VoicePriority))
            })
            .ok_or(Error::Unmeasured)
            .and_then(|plan| plan.rpc(cache, route, row, group, handle));
        self.record(std::slice::from_ref(row), route, value);
    }
}
