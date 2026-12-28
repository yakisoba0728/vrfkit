//! Optional, evidence-backed projections of existing reader observations.
//!
//! Call [`native_event`] or [`round_phase_event`] from a [`crate::ReplayReader`]
//! callback. The reader never calls these helpers itself, so a consumer that
//! does not request gameplay interpretation pays no projection cost. Raw rows
//! and Event chunks stay untouched and available even when projection fails.
//!
//! Use [`read_path`] or [`MatchBuilder`] to collect a main-stream roster,
//! round table, Spike events and custody, reward lives and a corroborated death ledger. For
//! earlier packet boundaries, [`MainIdentityTimeline`] keeps its own actor
//! lifecycle evidence. [`InputTimeline`] associates controller inputs with
//! preceding field writes. [`connections`] tracks independently owned AFK and
//! status votes. [`economy`] collects credit histories and purchases.
//! [`scores`] compares each score and combat counter write with earlier hits.
//! [`ultimates`] separates point balances, native uses and active flags.
//! [`effects`] follows explicit gameplay-effect updates and
//! deletions. [`health`] traces section updates and their independent sources.
//! [`abilities`] follows sparse cast statistics and checks reported target
//! increments against independently bound heals. [`classes`] maps exact
//! class paths to catalog labels. [`arenas`] checks Sequoia cover attachments.
//! [`weapons`] follows Deadeye's ability weapon bindings. [`blinds`]
//! tracks overlapping blind effects across slot changes and checkpoints.
//! [`firing`] checks shot references and every projectile direction.
//! [`lives`] binds complete respawns and resurrections to their prior bodies.
//! [`targets`] links target IDs to actor lifetimes and checkpoints. Observations remain
//! provisional until the read ends successfully. File order need not be
//! timestamp order. Histories that join by time reject a summary with a
//! non-finite frame time. The low-level reader retains the original rows.

// Preserve the first callback error through completion.
macro_rules! checked_observation {
    ($builder:ident, $operation:expr) => {{
        let result = $builder.error.map_or_else(|| $operation, Err);
        $builder.error = result.err();
        result
    }};
}

// Main-only histories accept metadata exactly once, before any other event.
macro_rules! main_observation {
    ($builder:ident, $event:expr, $slot:expr, |$branch:ident| $setup:block $(, $native:ident)?) => {
        checked_observation!($builder, match (&$slot, $event) {
            (None, ReplayEvent::Metadata(metadata)) => {
                let $branch = &metadata.header.replay_version.branch;
                $setup
                $slot = Some($branch.clone());
                Ok(())
            }
            (Some(_), ReplayEvent::Records(batch)) => $builder.records(*batch),
            (Some(_), ReplayEvent::ContainerEvent(_chunk)) => {
                $($builder.$native(_chunk)?;)?
                Ok(())
            }
            (Some(_), ReplayEvent::Checkpoint(_)) => Ok(()),
            _ => Err(Error::Incomplete),
        })
    };
}

// Binary searches require one final registry entry per GUID, in increasing order.
fn ordered_registry(entries: &[crate::NetGuidRecord]) -> bool {
    entries.is_sorted_by(|a, b| a.net_guid < b.net_guid)
}

fn check_clock<E>(first: Option<E>, non_finite_times: u64, clock_error: E) -> Result<(), E> {
    match first {
        Some(error) => Err(error),
        None if non_finite_times != 0 => Err(clock_error),
        None => Ok(()),
    }
}

pub mod abilities;
pub(crate) mod actors;
pub mod arenas;
pub mod blinds;
pub mod classes;
pub mod connections;
mod counters;
pub mod economy;
pub mod effects;
pub mod firing;
pub mod health;
mod identity;
mod inputs;
pub mod items;
pub mod lives;
mod records;
mod roster;
pub mod scores;
mod summary;
pub mod targets;
#[cfg(test)]
pub(crate) mod tests;
pub mod ultimates;
pub mod weapons;

pub use crate::reader_input::read_gameplay as read;
pub use inputs::{
    InputAssociation, InputSpawn, InputSummary, InputTimeline, InputTimelineError, Inventory,
    RecordedInput, SlotContents, SlotSelection,
};

pub use summary::spike_evidence as spike;
pub use summary::{
    AresRoundOutcome, AresTeamRole, Association, Associations, CustodyInterval, CustodySource,
    Death, DeathIdentity, DeathLedger, DeathRound, DefuseEvidence, IdentityStatus, KillMatch,
    KillObservation, MatchBuilder, MatchError, MatchSummary, PhaseTransition, PlantSite,
    PlayedRound, RewardEnd, RewardLedger, RewardLife, RewardPosition, RoundCounts, RoundStart,
    RoundTable, RoundWin, SiteSource, Spike, SpikeCarrier, SpikeCustody, SpikeHolder, Team, combat,
    read_path, review,
};

pub use roster::{
    BodyClaim, BodyWrite, Player, Roster, RosterBuilder, RosterError, Subject, TeamCoverage,
    TeamReport,
};

pub use identity::{
    BodyIdentity, IdentityError, IdentityResolution, IdentityUnresolved, MainIdentityTimeline,
    MovementIdentity, SpawnedCharacterObservation, spawned_character_observation,
};

pub use records::{
    DamageEvent, DamageKind, KillEvent, LifeChange, Projection, RecordProvenance, RoundInfoEvent,
    RoundResultEvent, TeamEconomyEvent, TeamResult, damage_events, kill_events, round_info_events,
    round_result_events, round_result_update, team_economy_events,
};

use crate::{ReadError, ReadOptions, ReplayEvent, ReplayReader, ReplaySummary};
use thiserror::Error;
use vrf_container::{EventChunk, EventValidation, EventValidationError, validate_known_event};
use vrf_export::FieldRecord;

// Keep the event sequence and the summary paired, and publish a history
// only after both the reader and its builder have finished successfully.
fn read_history<B: Default, H, E>(
    path: impl AsRef<std::path::Path>,
    options: ReadOptions,
    mut observe: impl FnMut(&mut B, &ReplayEvent<'_>) -> Result<(), E>,
    finish: impl FnOnce(B, &ReplaySummary) -> Result<H, E>,
) -> Result<(H, ReplaySummary), ReadError<E>> {
    let mut builder = B::default();
    let replay =
        ReplayReader.read_path_with_options(path, options.with_movement_rows(false), |event| {
            observe(&mut builder, &event)
        })?;
    let history = finish(builder, &replay).map_err(ReadError::Consumer)?;
    Ok((history, replay))
}

fn checked_location(field: &FieldRecord) -> Option<vrf_decode::FVector> {
    let v = vrf_decode::FVector::from_finite_doubles(field.raw_bits.as_deref()?, field.bit_count)?;
    (field.value_str()? == v.to_string()).then_some(v)
}

const PHASE_FIELD: &str = "MulticastSetPhase.NewPhase";
use crate::groups::{BOMB_STATE_CNC as PHASE_GROUP, SWIFT_STATE_CNC as PHASE_SWIFT_PLAY_GROUP};
const PHASE_CHECKSUM: u32 = 3_954_716_686;

/// The boundary of the evidence, not a numeric confidence estimate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum GameplayEvidence {
    /// Exact native payload layout, tag, name and timestamp were validated.
    /// Actor references have not been resolved to player identities.
    ValidatedNativePayload,
    /// The declared field identity and raw byte match the typed phase value.
    /// No corroborating RPC or complete-round join has been performed.
    ValidatedReplicationValue,
}

/// An Event word interpreted as an actor reference, without guessing a player.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActorReference {
    /// The complete wire value. Zero is the engine's null reference.
    pub net_guid: u32,
}

impl ActorReference {
    /// Resolution remains explicit even for a nonzero reference.
    #[must_use]
    pub const fn status(self) -> ActorReferenceStatus {
        if self.net_guid == 0 {
            ActorReferenceStatus::Null
        } else {
            ActorReferenceStatus::Unresolved
        }
    }
}

/// What is known about an [`ActorReference`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ActorReferenceStatus {
    /// The wire sent zero. There is no actor reference to resolve.
    Null,
    /// A GUID is present; no lifecycle or PlayerState lookup was attempted.
    Unresolved,
}

/// Observed `MulticastSetPhase.NewPhase` values, matching the existing Python
/// round extractor. These labels do not imply that every round phase occurred.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RoundPhase {
    Reset,
    RoundStart,
    BuyPhaseEnd,
    /// Value 5 is observed after a round; no RPC gives it a semantic name.
    /// In particular it is not asserted to be a validated round-end result.
    UnnamedPostRound,
    SideSwitch,
    /// Preserve an unrecognized byte without assigning a game meaning.
    Unknown(u8),
}

impl RoundPhase {
    /// Decode a phase label, preserving unrecognized values.
    #[must_use]
    pub const fn from_wire(value: u8) -> Self {
        match value {
            2 => Self::Reset,
            3 => Self::RoundStart,
            4 => Self::BuyPhaseEnd,
            5 => Self::UnnamedPostRound,
            6 => Self::SideSwitch,
            other => Self::Unknown(other),
        }
    }

    /// The original byte, including unknown values.
    #[must_use]
    pub const fn wire_value(self) -> u8 {
        match self {
            Self::Reset => 2,
            Self::RoundStart => 3,
            Self::BuyPhaseEnd => 4,
            Self::UnnamedPostRound => 5,
            Self::SideSwitch => 6,
            Self::Unknown(value) => value,
        }
    }
}

/// Supported observations. Native and derived origins are distinct in
/// [`GameplayEvent::source`] and [`GameplayEvent::evidence`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum GameplayKind {
    /// Server-declared round number, without an ordinal or score inference.
    RoundStarted {
        round_number: u32,
    },
    /// Native character-death declaration. GUIDs refer to actors, not accounts
    /// or PlayerStates; neither a kill credit nor an identity join is implied.
    CharacterDeath {
        killer: ActorReference,
        victim: ActorReference,
    },
    /// This native payload does not identify a planter or site.
    SpikePlanted,
    /// This native payload does not identify a defuser.
    SpikeDefused,
    SpikeExploded,
    /// Native use on a character, independent of any point changes.
    CharacterUltimateUsed {
        character: ActorReference,
    },
    /// Zero-based completed round, including overtime.
    SwitchTeams {
        completed_round: u32,
    },
    /// One replication observation, not an inferred transition. Repeated
    /// observations stay repeated, and unknown values retain their byte.
    RoundPhaseObserved(RoundPhase),
}

/// Native source data, borrowed without copying the raw payload.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct NativeEventSource<'a> {
    pub id: &'a str,
    pub group: &'a str,
    pub metadata: &'a str,
    /// First header timestamp in milliseconds. Zero is a valid wire value.
    pub time1_ms: u32,
    /// Second header timestamp, preserved without assuming it equals time1.
    pub time2_ms: u32,
    /// Finite inner timestamp, validated against time1 by the shared validator.
    pub payload_seconds: f32,
    pub raw_payload: &'a [u8],
}

/// Source stream and original evidence. Checkpoints are separate streams:
/// this API never relabels a checkpoint row as a main-stream observation.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub enum GameplaySource<'a> {
    /// An outer native Event chunk; it does not have a replication packet ID.
    NativeContainer(NativeEventSource<'a>),
    /// A field from `ReplayEvent::Records`, which currently contains only the
    /// main stream. Packet, channel, actor, raw bits and schema stay available.
    MainField(&'a FieldRecord),
}

/// A borrowed, optional interpretation of an unchanged raw observation.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct GameplayEvent<'a> {
    pub kind: GameplayKind,
    pub source: GameplaySource<'a>,
}

impl GameplayEvent<'_> {
    /// The observed millisecond timestamp. No missing time is replaced by zero.
    #[must_use]
    pub fn time_ms(&self) -> u32 {
        match self.source {
            GameplaySource::NativeContainer(source) => source.time1_ms,
            GameplaySource::MainField(field) => field.time_ms,
        }
    }

    #[must_use]
    pub fn evidence(&self) -> GameplayEvidence {
        match self.source {
            GameplaySource::NativeContainer(_) => GameplayEvidence::ValidatedNativePayload,
            GameplaySource::MainField(_) => GameplayEvidence::ValidatedReplicationValue,
        }
    }
}

/// Why a recognized observation was not assigned a gameplay interpretation.
/// The original reader data remains usable and is never changed by this error.
#[derive(Debug, Clone, Copy, Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum GameplayError {
    #[error("native Event payload size does not match its declaration")]
    PayloadSize,
    #[error("native Event has unexplained bytes after its declared payload")]
    TrailingBytes,
    #[error("native Event payload does not match the measured layout, tag or name")]
    PayloadLayout,
    #[error("native Event payload timestamp is non-finite or disagrees with its header")]
    PayloadTime,
    #[error("native activity event has unequal header times")]
    ActivityTime,
    #[error("native activity word conflicts with its group or metadata")]
    ActivityWord,
    #[error("round-phase field has an unsupported group, subobject or checksum")]
    PhaseIdentity,
    #[error("round-phase field lacks one unambiguous byte-valued integer overlay")]
    PhaseValue,
    #[error("round-phase field raw byte disagrees with its typed value")]
    PhaseRawValue,
}

/// Project five supported native Event groups without changing the chunk.
///
/// `Ok(None)` means this group is outside the supported gameplay projection;
/// callers can still inspect its raw payload through the reader. `Err` means
/// a supported group failed validation. Besides the shared container payload
/// checks, the measured name must be NUL-terminated and no trailing chunk
/// bytes may be unexplained. This deliberately does not tighten raw parsing.
///
/// # Errors
///
/// [`GameplayError`] for malformed or changed supported payloads. A successful
/// projection establishes a native declaration, not independently corroborated
/// player identities, kill credit or complete round results.
pub fn native_event<'a>(
    event: &'a EventChunk<'_>,
) -> Result<Option<GameplayEvent<'a>>, GameplayError> {
    project_event(event, false)
}

/// Extend [`native_event`] with ultimate uses and team switches. Both require
/// matching header clocks. A use requires a dynamic pawn reference and a
/// switch requires the completed round in canonical decimal metadata.
/// Unrecognized groups remain available through the original chunk.
pub fn native_event_with_activity<'a>(
    event: &'a EventChunk<'_>,
) -> Result<Option<GameplayEvent<'a>>, GameplayError> {
    project_event(event, true)
}

fn project_event<'a>(
    event: &'a EventChunk<'_>,
    activity: bool,
) -> Result<Option<GameplayEvent<'a>>, GameplayError> {
    match event.group.as_str() {
        "roundStarted" | "characterDeath" | "spikePlanted" | "spikeDefused" | "spikeExploded" => {}
        "characterUltimateUsed" | "switchTeams" if activity => {
            if event.time1 != event.time2 {
                return Err(GameplayError::ActivityTime);
            }
        }
        _ => return Ok(None),
    }
    let payload = checked_payload(event)?;
    let kind = match event.group.as_str() {
        "roundStarted" => GameplayKind::RoundStarted {
            round_number: payload.words[0],
        },
        "characterDeath" => GameplayKind::CharacterDeath {
            killer: ActorReference {
                net_guid: payload.words[0],
            },
            victim: ActorReference {
                net_guid: payload.words[1],
            },
        },
        "spikePlanted" => GameplayKind::SpikePlanted,
        "spikeDefused" => GameplayKind::SpikeDefused,
        "spikeExploded" => GameplayKind::SpikeExploded,
        "characterUltimateUsed" => {
            let net_guid = payload.words[0];
            if net_guid == 0 || net_guid & 1 != 0 {
                return Err(GameplayError::ActivityWord);
            }
            GameplayKind::CharacterUltimateUsed {
                character: ActorReference { net_guid },
            }
        }
        "switchTeams" => {
            let completed_round = payload.words[0];
            if event.metadata != completed_round.to_string() {
                return Err(GameplayError::ActivityWord);
            }
            GameplayKind::SwitchTeams { completed_round }
        }
        _ => unreachable!("supported groups were selected above"),
    };
    Ok(Some(GameplayEvent {
        kind,
        source: GameplaySource::NativeContainer(NativeEventSource {
            id: &event.id,
            group: &event.group,
            metadata: &event.metadata,
            time1_ms: event.time1,
            time2_ms: event.time2,
            payload_seconds: payload.seconds,
            raw_payload: event.payload,
        }),
    }))
}

fn checked_payload(event: &EventChunk<'_>) -> Result<vrf_container::EventPayload, GameplayError> {
    validate_known_event(event, EventValidation::Strict).map_err(|error| match error {
        EventValidationError::PayloadSize => GameplayError::PayloadSize,
        EventValidationError::TrailingBytes => GameplayError::TrailingBytes,
        EventValidationError::Time => GameplayError::PayloadTime,
        _ => GameplayError::PayloadLayout,
    })
}

/// Project one main-stream phase field using the measured schema identity.
///
/// Pass only fields from [`crate::ReplayEvent::Records`]. The Bomb game state
/// and Swiftplay's canonical alias group carry the same measured RPC field.
/// This stateless helper does not deduplicate repetitions, invent missing
/// phases, use future state, or assemble rounds. The existing Python
/// `extract_rounds.py` performs those higher-level joins and RPC cross-checks.
/// Unknown phase bytes stay explicit. Do not pass checkpoint rows: their scope
/// is outside this API contract.
///
/// # Errors
///
/// A recognized field with a different source identity, absent/conflicting
/// typed overlay, or raw-byte mismatch returns [`GameplayError`]. Other field
/// names return `Ok(None)`.
pub fn round_phase_event(field: &FieldRecord) -> Result<Option<GameplayEvent<'_>>, GameplayError> {
    if field.field_name.as_deref() != Some(PHASE_FIELD) {
        return Ok(None);
    }
    let group = field.group_path.as_ref();
    if (group != PHASE_GROUP && group != PHASE_SWIFT_PLAY_GROUP)
        || field.object_net_guid.is_some()
        || field.compatible_checksum != Some(PHASE_CHECKSUM)
    {
        return Err(GameplayError::PhaseIdentity);
    }
    let value = field
        .value_i64()
        .and_then(|value| u8::try_from(value).ok())
        .ok_or(GameplayError::PhaseValue)?;
    if field.bit_count != 8 || field.raw_bits.as_deref() != Some(&[value][..]) {
        return Err(GameplayError::PhaseRawValue);
    }
    let phase = RoundPhase::from_wire(value);
    Ok(Some(GameplayEvent {
        kind: GameplayKind::RoundPhaseObserved(phase),
        source: GameplaySource::MainField(field),
    }))
}
