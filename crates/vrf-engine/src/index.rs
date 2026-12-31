#![forbid(unsafe_code)]

//! A compact directory of independent snapshot envelopes. Only an explicit
//! read inflates a body. No schema, channel or row survives into a retry.

use crate::source::{AllocationError, Source, at_checkpoint, seek_to};
use crate::walk::{Snapshot, Target};
use crate::{
    CheckpointEvent, CheckpointSummary, Fault, Preamble, ReadError, ReadOptions, ReplayFile,
};
use std::fs::File;
use std::io;
use std::ops::RangeBounds;
use std::path::Path;
use vrf_container::{ChunkType, InflateContext, read_checkpoint_header_with_id, read_chunk_header};
use vrf_net::Transform;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct CheckpointLocation {
    pub checkpoint_index: u32,
    /// Absolute offset of the outer chunk header.
    pub chunk_offset: u64,
    pub payload_size_bytes: u32,
    pub archive_size_bytes: u32,
    pub time1: u32,
    pub time2: u32,
}

pub struct CheckpointReader {
    file: File,
    len: u64,
    metadata: Preamble,
    entries: Vec<CheckpointLocation>,
    scratch: Vec<u8>,
}

impl std::fmt::Debug for CheckpointReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CheckpointReader")
            .field("checkpoints", &self.entries.len())
            .field("file_bytes", &self.len)
            .finish_non_exhaustive()
    }
}

impl CheckpointReader {
    pub const DEFAULT_LIMIT: usize = 1 << 20;

    pub fn open(path: impl AsRef<Path>) -> Result<Self, Fault> {
        Self::open_with_limit(path, Self::DEFAULT_LIMIT)
    }

    /// Index in file order. A zero limit permits only files without snapshots.
    /// The branch and all frame/codec data remain unchecked until [Self::read].
    pub fn open_with_limit(path: impl AsRef<Path>, limit: usize) -> Result<Self, Fault> {
        let replay = ReplayFile::open(path)?;
        let mut file = replay.file;
        let metadata = std::sync::Arc::unwrap_or_clone(replay.metadata);
        let len = replay.len;
        let mut offset = metadata.remaining_offset as u64;
        let mut entries = Vec::new();
        while let Some((kind, size)) = read_chunk_header(&mut file, len.saturating_sub(offset))? {
            if kind == ChunkType::Checkpoint {
                if entries.len() >= limit {
                    return Err(Fault::CheckpointIndexLimit { limit });
                }
                let index = u32::try_from(entries.len())
                    .map_err(|_| io::Error::other("too many checkpoint chunks to index"))?;
                let header = read_checkpoint_header_with_id(&mut file, size)
                    .map_err(|(id, err)| at_checkpoint(index, id.as_deref(), err))?;
                entries
                    .try_reserve(1)
                    .map_err(|err| AllocationError::Index(err).into_io())?;
                entries.push(CheckpointLocation {
                    checkpoint_index: index,
                    chunk_offset: offset,
                    payload_size_bytes: size as u32,
                    archive_size_bytes: header.archive.len() as u32,
                    time1: header.time1,
                    time2: header.time2,
                });
            }
            offset += 8 + size as u64;
            seek_to(&mut file, offset)?;
        }
        if file.metadata()?.len() != len {
            return Err(io::Error::other("replay length changed while reading").into());
        }
        Ok(Self {
            file,
            len,
            metadata,
            entries,
            scratch: Vec::new(),
        })
    }

    pub fn metadata(&self) -> &Preamble {
        &self.metadata
    }
    pub fn checkpoints(&self) -> &[CheckpointLocation] {
        &self.entries
    }

    /// Largest eligible time1, preferring the last physical occurrence.
    pub fn at_or_before(&self, time_ms: u32) -> Option<CheckpointLocation> {
        self.in_window(..=time_ms).max_by_key(|entry| entry.time1)
    }

    /// Smallest eligible time1, preferring the first physical occurrence.
    pub fn at_or_after(&self, time_ms: u32) -> Option<CheckpointLocation> {
        self.in_window(time_ms..).min_by_key(|entry| entry.time1)
    }

    /// Filter by time1 while retaining the original order, even for regressions.
    pub fn in_window(
        &self,
        times: impl RangeBounds<u32>,
    ) -> impl DoubleEndedIterator<Item = CheckpointLocation> {
        self.entries
            .iter()
            .copied()
            .filter(move |entry| times.contains(&entry.time1))
    }

    /// Decode a single original ordinal with local field offsets. This explicit
    /// operation ignores the sequential checkpoint policy and can be retried.
    pub fn read<E>(
        &mut self,
        index: u32,
        options: ReadOptions,
        mut visit: impl FnMut(CheckpointEvent<'_>) -> Result<(), E>,
    ) -> Result<CheckpointSummary, ReadError<E>> {
        let entry = self
            .entries
            .get(index as usize)
            .ok_or(Fault::CheckpointIndex {
                index,
                count: self.entries.len(),
            })?;
        let build = Transform::require(&self.metadata.header.replay_version.branch)
            .map_err(Fault::from)?
            .build();
        let changed = || io::Error::other("replay changed since checkpoint indexing");
        if self.file.metadata()?.len() != self.len {
            return Err(changed().into());
        }
        seek_to(&mut self.file, entry.chunk_offset)?;
        let mut input = Source::file(&mut self.file, self.len, entry.chunk_offset);
        let size = entry.payload_size_bytes as usize;
        if input.next()? != Some((ChunkType::Checkpoint, size)) {
            return Err(changed().into());
        }
        let info = &self.metadata.info;
        let context = InflateContext::checkpoint(info.compressed, info.encrypted);
        let (metadata, archive) = input.checkpoint(size, index, context, &mut self.scratch)?;
        if (metadata.time1, metadata.time2, metadata.archive_size_bytes)
            != (
                entry.time1,
                entry.time2,
                u64::from(entry.archive_size_bytes),
            )
        {
            return Err(changed().into());
        }
        let mut snapshot = Snapshot {
            build,
            flags: self.metadata.header.flags,
            options,
            metadata,
            field_offset: 0,
        };
        let mut target = Target::Indexed(&mut visit);
        let (tables, stream) = snapshot.decode(archive, &mut target, Default::default())?;
        snapshot.complete(tables, stream, &mut target)
    }
}
