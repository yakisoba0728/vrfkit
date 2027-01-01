#![forbid(unsafe_code)]

//! Stateless projections preserve borrowed provenance separately from the
//! owned, public event stream.
use crate::groups::{STATE_RPC, SWIFT_RPC};
use thiserror::Error;
use vrf_base::{Cursor, MAX_ARCHIVE_FSTRING_BYTES};
use vrf_engine::EventChunk;
use vrf_records::FieldRecord;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ActorReference {
    pub net_guid: u32,
}

impl ActorReference {
    pub const fn status(self) -> ActorReferenceStatus {
        match self.net_guid {
            0 => ActorReferenceStatus::Null,
            _ => ActorReferenceStatus::Unresolved,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ActorReferenceStatus {
    Null,
    Unresolved,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum RoundPhase {
    Reset,
    RoundStart,
    BuyPhaseEnd,
    UnnamedPostRound,
    SideSwitch,
    Unknown(u8),
}

impl RoundPhase {
    pub const fn from_wire(code: u8) -> Self {
        match code {
            2 => Self::Reset,
            3 => Self::RoundStart,
            4 => Self::BuyPhaseEnd,
            5 => Self::UnnamedPostRound,
            6 => Self::SideSwitch,
            byte => Self::Unknown(byte),
        }
    }

    pub const fn wire_value(self) -> u8 {
        match self {
            Self::Reset => 2,
            Self::RoundStart => 3,
            Self::BuyPhaseEnd => 4,
            Self::UnnamedPostRound => 5,
            Self::SideSwitch => 6,
            Self::Unknown(byte) => byte,
        }
    }
}

/// A single observed write. Repeated observations are meaningful.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum GameplayKind {
    RoundStarted {
        round_number: u32,
    },
    CharacterDeath {
        killer: ActorReference,
        victim: ActorReference,
    },
    SpikePlanted,
    SpikeDefused,
    SpikeExploded,
    CharacterUltimateUsed {
        character: ActorReference,
    },
    SwitchTeams {
        completed_round: u32,
    },
    RoundPhaseObserved(RoundPhase),
}

impl GameplayKind {
    /// Stable discriminant for language bindings.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RoundStarted { .. } => "round_started",
            Self::CharacterDeath { .. } => "character_death",
            Self::SpikePlanted => "spike_planted",
            Self::SpikeDefused => "spike_defused",
            Self::SpikeExploded => "spike_exploded",
            Self::CharacterUltimateUsed { .. } => "character_ultimate_used",
            Self::SwitchTeams { .. } => "switch_teams",
            Self::RoundPhaseObserved(_) => "round_phase_observed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum GameplayEvidence {
    ValidatedNativePayload,
    ValidatedReplicationValue,
}

/// Private, borrowed archival evidence. Never included in a streamed event.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct NativeEventSource<'a> {
    pub id: &'a str,
    pub group: &'a str,
    pub metadata: &'a str,
    pub time1_ms: u32,
    pub time2_ms: u32,
    pub payload_seconds: f32,
    pub raw_payload: &'a [u8],
}

#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub enum GameplaySource<'a> {
    NativeContainer(NativeEventSource<'a>),
    MainField(&'a FieldRecord),
}

#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct GameplayObservation<'a> {
    pub kind: GameplayKind,
    pub source: GameplaySource<'a>,
}

impl GameplayObservation<'_> {
    pub fn time_ms(&self) -> u32 {
        match self.source {
            GameplaySource::MainField(row) => row.time_ms,
            GameplaySource::NativeContainer(event) => event.time1_ms,
        }
    }

    pub fn evidence(&self) -> GameplayEvidence {
        match self.source {
            GameplaySource::NativeContainer(_) => GameplayEvidence::ValidatedNativePayload,
            GameplaySource::MainField(_) => GameplayEvidence::ValidatedReplicationValue,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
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

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Activity {
    Ignore,
    ClockOnly,
    Validate,
}

/// Interpret the five match groups. Other groups have no projection here.
pub fn native_event<'a>(
    event: &'a EventChunk<'_>,
) -> Result<Option<GameplayObservation<'a>>, GameplayError> {
    project_native(event, Activity::Ignore)
}

/// Also accept exact switch and ultimate declarations, including their word
/// restrictions and the second header time.
pub fn native_event_with_activity<'a>(
    event: &'a EventChunk<'_>,
) -> Result<Option<GameplayObservation<'a>>, GameplayError> {
    project_native(event, Activity::Validate)
}

pub(crate) fn project_native<'a>(
    event: &'a EventChunk<'_>,
    mode: Activity,
) -> Result<Option<GameplayObservation<'a>>, GameplayError> {
    use GameplayError::*;
    let (tag, suffix) = match event.group.as_str() {
        "roundStarted" => (2, "RoundStart"),
        "switchTeams" if mode != Activity::Ignore => (3, "SwitchTeams"),
        "spikePlanted" => (4, "SpikePlanted"),
        "spikeDefused" => (5, "SpikeDefused"),
        "spikeExploded" => (6, "SpikeExploded"),
        "characterDeath" => (8, "CharacterDeath"),
        "characterUltimateUsed" if mode != Activity::Ignore => (11, "CharacterUltimateUsed"),
        _ => return Ok(None),
    };
    let strict = mode == Activity::Validate;
    if strict && matches!(tag, 3 | 11) && event.time1 != event.time2 {
        return Err(ActivityTime);
    }
    if usize::try_from(event.size_in_bytes).ok() != Some(event.payload.len()) {
        return Err(PayloadSize);
    }
    if event.trailing_bytes != 0 {
        return Err(TrailingBytes);
    }

    // The v1 projection admits both terminated FString encodings and allows
    // independent header clocks on ordinary events.
    let mut input = Cursor::new(event.payload);
    if input.read_u32().ok() != Some(tag) {
        return Err(PayloadLayout);
    }
    let mut word = || input.read_u32().map_err(|_| PayloadLayout);
    let kind = match tag {
        2 => GameplayKind::RoundStarted {
            round_number: word()?,
        },
        3 => GameplayKind::SwitchTeams {
            completed_round: word()?,
        },
        4 => GameplayKind::SpikePlanted,
        5 => GameplayKind::SpikeDefused,
        6 => GameplayKind::SpikeExploded,
        8 => GameplayKind::CharacterDeath {
            killer: ActorReference { net_guid: word()? },
            victim: ActorReference { net_guid: word()? },
        },
        11 => GameplayKind::CharacterUltimateUsed {
            character: ActorReference { net_guid: word()? },
        },
        _ => unreachable!(),
    };
    if !group_name(&mut input, suffix, true) {
        return Err(PayloadLayout);
    }
    let seconds = input.read_f32().map_err(|_| PayloadLayout)?;
    if !input.at_end() {
        return Err(PayloadLayout);
    }
    if !seconds.is_finite() || (1000.0 * f64::from(seconds) - f64::from(event.time1)).abs() > 1.001
    {
        return Err(PayloadTime);
    }
    if strict {
        match kind {
            GameplayKind::SwitchTeams { completed_round }
                if !matches!(event.metadata.as_bytes(), b"0" | [b'1'..=b'9', ..])
                    || event.metadata.parse::<u32>() != Ok(completed_round) =>
            {
                return Err(ActivityWord);
            }
            GameplayKind::CharacterUltimateUsed { character }
                if character.net_guid == 0 || character.net_guid % 2 != 0 =>
            {
                return Err(ActivityWord);
            }
            _ => {}
        }
    }
    let source = NativeEventSource {
        id: &event.id,
        group: &event.group,
        metadata: &event.metadata,
        time1_ms: event.time1,
        time2_ms: event.time2,
        payload_seconds: seconds,
        raw_payload: event.payload,
    };
    Ok(Some(GameplayObservation {
        kind,
        source: GameplaySource::NativeContainer(source),
    }))
}

/// Accept a phase only on a main actor with matching raw and typed bytes.
pub fn round_phase_event(
    row: &FieldRecord,
) -> Result<Option<GameplayObservation<'_>>, GameplayError> {
    Ok(phase(row)?.map(|phase| GameplayObservation {
        kind: GameplayKind::RoundPhaseObserved(phase),
        source: GameplaySource::MainField(row),
    }))
}

// Streaming needs only the byte and clock. Keep the name check at the
// scan site, without building borrowed evidence for unrelated fields.
#[inline]
pub(crate) fn phase(row: &FieldRecord) -> Result<Option<RoundPhase>, GameplayError> {
    if row.field_name.as_deref() != Some("MulticastSetPhase.NewPhase") {
        return Ok(None);
    }
    decode_phase(row).map(Some)
}

pub(crate) fn decode_phase(row: &FieldRecord) -> Result<RoundPhase, GameplayError> {
    if !matches!(row.group_path.as_ref(), STATE_RPC | SWIFT_RPC)
        || row.object_net_guid.is_some()
        || row.compatible_checksum != Some(3_954_716_686)
    {
        return Err(GameplayError::PhaseIdentity);
    }
    let value = row
        .value_i64()
        .and_then(|n| u8::try_from(n).ok())
        .ok_or(GameplayError::PhaseValue)?;
    if row.bit_count != 8 || row.raw_bits.as_deref() != Some(&[value][..]) {
        return Err(GameplayError::PhaseRawValue);
    }
    Ok(RoundPhase::from_wire(value))
}

// All supported names are ASCII. Compare the entire declared FString in
// place, including the high bytes of a wide string and the optional NUL
// permitted by the weaker conflicting-group probe.
fn group_name(input: &mut Cursor<'_>, suffix: &str, require_nul: bool) -> bool {
    const PREFIX: &str = "EReplayEventGroup::";
    let Ok(length) = input.read_i32() else {
        return false;
    };
    let units = length.unsigned_abs() as usize;
    let expected = PREFIX.len() + suffix.len();
    let nul = units == expected + 1;
    if !nul && (require_nul || units != expected) {
        return false;
    }
    let size = units as u64 * if length < 0 { 2 } else { 1 };
    if size > MAX_ARCHIVE_FSTRING_BYTES as u64 {
        return false;
    }
    let Some(bytes) = input.take(size * 8).ok().and_then(|span| span.as_bytes()) else {
        return false;
    };
    let name = PREFIX.bytes().chain(suffix.bytes()).chain(nul.then_some(0));
    if length < 0 {
        bytes.chunks_exact(2).eq(name.map(|b| [b, 0]))
    } else {
        bytes.iter().copied().eq(name)
    }
}

/// Detect a payload under a conflicting group. This checks only the layout
/// after the tag and parameter words, independent of clock or tag validation.
pub(crate) fn payload_named(bytes: &[u8], words: usize, suffix: &str) -> bool {
    let Some(tail) = words
        .checked_add(1)
        .and_then(|n| n.checked_mul(4))
        .and_then(|at| bytes.get(at..))
    else {
        return false;
    };
    let mut cursor = Cursor::new(tail);
    group_name(&mut cursor, suffix, false) && cursor.read_f32().is_ok() && cursor.at_end()
}
