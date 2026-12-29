#![forbid(unsafe_code)]

//! Decoding of the server's labelled timeline. The generic payload parser,
//! fixed layouts and branch-specific observations deliberately have distinct
//! admission rules. Only observations are free of wire identities.

use crate::envelope::{EventChunk, decimal};
use crate::metadata::release;
use crate::wire::word;
use vrf_base::{Cursor, MAX_ARCHIVE_FSTRING_BYTES};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KnownEventGroup {
    pub group: &'static str,
    pub word_count: usize,
    pub payload_name: &'static str,
    pub payload_tag: u32,
}

const fn layout(
    group: &'static str,
    word_count: usize,
    payload_name: &'static str,
    payload_tag: u32,
) -> KnownEventGroup {
    KnownEventGroup {
        group,
        word_count,
        payload_name,
        payload_tag,
    }
}

/// Measured fixed-word layouts in public adapter order.
pub const KNOWN_EVENT_GROUPS: [KnownEventGroup; 7] = [
    layout("characterDeath", 2, "EReplayEventGroup::CharacterDeath", 8),
    layout(
        "characterUltimateUsed",
        1,
        "EReplayEventGroup::CharacterUltimateUsed",
        11,
    ),
    layout("roundStarted", 1, "EReplayEventGroup::RoundStart", 2),
    layout("switchTeams", 1, "EReplayEventGroup::SwitchTeams", 3),
    layout("spikePlanted", 0, "EReplayEventGroup::SpikePlanted", 4),
    layout("spikeDefused", 0, "EReplayEventGroup::SpikeDefused", 5),
    layout("spikeExploded", 0, "EReplayEventGroup::SpikeExploded", 6),
];

const fn known(group: &str) -> Option<KnownEventGroup> {
    // Const byte comparison keeps these accessors available in tables on MSRV.
    let mut index = 0;
    'entry: while index < KNOWN_EVENT_GROUPS.len() {
        let entry = KNOWN_EVENT_GROUPS[index];
        index += 1;
        if group.len() == entry.group.len() {
            let mut i = 0;
            while i < group.len() {
                if group.as_bytes()[i] != entry.group.as_bytes()[i] {
                    continue 'entry;
                }
                i += 1;
            }
            return Some(entry);
        }
    }
    None
}

pub const fn known_event_word_count(group: &str) -> Option<usize> {
    if let Some(g) = known(group) {
        Some(g.word_count)
    } else {
        None
    }
}

pub const fn known_event_payload_name(group: &str) -> Option<&'static str> {
    if let Some(g) = known(group) {
        Some(g.payload_name)
    } else {
        None
    }
}

pub const fn known_event_payload_tag(group: &str) -> Option<u32> {
    if let Some(g) = known(group) {
        Some(g.payload_tag)
    } else {
        None
    }
}

pub const EVENT_PAYLOAD_TIME_TOLERANCE_MS: f64 = 1.001;

pub fn event_payload_seconds_matches_time(time_ms: u32, seconds: f32) -> bool {
    let delta = f64::from(seconds) * 1000.0 - f64::from(time_ms);
    delta.abs() <= EVENT_PAYLOAD_TIME_TOLERANCE_MS
}

#[derive(Clone, Debug, PartialEq)]
pub struct EventPayload {
    pub tag: u32,
    pub words: Vec<u32>,
    pub name: String,
    pub seconds: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventValidation {
    /// Arity, tag, name, complete inner body and the first clock.
    Layout,
    /// Also require a terminated name and exact outer extent.
    Strict,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum EventValidationError {
    PayloadSize,
    TrailingBytes,
    UnknownGroup,
    Layout,
    Time,
}

/// Read an exact payload with a caller-specified number of words, without
/// requiring a known tag, name, terminator or a valid clock.
pub fn parse_event_payload(payload: &[u8], word_count: usize) -> Option<EventPayload> {
    decode(payload, word_count, EventValidation::Layout)
}

fn decode(bytes: &[u8], count: usize, mode: EventValidation) -> Option<EventPayload> {
    let start = 4usize.checked_add(count.checked_mul(4)?)?;
    let tail = bytes.get(start..)?;
    // The name length and clock must both fit before allocating any words.
    if tail.len() < 8 {
        return None;
    }
    let mut cursor = Cursor::new(tail);
    let name = match mode {
        EventValidation::Strict => cursor.read_terminated_fstring(MAX_ARCHIVE_FSTRING_BYTES),
        EventValidation::Layout => cursor.read_fstring(MAX_ARCHIVE_FSTRING_BYTES),
    }
    .ok()?;
    let seconds = cursor.read_f32().ok()?;
    if !cursor.at_end() {
        return None;
    }
    let words = bytes[4..start]
        .chunks_exact(4)
        .map(|b| word(b, 0))
        .collect();
    Some(EventPayload {
        tag: word(bytes, 0),
        words,
        name,
        seconds,
    })
}

impl KnownEventGroup {
    fn parse(self, bytes: &[u8], mode: EventValidation) -> Option<EventPayload> {
        let value = decode(bytes, self.word_count, mode)?;
        (value.tag == self.payload_tag && value.name == self.payload_name).then_some(value)
    }
}

pub fn parse_known_event_payload(group: &str, payload: &[u8]) -> Option<EventPayload> {
    known(group)?.parse(payload, EventValidation::Layout)
}

pub fn validate_known_event(
    event: &EventChunk<'_>,
    mode: EventValidation,
) -> Result<EventPayload, EventValidationError> {
    use EventValidationError as Error;
    if mode == EventValidation::Strict {
        event.check_extent()?;
    }
    let layout = known(&event.group).ok_or(Error::UnknownGroup)?;
    let data = layout.parse(event.payload, mode).ok_or(Error::Layout)?;
    if event_payload_seconds_matches_time(event.time1, data.seconds) {
        Ok(data)
    } else {
        Err(Error::Time)
    }
}

/// Measured scope is narrower than recognition of a fixed layout.
pub fn measured_event_group(branch: &str, group: &str) -> bool {
    let Some(version) = release(branch) else {
        return false;
    };
    match (version, group) {
        (_, "roundStarted") | ("13.11", "bookmark") => true,
        ("12.10" | "12.11" | "13.00", _) => false,
        ("13.08" | "13.09", "spikeExploded") | ("13.09", "spikeDefused") => false,
        _ => known(group).is_some(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum EventKind {
    RoundStarted {
        round_index: u32,
    },
    SwitchTeams {
        round_index: u32,
    },
    SpikePlanted,
    SpikeDefused,
    SpikeExploded,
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
    pub const fn round_index(self) -> Option<u32> {
        match self {
            Self::RoundStarted { round_index } | Self::SwitchTeams { round_index } => {
                Some(round_index)
            }
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct EventObservation {
    pub time_ms: u32,
    pub seconds: f32,
    pub kind: EventKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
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
    fn check_extent(&self) -> Result<(), EventValidationError> {
        if usize::try_from(self.size_in_bytes).ok() != Some(self.payload.len()) {
            Err(EventValidationError::PayloadSize)
        } else if self.trailing_bytes > 0 {
            Err(EventValidationError::TrailingBytes)
        } else {
            Ok(())
        }
    }

    /// Validate the opaque bookmark marker in place and return only its clock.
    pub fn bookmark_seconds(&self, branch: &str) -> Option<f32> {
        const NAME: &[u8] = b"EReplayEventGroup::Bookmark\0";
        if self.group != "bookmark"
            || branch != "++Ares-Core+release-13.11"
            || !self.metadata.is_empty()
            || self.time1 != self.time2
        {
            return None;
        }
        self.check_extent().ok()?;
        let mut c = Cursor::new(self.payload);
        if c.read_u32().ok()? != 12 || c.read_i32().ok()? != 37 {
            return None;
        }
        let opaque = c.take(37 * 8).ok()?.as_bytes()?;
        for (index, byte) in opaque.iter().copied().enumerate() {
            match index {
                8 | 13 | 18 | 23 if byte == b'-' => {}
                36 if byte == 0 => {}
                8 | 13 | 18 | 23 | 36 => return None,
                _ if byte.is_ascii_hexdigit() => {}
                _ => return None,
            }
        }
        if c.read_i32().ok()? != NAME.len() as i32
            || c.take(NAME.len() as u64 * 8).ok()?.as_bytes()? != NAME
        {
            return None;
        }
        let seconds = c.read_f32().ok()?;
        (c.at_end() && event_payload_seconds_matches_time(self.time1, seconds)).then_some(seconds)
    }

    /// Require canonical metadata, both clocks, an exact measured branch
    /// and the narrow wire spelling of the enum name.
    pub fn observation(&self, branch: &str) -> Result<EventObservation, EventObservationError> {
        use EventObservationError as Error;
        if !measured_event_group(branch, &self.group) {
            return Err(Error::Scope);
        }
        if self.time1 != self.time2 {
            return Err(Error::Clocks);
        }
        self.check_extent().map_err(Error::Payload)?;
        let layout = Error::Payload(EventValidationError::Layout);
        let time_ms = self.time1;
        if self.group == "bookmark" {
            let seconds = self.bookmark_seconds(branch).ok_or(layout)?;
            return Ok(EventObservation {
                time_ms,
                seconds,
                kind: EventKind::Bookmark,
            });
        }
        let spec = known(&self.group).ok_or(Error::Scope)?;
        // Exact narrow name including its terminator, length and final clock.
        let name_len = spec.payload_name.len() + 1;
        let at = 4 + spec.word_count * 4;
        let p = self.payload;
        if p.len() != at + 8 + name_len
            || word(p, 0) != spec.payload_tag
            || word(p, at) != name_len as u32
            || p[p.len() - 5] != 0
            || &p[at + 4..p.len() - 5] != spec.payload_name.as_bytes()
        {
            return Err(layout);
        }
        let seconds = f32::from_bits(word(p, p.len() - 4));
        if !event_payload_seconds_matches_time(time_ms, seconds) {
            return Err(Error::Payload(EventValidationError::Time));
        }
        let kind = match spec.payload_tag {
            2 => EventKind::RoundStarted {
                round_index: word(p, 4),
            },
            3 => EventKind::SwitchTeams {
                round_index: word(p, 4),
            },
            4 => EventKind::SpikePlanted,
            5 => EventKind::SpikeDefused,
            6 => EventKind::SpikeExploded,
            8 => {
                let instigator = word(p, 4);
                let victim = word(p, 8);
                if victim == 0 || (instigator | victim) & 1 != 0 {
                    return Err(Error::Reference);
                }
                EventKind::CharacterDeath {
                    instigator: (instigator != 0).then_some(instigator),
                    victim,
                }
            }
            11 => {
                let character = word(p, 4);
                if character == 0 || character & 1 != 0 {
                    return Err(Error::Reference);
                }
                EventKind::CharacterUltimateUsed { character }
            }
            _ => return Err(layout),
        };
        match kind.round_index() {
            Some(round) if decimal(&self.metadata) == Some(round) => {}
            None if self.metadata.is_empty() => {}
            _ => return Err(Error::Metadata),
        }
        Ok(EventObservation {
            time_ms,
            seconds,
            kind,
        })
    }
}

/// Checks file order for a single replay. Only accepted chunks advance state.
#[derive(Debug)]
pub struct EventTimeline<'a> {
    branch: &'a str,
    last: Option<u32>,
    rounds: u32,
}

impl<'a> EventTimeline<'a> {
    pub fn new(branch: &'a str) -> Option<Self> {
        release(branch)?;
        Some(Self {
            branch,
            last: None,
            rounds: 0,
        })
    }

    pub const fn rounds_started(&self) -> u32 {
        self.rounds
    }

    pub fn observe(
        &mut self,
        chunk: &EventChunk<'_>,
    ) -> Result<EventObservation, EventObservationError> {
        use EventObservationError as Error;
        let event = chunk.observation(self.branch)?;
        if self.last.is_some_and(|last| event.time_ms < last) {
            return Err(Error::Order);
        }
        match event.kind {
            EventKind::RoundStarted { round_index } => {
                if self.rounds != round_index {
                    return Err(Error::Round);
                }
                self.rounds = self.rounds.checked_add(1).ok_or(Error::Round)?;
            }
            EventKind::SwitchTeams { round_index }
                if Some(round_index) != self.rounds.checked_sub(1) =>
            {
                return Err(Error::Round);
            }
            _ => {}
        }
        self.last = Some(event.time_ms);
        Ok(event)
    }
}
