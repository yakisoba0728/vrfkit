//! Identity-free observations of the measured server timeline.
//! Private event IDs and the bookmark's opaque string stay on the source.

use super::{
    EventChunk, EventValidation, EventValidationError, known_event_group, validate_known_event,
};
use crate::measured::release;

/// The fixed-word groups present on this branch, plus the separate bookmark
/// layout. A missing group is unmeasured, not evidence that it is impossible.
#[must_use]
pub fn measured_event_group(branch: &str, group: &str) -> bool {
    let Some(version) = release(branch) else {
        return false;
    };
    match group {
        "roundStarted" => true,
        "bookmark" => version == "13.11",
        _ if matches!(version, "12.10" | "12.11" | "13.00") => false,
        "spikeExploded" => !matches!(version, "13.08" | "13.09"),
        "spikeDefused" => version != "13.09",
        "characterDeath" | "characterUltimateUsed" | "switchTeams" | "spikePlanted" => true,
        _ => false,
    }
}

/// Explicit event contents. Character references are stream-local pawn
/// NetGUIDs. A pawn may be its own instigator. No player identity is inferred.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum EventKind {
    RoundStarted {
        round_index: u32,
    },
    /// Index of the round before the switch.
    SwitchTeams {
        round_index: u32,
    },
    SpikePlanted,
    SpikeDefused,
    SpikeExploded,
    /// A transmitted zero instigator reference is represented by None.
    CharacterDeath {
        instigator: Option<u32>,
        victim: u32,
    },
    CharacterUltimateUsed {
        character: u32,
    },
    Bookmark,
}

impl EventKind {
    /// Only starts and switches supply an explicit, zero-based round index.
    #[must_use]
    pub fn round_index(self) -> Option<u32> {
        match self {
            Self::RoundStarted { round_index } | Self::SwitchTeams { round_index } => {
                Some(round_index)
            }
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct EventObservation {
    pub time_ms: u32,
    pub seconds: f32,
    pub kind: EventKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum EventObservationError {
    #[error("event group or layout unmeasured on this branch")]
    Scope,
    #[error("invalid event payload or framing ({0:?})")]
    Payload(EventValidationError),
    #[error("event clocks disagree")]
    Clocks,
    #[error("metadata is inconsistent with the event words")]
    Metadata,
    #[error("invalid character reference")]
    Reference,
    #[error("event time moved backwards")]
    Order,
    #[error("event round index disagrees with the ordered round starts")]
    Round,
}

impl EventChunk<'_> {
    /// Read an exact measured chunk. This is stricter than the generic
    /// fixed-word parser. It checks both clocks, canonical numeric metadata,
    /// the narrow FString encoding and the character reference shape.
    ///
    /// # Errors
    ///
    /// Returns a local refusal for an unmeasured or inconsistent chunk.
    pub fn observation(&self, branch: &str) -> Result<EventObservation, EventObservationError> {
        use EventObservationError as Error;
        if !measured_event_group(branch, &self.group) {
            return Err(Error::Scope);
        }
        if self.time1 != self.time2 {
            return Err(Error::Clocks);
        }
        if usize::try_from(self.size_in_bytes).ok() != Some(self.payload.len()) {
            return Err(Error::Payload(EventValidationError::PayloadSize));
        }
        if self.trailing_bytes != 0 {
            return Err(Error::Payload(EventValidationError::TrailingBytes));
        }
        let layout = Error::Payload(EventValidationError::Layout);
        if self.group == "bookmark" {
            return Ok(EventObservation {
                time_ms: self.time1,
                seconds: self.bookmark_seconds(branch).ok_or(layout)?,
                kind: EventKind::Bookmark,
            });
        }
        let info = known_event_group(&self.group).ok_or(Error::Scope)?;
        if self.payload.len() != 13 + 4 * info.word_count + info.payload_name.len() {
            return Err(layout);
        }
        let data = validate_known_event(self, EventValidation::Strict).map_err(Error::Payload)?;
        let kind = match (info.group, data.words.as_slice()) {
            ("roundStarted", &[round_index]) => EventKind::RoundStarted { round_index },
            ("switchTeams", &[round_index]) => EventKind::SwitchTeams { round_index },
            ("spikePlanted", []) => EventKind::SpikePlanted,
            ("spikeDefused", []) => EventKind::SpikeDefused,
            ("spikeExploded", []) => EventKind::SpikeExploded,
            ("characterDeath", &[instigator, victim]) => {
                if victim == 0 || (instigator | victim) & 1 != 0 {
                    return Err(Error::Reference);
                }
                EventKind::CharacterDeath {
                    instigator: (instigator != 0).then_some(instigator),
                    victim,
                }
            }
            ("characterUltimateUsed", &[character]) => {
                if character == 0 || character & 1 != 0 {
                    return Err(Error::Reference);
                }
                EventKind::CharacterUltimateUsed { character }
            }
            _ => return Err(layout),
        };
        let metadata_matches = match kind.round_index() {
            Some(n) => self.metadata == n.to_string(),
            None => self.metadata.is_empty(),
        };
        if !metadata_matches {
            return Err(Error::Metadata);
        }
        Ok(EventObservation {
            kind,
            time_ms: self.time1,
            seconds: data.seconds,
        })
    }
}

/// Validate file-order clocks and round words within one replay. Use
/// [EventChunk::observation] instead for a partial stream. A rejected chunk
/// leaves the previous clock and round count intact.
#[derive(Debug)]
pub struct EventTimeline<'a> {
    branch: &'a str,
    last_ms: Option<u32>,
    rounds_started: u32,
}

impl<'a> EventTimeline<'a> {
    #[must_use]
    pub fn new(branch: &'a str) -> Option<Self> {
        release(branch)?;
        Some(Self {
            branch,
            last_ms: None,
            rounds_started: 0,
        })
    }

    #[must_use]
    pub fn rounds_started(&self) -> u32 {
        self.rounds_started
    }

    /// # Errors
    ///
    /// Rejects a malformed chunk, a clock regression or an out-of-order
    /// start or side switch. Equal millisecond timestamps are valid.
    pub fn observe(
        &mut self,
        chunk: &EventChunk<'_>,
    ) -> Result<EventObservation, EventObservationError> {
        use EventObservationError as Error;
        let item = chunk.observation(self.branch)?;
        if self.last_ms.is_some_and(|time| item.time_ms < time) {
            return Err(Error::Order);
        }
        match item.kind {
            EventKind::RoundStarted { round_index } => {
                if round_index != self.rounds_started {
                    return Err(Error::Round);
                }
                self.rounds_started = self.rounds_started.checked_add(1).ok_or(Error::Round)?;
            }
            EventKind::SwitchTeams { round_index }
                if self.rounds_started.checked_sub(1) != Some(round_index) =>
            {
                return Err(Error::Round);
            }
            _ => {}
        }
        self.last_ms = Some(item.time_ms);
        Ok(item)
    }
}
