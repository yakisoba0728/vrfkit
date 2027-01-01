#![forbid(unsafe_code)]

//! Opt-in flash and nearsight evidence from the main stream.
//!
//! Use [read] or `read_path` on native targets. To share a walk, union
//! [VisionEffectsObserver::WIRE_ROUTES] with the other projections' routes,
//! feed every event to [VisionEffectsObserver::observe], then call
//! [VisionEffectsObserver::finish] against that walk's summary.
//!
//! Positions are in world centimeters. Player references are replay-local
//! NetGUIDs. [VisionEffectsHistory] retains no account identity or filesystem
//! path. The accompanying engine summary can contain private metadata.
//!
//! ```
//! #![forbid(unsafe_code)]
//! # let bytes = vrf_testkit::Replay::new(vrf_testkit::Build::V1311).finish();
//! let decoded = vrf_game::vision_effects::read(&bytes)?;
//! let counts = decoded.value.summary();
//! let json = decoded.value.to_redacted_json();
//! # assert_eq!(counts.flash_casts, 0);
//! # assert!(json.is_ascii());
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! Lifecycle semantics follow [ValorantReplayParser](https://github.com/michel-giehl/ValorantReplayParser).
mod capture;
mod correlate;
mod json;
mod kinds;

pub use capture::VisionEffectsObserver;
pub use kinds::{FlashKind, NearsightKind};
use vrf_decode::{FRotator, FVector, Routes, hit_result};

/// The exact measured FHitResult. The original, reversed exit time is
/// `trace_fraction`. Normals are signed integer multiples of 1/32767.
/// Use `impact_point()` and `impact_normal()` to expand omitted overrides.
/// Manager and instance fields are validated as null and -1 respectively.
pub type BreachExitHit = hit_result::HitResult;

/// Decode one complete Breach ExitResults property, including its reference
/// tail. Reject truncation, nonzero padding and unmeasured layouts.
pub fn decode_breach_exit_hit(bytes: &[u8], bits: u32) -> Result<BreachExitHit, hit_result::Error> {
    hit_result::Kind::Exit.decode(bytes, bits)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error(transparent)]
    Blinds(#[from] crate::blinds::Error),
    #[error("missing vision wire routes or incomplete observations")]
    Incomplete,
    #[error("invalid vision projectile property or command")]
    Evidence,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Player {
    pub character_net_guid: u32,
    pub player_state_net_guid: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Moment {
    pub time_ms: u32,
    pub packet_id: u32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cast<K> {
    pub at: Moment,
    pub actor_net_guid: u32,
    pub kind: K,
    pub caster: Option<Player>,
    pub location: Option<FVector>,
    pub rotation: Option<FRotator>,
    pub velocity: Option<FVector>,
}
pub type FlashCast = Cast<FlashKind>;
pub type NearsightCast = Cast<NearsightKind>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathSampleSource {
    SpawnTransform,
    ReplicatedMovement,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PathSample<K> {
    pub at: Moment,
    pub actor_net_guid: u32,
    pub kind: K,
    /// Per cast. Sample zero always describes the spawn, even if no position was sent.
    pub sample_index: usize,
    pub source: PathSampleSource,
    pub location: Option<FVector>,
    pub rotation: Option<FRotator>,
    pub linear_velocity: Option<FVector>,
    pub angular_velocity: Option<FVector>,
    pub server_frame: Option<u32>,
}
pub type FlashPathSample = PathSample<FlashKind>;
pub type NearsightPathSample = PathSample<NearsightKind>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum FlashExplosionEvidence {
    StopProjectileRpc,
    SkyeFlashSource,
    VyseFlashSource,
    FlashWindupEnded,
    BlindObserved,
    ActorDestroyedFallback,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FlashExplosion {
    pub at: Moment,
    pub actor_net_guid: u32,
    pub kind: FlashKind,
    pub source_actor_net_guid: Option<u32>,
    pub location: Option<FVector>,
    pub evidence: FlashExplosionEvidence,
    pub max_flash_duration_seconds: Option<f64>,
    /// When available, the exit location takes precedence over projectile movement.
    pub breach_exit_hit: Option<BreachExitHit>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum FlashHitCorrelation {
    CausingProjectile,
    CausingFlashSource,
    CausingActorOuter,
    BlindConfigAndUniqueExplosion,
    Unresolved,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlashDurationSource {
    BlindManagerInitialDuration,
    EffectDataGameplayTag,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FlashHit {
    pub at: Moment,
    /// None when a player blind cannot be tied to a unique known flash.
    pub actor_net_guid: Option<u32>,
    pub kind: Option<FlashKind>,
    pub target: Player,
    pub duration_seconds: f32,
    pub blind_id: Option<u32>,
    pub effect_id: Option<i64>,
    pub blind_config_net_guid: Option<u32>,
    pub causing_actor_net_guid: Option<u32>,
    pub start_movement_time: Option<f32>,
    pub correlation: FlashHitCorrelation,
    pub duration_source: FlashDurationSource,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NearsightActivation {
    pub at: Moment,
    pub actor_net_guid: u32,
    pub kind: NearsightKind,
    /// Paranoia is active from release and has no separate source actor.
    pub source_actor_net_guid: Option<u32>,
    pub location: Option<FVector>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum NearsightHitCorrelation {
    EffectContextProjectile,
    EffectContextSource,
    EffectContextAbility,
    EffectContextOuter,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NearsightHit {
    pub at: Moment,
    pub actor_net_guid: u32,
    pub kind: NearsightKind,
    pub target: Player,
    /// Configured duration. If absent and duration_until_removed is false,
    /// the replay supplied no duration tag. The observed interval is independent.
    pub duration_seconds: Option<f32>,
    pub duration_until_removed: bool,
    pub effect_id: i64,
    pub effect_container_net_guid: Option<u32>,
    pub effect_context_net_guid: u32,
    pub start_movement_time: Option<f32>,
    pub correlation: NearsightHitCorrelation,
    pub ended_at: Option<Moment>,
    pub observed_duration_seconds: Option<f32>,
}

/// Each completed application, including reacquisition by the same target
/// during one Leer. The hit list contains only the first hit per cast/target.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NearsightEffectEnded {
    pub at: Moment,
    pub applied_at: Moment,
    pub actor_net_guid: u32,
    pub kind: NearsightKind,
    pub target: Player,
    pub effect_id: i64,
    pub start_movement_time: Option<f32>,
    pub stop_movement_time: Option<f32>,
    pub observed_duration_seconds: f32,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Flashes {
    pub casts: Vec<FlashCast>,
    pub path_samples: Vec<FlashPathSample>,
    pub explosions: Vec<FlashExplosion>,
    /// Includes unresolved player blinds such as Yoru decoys. Device blinds
    /// can establish a detonation but are never counted as player hits.
    pub hits: Vec<FlashHit>,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Nearsights {
    pub casts: Vec<NearsightCast>,
    pub path_samples: Vec<NearsightPathSample>,
    pub activations: Vec<NearsightActivation>,
    /// One per cast and target. See effect_ends for repeated applications.
    pub hits: Vec<NearsightHit>,
    pub effect_ends: Vec<NearsightEffectEnded>,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct VisionEffectsHistory {
    pub flashes: Flashes,
    pub nearsights: Nearsights,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct VisionEffectsSummary {
    pub flash_casts: usize,
    pub flash_path_samples: usize,
    pub flash_explosions: usize,
    pub breach_exit_hits: usize,
    pub flash_hits: usize,
    pub unresolved_flash_hits: usize,
    pub nearsight_casts: usize,
    pub nearsight_path_samples: usize,
    pub nearsight_activations: usize,
    pub nearsight_hits: usize,
    pub nearsight_effect_ends: usize,
}

impl VisionEffectsHistory {
    pub fn summary(&self) -> VisionEffectsSummary {
        let f = &self.flashes;
        let n = &self.nearsights;
        VisionEffectsSummary {
            flash_casts: f.casts.len(),
            flash_path_samples: f.path_samples.len(),
            flash_explosions: f.explosions.len(),
            breach_exit_hits: f
                .explosions
                .iter()
                .filter(|e| e.breach_exit_hit.is_some())
                .count(),
            flash_hits: f.hits.len(),
            unresolved_flash_hits: f.hits.iter().filter(|h| h.actor_net_guid.is_none()).count(),
            nearsight_casts: n.casts.len(),
            nearsight_path_samples: n.path_samples.len(),
            nearsight_activations: n.activations.len(),
            nearsight_hits: n.hits.len(),
            nearsight_effect_ends: n.effect_ends.len(),
        }
    }
}

/// Short name consistent with other gameplay projections.
pub type Builder = VisionEffectsObserver;
/// Output of the vision projection.
pub type History = VisionEffectsHistory;
history!(Routes::only(Builder::WIRE_ROUTES));
