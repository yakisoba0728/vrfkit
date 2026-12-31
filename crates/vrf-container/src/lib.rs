#![forbid(unsafe_code)]

//! Structural decoding for VALORANT local replays.
//!
//! [preamble] parses borrowed input. [read_preamble] consumes exactly one
//! preamble on a forward-only stream. [read_preamble_seek] additionally
//! rewinds and checks the declared file extent. Walk subsequent chunks with
//! [ChunkIter], [ChunkReader] or [read_chunk_header].
//!
//! Event observations and checkpoint indexing are always available.
//! The default oodle feature enables compressed archives. [MermaidPolicy]
//! chooses checked dictionary history or strict wire resets.

mod archive;
mod chunk;
#[cfg(feature = "oodle")]
mod codec;
mod envelope;
mod error;
mod event;
mod metadata;
mod preamble;
mod wire;

pub use archive::{
    InflateContext, Inflated, MAX_CHUNK_SIZE, MAX_ENCODED_CHUNK_SIZE, MermaidPolicy,
    ReplayDataMeta, decompress_checkpoint, decompress_checkpoint_into,
    decompress_checkpoint_with_trailing, decompress_replay_data, decompress_replay_data_into,
    decompress_replay_data_with_trailing, parse_replay_data_meta, read_checkpoint_into,
    read_replay_data, read_replay_data_into,
};
#[cfg(feature = "oodle")]
pub use archive::{
    inflate, inflate_reader, inflate_reader_with_policy, inflate_seek, inflate_seek_with_policy,
    inflate_with_policy,
};

pub use chunk::{
    ChunkHeader, ChunkIter, ChunkReader, ChunkType, RawChunk, header, read_chunk_header,
};
pub use envelope::{
    CheckpointChunk, CheckpointHeader, CheckpointPosition, EventChunk, parse_checkpoint_chunk,
    parse_checkpoint_chunk_with_id, parse_event_chunk, read_checkpoint_header_with_id,
};
pub use error::{ContainerError, ContainerReadError};
pub use event::{
    EVENT_PAYLOAD_TIME_TOLERANCE_MS, EventKind, EventObservation, EventObservationError,
    EventPayload, EventTimeline, EventValidation, EventValidationError, KNOWN_EVENT_GROUPS,
    KnownEventGroup, event_payload_seconds_matches_time, known_event_payload_name,
    known_event_payload_tag, known_event_word_count, measured_event_group, parse_event_payload,
    parse_known_event_payload, validate_known_event,
};
pub use metadata::{
    FILE_MAGIC, NETWORK_MAGIC, ReplayHeader, ReplayInfo, ReplayVersion, parse_replay_header,
    parse_replay_info,
};
pub use preamble::{
    MAX_HEADER_CHUNK_BYTES, Preamble, preamble, read_preamble, read_preamble_seek,
    read_preamble_seek_with_limit,
};

pub use chunk::ChunkIter as ChunkIterator;
pub use error::ContainerReadError as PreambleReadError;
pub use preamble::preamble as parse_preamble;
