#![forbid(unsafe_code)]

//! Events and checkpoints share a three-string envelope. A checkpoint can
//! additionally be indexed without touching its (possibly large) archive.

use crate::metadata::release;
use crate::wire::{Fields, Prefix};
use crate::{ContainerError as Error, ContainerReadError as ReadError};
use std::io::{self, Read};
use std::ops::Range;
use vrf_base::MAX_ARCHIVE_FSTRING_BYTES;

/// The outer event fields and a borrow of exactly the declared payload.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct EventChunk<'a> {
    pub id: String,
    pub group: String,
    pub metadata: String,
    pub time1: u32,
    pub time2: u32,
    pub size_in_bytes: i32,
    pub payload: &'a [u8],
    pub trailing_bytes: usize,
}

/// A snapshot label and its exact archive. The frame clock is inside the archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckpointChunk<'a> {
    pub id: String,
    pub group: String,
    pub metadata: String,
    pub time1: u32,
    pub time2: u32,
    pub size_in_bytes: i32,
    pub archive: &'a [u8],
    pub trailing_bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CheckpointHeader {
    pub id: String,
    pub group: String,
    pub metadata: String,
    pub time1: u32,
    pub time2: u32,
    /// Relative to the start of the checkpoint chunk payload.
    pub archive: Range<usize>,
    pub trailing_bytes: usize,
}

struct Layout {
    id: &'static str,
    group: &'static str,
    metadata: &'static str,
    start: &'static str,
    end: &'static str,
    size: &'static str,
    body: &'static str,
    bad_size: fn(i32) -> Error,
}

const EVENT: Layout = Layout {
    id: "event id",
    group: "event group",
    metadata: "event metadata",
    start: "event time1",
    end: "event time2",
    size: "event payload size",
    body: "event payload",
    bad_size: |size| Error::InvalidEventPayloadSize { size },
};

const CHECKPOINT: Layout = Layout {
    id: "checkpoint id",
    group: "checkpoint group",
    metadata: "checkpoint metadata",
    start: "checkpoint time1",
    end: "checkpoint time2",
    size: "checkpoint archive size",
    body: "checkpoint archive",
    bad_size: |size| Error::InvalidCheckpointArchiveSize { size },
};

struct Envelope {
    group: String,
    metadata: String,
    time1: u32,
    time2: u32,
    range: Range<usize>,
    trailing_bytes: usize,
}

impl Layout {
    fn parse(
        &self,
        prefix: &[u8],
        total: usize,
    ) -> Result<(String, Envelope), (Option<String>, Error)> {
        let mut fields = Fields::new(prefix);
        let id = fields.text(self.id).map_err(|e| (None, e))?;
        match self.after_id(&mut fields, total) {
            Ok(value) => Ok((id, value)),
            Err(e) => Err((Some(id), e)),
        }
    }

    fn after_id(&self, f: &mut Fields<'_>, total: usize) -> Result<Envelope, Error> {
        let group = f.text(self.group)?;
        let metadata = f.text(self.metadata)?;
        let time1 = f.word(self.start)?;
        let time2 = f.word(self.end)?;
        let declared = f.word(self.size)? as i32;
        let needed = usize::try_from(declared).map_err(|_| (self.bad_size)(declared))?;
        let available = total - f.used();
        let trailing_bytes = available.checked_sub(needed).ok_or(Error::Truncated {
            context: self.body,
            needed,
            available,
        })?;
        Ok(Envelope {
            group,
            metadata,
            time1,
            time2,
            range: f.used()..total - trailing_bytes,
            trailing_bytes,
        })
    }
}

pub fn parse_event_chunk(bytes: &[u8]) -> Result<EventChunk<'_>, Error> {
    let (id, e) = EVENT
        .parse(bytes, bytes.len())
        .map_err(|(_, error)| error)?;
    Ok(EventChunk {
        id,
        group: e.group,
        metadata: e.metadata,
        time1: e.time1,
        time2: e.time2,
        size_in_bytes: e.range.len() as i32,
        payload: &bytes[e.range],
        trailing_bytes: e.trailing_bytes,
    })
}

pub fn parse_checkpoint_chunk(bytes: &[u8]) -> Result<CheckpointChunk<'_>, Error> {
    parse_checkpoint_chunk_with_id(bytes).map_err(|(_, e)| e)
}

/// A structural failure after the first complete string retains the parsed ID.
pub fn parse_checkpoint_chunk_with_id(
    bytes: &[u8],
) -> Result<CheckpointChunk<'_>, (Option<String>, Error)> {
    let (id, e) = CHECKPOINT.parse(bytes, bytes.len())?;
    Ok(CheckpointChunk {
        id,
        group: e.group,
        metadata: e.metadata,
        time1: e.time1,
        time2: e.time2,
        size_in_bytes: e.range.len() as i32,
        archive: &bytes[e.range],
        trailing_bytes: e.trailing_bytes,
    })
}

fn checkpoint_prefix(input: impl Read) -> io::Result<Vec<u8>> {
    let mut prefix = Prefix::new(input);
    for _ in 0..3 {
        if !prefix.pull(4)? || !prefix.string_body(MAX_ARCHIVE_FSTRING_BYTES)? {
            return Ok(prefix.bytes);
        }
    }
    prefix.pull(12)?;
    Ok(prefix.bytes)
}

/// The supplied size must have been checked against the file extent. On
/// success the input is at the start of the archive. I/O failures while
/// reading the prefix have no ID because validation has yet to begin.
pub fn read_checkpoint_header_with_id(
    reader: impl Read,
    size: usize,
) -> Result<CheckpointHeader, (Option<String>, ReadError)> {
    let prefix =
        checkpoint_prefix(reader.take(size as u64)).map_err(|e| (None, ReadError::Io(e)))?;
    let (id, e) = CHECKPOINT
        .parse(&prefix, size)
        .map_err(|(id, e)| (id, e.into()))?;
    Ok(CheckpointHeader {
        id,
        group: e.group,
        metadata: e.metadata,
        time1: e.time1,
        time2: e.time2,
        archive: e.range,
        trailing_bytes: e.trailing_bytes,
    })
}

/// A verified header claim, separate from the physical file-order counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct CheckpointPosition {
    pub checkpoint_index: u32,
    pub replay_data_count: u32,
    pub time_ms: u32,
    pub archive_size: u32,
}

impl CheckpointPosition {
    pub fn matches_order(self, checkpoint_index: u32, replay_data_count: u64) -> bool {
        self.checkpoint_index == checkpoint_index
            && u64::from(self.replay_data_count) == replay_data_count
    }

    fn parse(
        branch: &str,
        id: &str,
        group: &str,
        metadata: &str,
        clocks: [u32; 2],
        size: usize,
        trailing: usize,
    ) -> Option<Self> {
        release(branch)?;
        if trailing != 0
            || clocks[0] != clocks[1]
            || group != "checkpoint"
            || !(4..=i32::MAX as usize).contains(&size)
        {
            return None;
        }
        let checkpoint_index = decimal(id.strip_prefix("checkpoint")?)?;
        let replay_data_count = decimal(metadata)?;
        (checkpoint_index.checked_add(1)? == replay_data_count).then_some(Self {
            checkpoint_index,
            replay_data_count,
            time_ms: clocks[0],
            archive_size: size as u32,
        })
    }
}

/// Decimal ASCII with no sign or redundant leading zeros.
pub(crate) fn decimal(s: &str) -> Option<u32> {
    if s.len() > 10
        || (s.len() > 1 && s.starts_with('0'))
        || !s.as_bytes().first()?.is_ascii_digit()
    {
        return None;
    }
    s.parse().ok()
}

impl CheckpointHeader {
    pub fn position(&self, branch: &str) -> Option<CheckpointPosition> {
        CheckpointPosition::parse(
            branch,
            &self.id,
            &self.group,
            &self.metadata,
            [self.time1, self.time2],
            self.archive.end.checked_sub(self.archive.start)?,
            self.trailing_bytes,
        )
    }
}

impl CheckpointChunk<'_> {
    pub fn position(&self, branch: &str) -> Option<CheckpointPosition> {
        if usize::try_from(self.size_in_bytes).ok()? != self.archive.len() {
            return None;
        }
        CheckpointPosition::parse(
            branch,
            &self.id,
            &self.group,
            &self.metadata,
            [self.time1, self.time2],
            self.archive.len(),
            self.trailing_bytes,
        )
    }
}
