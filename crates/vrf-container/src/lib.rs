//! `.vrf` container parser: replay info, header, chunk stream, and Oodle decompression.
//!
//! A `.vrf` file is Unreal Engine's local-file replay format: a fixed replay
//! info section (file magic `0x43F4EFDD`, legacy file version 7, custom
//! versions, summary), then chunks of `u32` type, `i32` size and payload. The
//! Header chunk comes first; ReplayData, Checkpoint and Event chunks follow,
//! their payloads possibly Oodle-compressed.
//!
//! [`parse_preamble`] reads the info and the Header chunk and returns the offset
//! where the chunk stream resumes; [`ChunkIterator`] walks it lazily from there.
//! [`decompress_replay_data_with_trailing`] inflates a ReplayData chunk, and
//! `parse_event_chunk` and `parse_checkpoint_chunk` read the other two kinds.
//! [`read_replay_data`] accepts a bounded payload length and streams the
//! archive from an I/O source with the same framing and unread-byte checks.
//!
//! # Cargo features
//!
//! All are on by default; each turns off a section of the format a given
//! consumer may never touch.
//!
//! | Feature | Turns off |
//! |---------|-----------|
//! | `oodle` | The `oozextract` dependency. Plaintext chunks still parse; a compressed archive reports [`ContainerError::OodleUnsupported`] |
//! | `event` | `parse_event_chunk` and `EventChunk` |
//! | `checkpoint` | `parse_checkpoint_chunk`, `parse_checkpoint_chunk_with_id`, `decompress_checkpoint`, `decompress_checkpoint_into`, `decompress_checkpoint_with_trailing`, `CheckpointChunk`, `read_checkpoint_header_with_id` and `CheckpointHeader` |
//!
//! Info, header and chunk iteration are never gated: nothing can be read without them.

#![forbid(unsafe_code)]

mod chunk;
mod error;
mod header;
mod info;
mod io;
mod limits;
#[cfg(any(feature = "checkpoint", feature = "event"))]
mod measured;
mod oodle;
mod preamble;

#[cfg(feature = "checkpoint")]
mod checkpoint;
#[cfg(feature = "event")]
mod event;

pub use chunk::{ChunkIterator, ChunkType, RawChunk, read_chunk_header};
pub use error::{ContainerError, ContainerReadError};
pub use header::{ReplayHeader, ReplayVersion};
pub use info::ReplayInfo;
pub use limits::{FILE_MAGIC, MAX_ENCODED_CHUNK_SIZE};
pub use oodle::{
    ReplayDataMeta, decompress_replay_data, decompress_replay_data_into,
    decompress_replay_data_with_trailing, parse_replay_data_meta, read_replay_data,
    read_replay_data_into,
};
pub use preamble::{Preamble, PreambleReadError, parse_preamble, read_preamble};

#[cfg(feature = "checkpoint")]
pub use checkpoint::{
    CheckpointChunk, CheckpointHeader, CheckpointPosition, decompress_checkpoint,
    decompress_checkpoint_into, decompress_checkpoint_with_trailing, parse_checkpoint_chunk,
    parse_checkpoint_chunk_with_id, read_checkpoint_header_with_id,
};
#[cfg(feature = "event")]
pub use event::{
    EVENT_PAYLOAD_TIME_TOLERANCE_MS, EventChunk, EventKind, EventObservation,
    EventObservationError, EventPayload, EventTimeline, EventValidation, EventValidationError,
    KNOWN_EVENT_GROUPS, KnownEventGroup, event_payload_seconds_matches_time,
    known_event_payload_name, known_event_payload_tag, known_event_word_count,
    measured_event_group, parse_event_chunk, parse_event_payload, parse_known_event_payload,
    validate_known_event,
};

#[cfg(test)]
mod tests;
