//! Direct reads of independent snapshots. Retain only the fixed-size
//! locations from the header scan and reuse both buffers across seeks.

use std::io::{self, Seek, SeekFrom};
use std::path::Path;

use vrf_container::{ChunkType, Preamble, read_checkpoint_header_with_id};

use super::{FileChunks, FileInput, read_error};
use crate::checkpoints::{CheckpointEvent, CheckpointSummary, CheckpointTotals};
use crate::error::CliError;
use crate::pass::Replay;
use crate::reader::{ReadError, ReadOptions, read_checkpoint, with_consumer_error};

/// The location and wire times of one checkpoint in the open file.
/// Times need not be unique or sorted. The ordinal always follows file order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct CheckpointLocation {
    /// Zero-based snapshot ordinal, independent of the textual ID.
    pub checkpoint_index: u32,
    /// Absolute offset of the outer eight-byte chunk header.
    pub chunk_offset: u64,
    /// Declared chunk body size, including metadata and trailing bytes.
    pub payload_size_bytes: u32,
    /// Declared archive size, without the checkpoint metadata or trailer.
    pub archive_size_bytes: u32,
    /// First transmitted header time in milliseconds.
    pub time1: u32,
    /// Second transmitted header time, kept independently.
    pub time2: u32,
}

/// Seek among full file-backed snapshots without decoding ReplayData.
///
/// Keep the file unchanged until this reader is dropped. As with
/// [`crate::ReplayReader::read_path`], a same-length rewrite may go undetected.
/// Each successful read has a fresh schema cache and NetGUID namespace.
/// No state is interpolated or carried forward to a requested instant.
///
/// ```no_run
/// use std::convert::Infallible;
/// use vrfkit::{CheckpointReader, ReadOptions};
///
/// let mut replay = CheckpointReader::open("match.vrf")?;
/// if let Some(location) = replay.at_or_before(90_000) {
///     let summary = replay.read(location.checkpoint_index, ReadOptions::default(),
///                               |_| Ok::<(), Infallible>(()))?;
///     println!("{} fields at {} ms", summary.field_rows, location.time1);
/// }
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct CheckpointReader {
    preamble: Preamble,
    file: FileChunks,
    locations: Vec<CheckpointLocation>,
    payload: Vec<u8>,
    plain: Vec<u8>,
}

impl CheckpointReader {
    /// Index limit used by [`Self::open`]. This is a memory policy for
    /// random access only. Sequential reads retain no index.
    pub const DEFAULT_LIMIT: usize = 1 << 20;

    /// Read the preamble, validate the outer chunk extents, and index each
    /// checkpoint's header. This does not validate or decompress archives,
    /// Event bodies, ReplayData, or the replay branch.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, CliError> {
        Self::open_with_limit(path, Self::DEFAULT_LIMIT)
    }

    /// Like [`Self::open`] with an explicit maximum number of index entries.
    /// Zero permits only files without snapshots. Only one checkpoint
    /// header's variable-length text is live at a time during indexing.
    pub fn open_with_limit(path: impl AsRef<Path>, limit: usize) -> Result<Self, CliError> {
        let (preamble, input) = FileInput::open(path.as_ref())?;
        let mut file = input.main;
        let mut locations = Vec::new();
        while let Some((kind, size)) = file.next_header()? {
            if kind == ChunkType::Checkpoint {
                if locations.len() >= limit {
                    return Err(CliError::CheckpointIndexLimit { limit });
                }
                let checkpoint_index = u32::try_from(locations.len()).map_err(|_| {
                    CliError::Usage("too many checkpoint chunks to index".to_owned())
                })?;
                let header = read_checkpoint_header_with_id(&mut file.file, size)
                    .map_err(|(id, error)| read_error(error).in_checkpoint(checkpoint_index, id))?;
                locations.try_reserve(1).map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::OutOfMemory,
                        "cannot reserve checkpoint index entry",
                    )
                })?;
                locations.push(CheckpointLocation {
                    checkpoint_index,
                    chunk_offset: file.position - size as u64 - 8,
                    payload_size_bytes: size as u32,
                    archive_size_bytes: header.archive.len() as u32,
                    time1: header.time1,
                    time2: header.time2,
                });
            }
            file.skip_payload(size)?;
        }
        Ok(Self {
            preamble,
            file,
            locations,
            payload: Vec::new(),
            plain: Vec::new(),
        })
    }

    /// Metadata from the original preamble.
    #[must_use]
    pub fn metadata(&self) -> &Preamble {
        &self.preamble
    }

    /// All indexed snapshots, including ties, in their original order.
    #[must_use]
    pub fn checkpoints(&self) -> &[CheckpointLocation] {
        &self.locations
    }

    /// Largest transmitted `time1` no later than `time_ms`. Break ties in
    /// favor of the later file ordinal. Returns `None` before the first time.
    #[must_use]
    pub fn at_or_before(&self, time_ms: u32) -> Option<CheckpointLocation> {
        self.in_window(..=time_ms)
            .max_by_key(|c| (c.time1, c.checkpoint_index))
    }

    /// Smallest header `time1` at or after `time_ms`, breaking ties by
    /// earliest file ordinal. Actual frame times require [`Self::read`].
    #[must_use]
    pub fn at_or_after(&self, time_ms: u32) -> Option<CheckpointLocation> {
        self.in_window(time_ms..)
            .min_by_key(|c| (c.time1, c.checkpoint_index))
    }

    /// Select by header `time1` in milliseconds. Preserve file order and ties.
    /// The index can be queried without decoding any snapshot.
    pub fn in_window(
        &self,
        times: impl std::ops::RangeBounds<u32>,
    ) -> impl DoubleEndedIterator<Item = CheckpointLocation> {
        self.locations
            .iter()
            .filter(move |c| times.contains(&c.time1))
            .copied()
    }

    /// Read exactly one indexed checkpoint. Calls can be repeated in any order,
    /// including after an earlier callback or archive failure. This explicit
    /// operation always decodes a snapshot. The `checkpoints` flag controls
    /// only [`crate::ReplayReader`] stream traversal. All other options apply.
    ///
    /// Callback order and error precedence match a sequential checkpoint read.
    /// Field ranges in block rows are local to this one snapshot, starting at
    /// zero. Its identity retains the original file ordinal. All observations
    /// remain provisional until the call returns successfully.
    pub fn read<E>(
        &mut self,
        index: u32,
        options: ReadOptions,
        mut consumer: impl FnMut(CheckpointEvent<'_>) -> Result<(), E>,
    ) -> Result<CheckpointSummary, ReadError<E>> {
        let location = *self
            .locations
            .get(index as usize)
            .ok_or(CliError::CheckpointIndex {
                index,
                count: self.locations.len(),
            })?;
        let replay = Replay::new(&self.preamble);
        let scope = CheckpointTotals {
            chunks: index.into(),
            ..Default::default()
        };
        with_consumer_error(|stop| {
            read_checkpoint(
                || self.file.indexed_payload(location, &mut self.payload),
                &replay,
                options,
                &scope,
                &mut self.plain,
                |event| {
                    if let CheckpointEvent::Metadata(meta) = &event {
                        if meta.time1 != location.time1
                            || meta.time2 != location.time2
                            || meta.archive_size_bytes != u64::from(location.archive_size_bytes)
                        {
                            return Err(changed());
                        }
                    }
                    consumer(event).map_err(&mut *stop)
                },
            )
        })
    }
}

impl FileChunks {
    fn indexed_payload<'a>(
        &mut self,
        location: CheckpointLocation,
        buf: &'a mut Vec<u8>,
    ) -> Result<&'a [u8], CliError> {
        self.file.seek(SeekFrom::Start(location.chunk_offset))?;
        self.position = location.chunk_offset;
        let size = location.payload_size_bytes as usize;
        if self.file.metadata()?.len() != self.len
            || self.next_header()? != Some((ChunkType::Checkpoint, size))
        {
            return Err(changed());
        }
        self.read_payload(size, buf)
    }
}

impl std::fmt::Debug for CheckpointReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CheckpointReader")
            .field("checkpoints", &self.locations.len())
            .field("file_bytes", &self.file.len)
            .finish_non_exhaustive()
    }
}

fn changed() -> CliError {
    io::Error::other("replay changed since checkpoint indexing").into()
}
