//! Event chunk parser. An Event chunk is one entry of the server's own labelled
//! timeline (a round start, a death, a plant); the payload's shape is on
//! [`EventChunk`].
//!
//! # Wire layout
//!
//! | Offset | Type | Field |
//! |--------|------|-------|
//! | 0 | FString | Id |
//! | ... | FString | Group |
//! | ... | FString | Metadata |
//! | ... | u32 | Time1 |
//! | ... | u32 | Time2 |
//! | ... | i32 | SizeInBytes |
//! | ... | [u8; SizeInBytes] | payload |

use vrf_bitio::{BitReader, MAX_ARCHIVE_FSTRING_BYTES};

use crate::error::ContainerError;
use crate::io::{declared_range, read_fstring, read_i32, read_u32};

mod observation;
pub use observation::{
    EventKind, EventObservation, EventObservationError, EventTimeline, measured_event_group,
};

/// Six Event header fields and their borrowed payload. The groups in
/// [`KNOWN_EVENT_GROUPS`] use
/// `[u32 group tag][N x u32 words][FString "EReplayEventGroup::<Name>"][f32 seconds]`
/// with no word count: `N` per group ([`KNOWN_EVENT_GROUPS`]) is measured, not a
/// format guarantee. So [`parse_event_payload`] takes `N` from the caller and
/// requires exact consumption. [`parse_known_event_payload`] also checks
/// the tag and name. For the separate bookmark layout see [`Self::bookmark_seconds`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct EventChunk<'a> {
    /// Server-assigned event id, `<replay-guid>_<32 hex digits>` in every
    /// corpus file. Emitted as the wire gives it; no structure is assumed.
    pub id: String,
    /// Event group, e.g. `characterDeath`, `roundStarted`, `spikePlanted`.
    pub group: String,
    /// Free-form metadata; empty is what the wire says, not a missing value.
    pub metadata: String,
    /// First timestamp in milliseconds.
    pub time1: u32,
    /// Second timestamp in milliseconds; equal to `time1` in every corpus file.
    pub time2: u32,
    /// Declared payload size. Validated non-negative and within the chunk.
    pub size_in_bytes: i32,
    /// The payload bytes, exactly `size_in_bytes` of them.
    pub payload: &'a [u8],
    /// Bytes after the payload this layout does not account for; 0 in every
    /// measured Event chunk.
    pub trailing_bytes: usize,
}

impl EventChunk<'_> {
    /// Return the clock of a complete bookmark on the measured global 13.11 branch.
    ///
    /// Bookmarks carry a private string before the enum name. Its meaning is
    /// unknown. Validate its framing in place and leave it out of the result.
    /// Other branches, groups and malformed events return `None`.
    #[must_use]
    pub fn bookmark_seconds(&self, branch: &str) -> Option<f32> {
        const NAME: &[u8] = b"EReplayEventGroup::Bookmark\0";
        if branch != "++Ares-Core+release-13.11"
            || self.group != "bookmark"
            || !self.metadata.is_empty()
            || self.time1 != self.time2
            || self.trailing_bytes != 0
            || usize::try_from(self.size_in_bytes).ok()? != self.payload.len()
        {
            return None;
        }
        let (opaque, rest) = self
            .payload
            .strip_prefix(&12_u32.to_le_bytes())?
            .strip_prefix(&37_i32.to_le_bytes())?
            .split_first_chunk::<37>()?;
        for (index, &byte) in opaque.iter().enumerate() {
            let valid = match index {
                8 | 13 | 18 | 23 => byte == b'-',
                36 => byte == 0,
                _ => byte.is_ascii_hexdigit(),
            };
            if !valid {
                return None;
            }
        }
        let clock = rest
            .strip_prefix(&(NAME.len() as i32).to_le_bytes())?
            .strip_prefix(NAME)?;
        let seconds = f32::from_le_bytes(clock.try_into().ok()?);
        event_payload_seconds_matches_time(self.time1, seconds).then_some(seconds)
    }
}

/// An Event payload's values (shape on [`EventChunk`]), named by wire type: only
/// some groups have evidence for what each word means.
#[derive(Debug, Clone, PartialEq)]
pub struct EventPayload {
    pub tag: u32,
    /// The caller-established number of group-dependent words.
    pub words: Vec<u32>,
    pub name: String,
    pub seconds: f32,
}

/// A fixed-word layout in [`KNOWN_EVENT_GROUPS`]. Adapter tests compare
/// this list with the Python allowlists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KnownEventGroup {
    /// The Event chunk's `group` string, exactly as the wire spells it.
    pub group: &'static str,
    /// Group-dependent `u32` words between the tag and the FString.
    pub word_count: usize,
    /// The public enum-name FString the payload must carry.
    pub payload_name: &'static str,
    /// The leading group tag.
    pub payload_tag: u32,
}

/// Measured fixed-word groups shared with the exporter and Python adapter.
pub const KNOWN_EVENT_GROUPS: [KnownEventGroup; 7] = [
    KnownEventGroup {
        group: "characterDeath",
        word_count: 2,
        payload_name: "EReplayEventGroup::CharacterDeath",
        payload_tag: 8,
    },
    KnownEventGroup {
        group: "characterUltimateUsed",
        word_count: 1,
        payload_name: "EReplayEventGroup::CharacterUltimateUsed",
        payload_tag: 11,
    },
    KnownEventGroup {
        group: "roundStarted",
        word_count: 1,
        payload_name: "EReplayEventGroup::RoundStart",
        payload_tag: 2,
    },
    KnownEventGroup {
        group: "switchTeams",
        word_count: 1,
        payload_name: "EReplayEventGroup::SwitchTeams",
        payload_tag: 3,
    },
    KnownEventGroup {
        group: "spikePlanted",
        word_count: 0,
        payload_name: "EReplayEventGroup::SpikePlanted",
        payload_tag: 4,
    },
    KnownEventGroup {
        group: "spikeDefused",
        word_count: 0,
        payload_name: "EReplayEventGroup::SpikeDefused",
        payload_tag: 5,
    },
    KnownEventGroup {
        group: "spikeExploded",
        word_count: 0,
        payload_name: "EReplayEventGroup::SpikeExploded",
        payload_tag: 6,
    },
];

/// A `while` loop over bytes because the accessors are `const fn`: on MSRV 1.86
/// neither iterators nor `==` on `&str`/`&[u8]` are const.
const fn known_event_group(group: &str) -> Option<KnownEventGroup> {
    let wanted = group.as_bytes();
    let mut index = 0;
    while index < KNOWN_EVENT_GROUPS.len() {
        let entry = KNOWN_EVENT_GROUPS[index];
        if bytes_equal(entry.group.as_bytes(), wanted) {
            return Some(entry);
        }
        index += 1;
    }
    None
}

const fn bytes_equal(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut index = 0;
    while index < left.len() {
        if left[index] != right[index] {
            return false;
        }
        index += 1;
    }
    true
}

/// Measured word count for a fixed-word group, including `Some(0)` for spikes.
/// Other layouts, including bookmarks, return `None`.
#[must_use]
pub const fn known_event_word_count(group: &str) -> Option<usize> {
    match known_event_group(group) {
        Some(entry) => Some(entry.word_count),
        None => None,
    }
}

/// The public enum-name FString measured for a known Event group. Requiring it
/// keeps an arbitrary payload string out of a searchable column.
#[must_use]
pub const fn known_event_payload_name(group: &str) -> Option<&'static str> {
    match known_event_group(group) {
        Some(entry) => Some(entry.payload_name),
        None => None,
    }
}

/// The group tag measured for a known Event group, so an enum reorder fails
/// closed instead of publishing a stale tag.
#[must_use]
pub const fn known_event_payload_tag(group: &str) -> Option<u32> {
    match known_event_group(group) {
        Some(entry) => Some(entry.payload_tag),
        None => None,
    }
}

/// Bound for [`event_payload_seconds_matches_time`]: the largest
/// `|seconds * 1000 - Time1|` over the corpus is 0.999878 ms, the integer-ms
/// quantisation; 1.001 adds float noise.
pub const EVENT_PAYLOAD_TIME_TOLERANCE_MS: f64 = 1.001;

/// Whether the inner payload's seconds value agrees with the Event chunk's
/// integer millisecond time; a stale offset or a non-finite value does not.
#[must_use]
pub fn event_payload_seconds_matches_time(time_ms: u32, seconds: f32) -> bool {
    seconds.is_finite()
        && (f64::from(seconds) * 1000.0 - f64::from(time_ms)).abs()
            <= EVENT_PAYLOAD_TIME_TOLERANCE_MS
}

/// Parse an Event chunk's inner payload with an established word count. `None`
/// if the count runs past the payload, a primitive is malformed, or bytes are
/// left over, so a changed arity cannot yield values read out of the FString.
#[must_use]
pub fn parse_event_payload(payload: &[u8], word_count: usize) -> Option<EventPayload> {
    parse_payload(payload, word_count, EventValidation::Layout)
}

fn parse_payload(payload: &[u8], word_count: usize, mode: EventValidation) -> Option<EventPayload> {
    // tag + words + FString length + f32, checked before allocating `words`.
    let fixed_bytes = 12usize.checked_add(word_count.checked_mul(4)?)?;
    if fixed_bytes > payload.len() {
        return None;
    }

    let mut reader = BitReader::new(payload);
    let tag = reader.read_u32().ok()?;
    let mut words = Vec::with_capacity(word_count);
    for _ in 0..word_count {
        words.push(reader.read_u32().ok()?);
    }
    let name = match mode {
        EventValidation::Strict => reader.read_terminated_fstring(MAX_ARCHIVE_FSTRING_BYTES),
        EventValidation::Layout => reader.read_fstring(MAX_ARCHIVE_FSTRING_BYTES),
    }
    .ok()?;
    let seconds = reader.read_f32().ok()?;
    if !reader.at_end() {
        return None;
    }

    Some(EventPayload {
        tag,
        words,
        name,
        seconds,
    })
}

/// Parse a fixed-word payload if its arity, tag and enum name all match.
#[must_use]
pub fn parse_known_event_payload(group: &str, payload: &[u8]) -> Option<EventPayload> {
    parse_known_payload(known_event_group(group)?, payload, EventValidation::Layout)
}

fn parse_known_payload(
    known: KnownEventGroup,
    payload: &[u8],
    mode: EventValidation,
) -> Option<EventPayload> {
    let parsed = parse_payload(payload, known.word_count, mode)?;
    (parsed.name == known.payload_name && parsed.tag == known.payload_tag).then_some(parsed)
}

/// How much of an Event chunk [`validate_known_event`] checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventValidation {
    /// The payload layout and its seconds only: the checks the export's
    /// `events` table counts as `event_layout_mismatches` and
    /// `event_payload_unknown_groups`.
    Layout,
    /// Also the chunk's own framing: the declared size equals the payload,
    /// no bytes follow it, and the enum-name FString is NUL-terminated.
    Strict,
}

/// Why [`validate_known_event`] refused a chunk, in the order it is checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum EventValidationError {
    /// [`EventValidation::Strict`]: `size_in_bytes` is not the payload length.
    PayloadSize,
    /// [`EventValidation::Strict`]: bytes follow the declared payload.
    TrailingBytes,
    /// The group is outside the fixed-word layouts in [`KNOWN_EVENT_GROUPS`].
    UnknownGroup,
    /// The payload does not consume exactly under the group's word count, tag
    /// and enum name (or, in strict mode, its name is not NUL-terminated).
    Layout,
    /// The payload's seconds do not match the chunk's `time1`.
    Time,
}

/// Validate one fixed-word payload. This check is shared by the export
/// (`Layout`, which counts a refusal and keeps the chunk) and the gameplay
/// projection (`Strict`, which refuses it). `Strict` is `Layout` plus the
/// framing checks, which run first: a chunk failing both reports its framing,
/// and a chunk `Strict` accepts is accepted by `Layout` with the same payload.
///
/// # Errors
///
/// [`EventValidationError`] naming the first check the chunk fails.
pub fn validate_known_event(
    event: &EventChunk<'_>,
    mode: EventValidation,
) -> Result<EventPayload, EventValidationError> {
    if mode == EventValidation::Strict {
        if usize::try_from(event.size_in_bytes).ok() != Some(event.payload.len()) {
            return Err(EventValidationError::PayloadSize);
        }
        if event.trailing_bytes != 0 {
            return Err(EventValidationError::TrailingBytes);
        }
    }
    let known = known_event_group(&event.group).ok_or(EventValidationError::UnknownGroup)?;
    let payload =
        parse_known_payload(known, event.payload, mode).ok_or(EventValidationError::Layout)?;
    if !event_payload_seconds_matches_time(event.time1, payload.seconds) {
        return Err(EventValidationError::Time);
    }
    Ok(payload)
}

/// Parse an Event chunk: the region `data[chunk.data_offset .. + chunk.size_in_bytes]`
/// of a [`RawChunk`](crate::RawChunk) of type [`ChunkType::Event`](crate::ChunkType::Event).
///
/// # Errors
///
/// [`ContainerError::FString`] if a string runs past the chunk,
/// [`ContainerError::Truncated`] if another field or the payload does, and
/// [`ContainerError::InvalidEventPayloadSize`] if `SizeInBytes` is negative.
pub fn parse_event_chunk(payload: &[u8]) -> Result<EventChunk<'_>, ContainerError> {
    let mut reader = BitReader::new(payload);

    let id = read_fstring(&mut reader, "event id", MAX_ARCHIVE_FSTRING_BYTES)?;
    let group = read_fstring(&mut reader, "event group", MAX_ARCHIVE_FSTRING_BYTES)?;
    let metadata = read_fstring(&mut reader, "event metadata", MAX_ARCHIVE_FSTRING_BYTES)?;
    let time1 = read_u32(&mut reader, "event time1")?;
    let time2 = read_u32(&mut reader, "event time2")?;
    let size_in_bytes = read_i32(&mut reader, "event payload size")?;

    let body = declared_range(
        payload.len(),
        &reader,
        size_in_bytes,
        |size| ContainerError::InvalidEventPayloadSize { size },
        "event payload",
    )?;

    Ok(EventChunk {
        id,
        group,
        metadata,
        time1,
        time2,
        size_in_bytes,
        trailing_bytes: payload.len() - body.end,
        payload: &payload[body],
    })
}
