#![forbid(unsafe_code)]

//! Opt-in, inclusive replay-clock windows. Indexing never inflates an archive.
//! A seek seeds one replication stream from the latest eligible snapshot and
//! processes the overlapping ReplayData chunks in physical order. Packet and
//! bunch ordinals are local to this stream (including the snapshot prefix).
//!
//! This relies on ordered data bounds and a snapshot at the start of each
//! independently seekable chunk. A missing intermediate snapshot can leave
//! updates in skipped chunks unavailable. Use [crate::ReplayReader] when
//! complete history or global packet coordinates are needed.
//!
//! For one round, pass its known clock bounds. Checkpoint ordinals need
//! not correspond to round numbers.
//!
//! ```
//! #![forbid(unsafe_code)]
//! use std::convert::Infallible;
//! use vrf_engine::{ReplayEvent, seek::{read_interval, TimeInterval}};
//!
//! # let bytes = vrf_testkit::replay_preamble();
//! let window = TimeInterval { start_ms: 120_000, end_ms: 145_000 };
//! let mut moves = 0;
//! let summary = read_interval(&bytes, window, &mut |event: ReplayEvent<'_>| {
//!     if let ReplayEvent::Records(rows) = event {
//!         moves += rows.movement_count;
//!     }
//!     Ok::<_, Infallible>(())
//! })?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use crate::packet::{Decoder, Mode};
use crate::source::{Source, at_checkpoint, seek_to};
use crate::walk::Target;
use crate::{Fault, Preamble, ReadError, ReadOptions, ReplayEvent, ReplayVisitor};
use std::io::{self, Cursor, Read, Seek, SeekFrom};
use vrf_container::{
    ChunkType, InflateContext, parse_event_chunk, parse_replay_data_meta,
    read_checkpoint_header_with_id, read_chunk_header, read_preamble_seek,
};
use vrf_net::{
    DemoPacket, FrameError, ReplicationReader, Transform, walk_demo_frames, walk_frames_detailed,
};
use vrf_records::{Registry, read_checkpoint_tables};

#[cfg(not(target_arch = "wasm32"))]
use std::{fs::File, path::Path, time::Instant};

/// Absolute byte ranges include the eight-byte outer chunk header.
/// IDs may be private and are not necessarily unique.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckpointEntry {
    pub checkpoint_index: u32,
    pub id: String,
    pub time1_ms: u32,
    pub time2_ms: u32,
    pub byte_offset: u64,
    pub byte_len: u64,
}

/// Zero-based ReplayData ordinal and range, including the outer header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReplayDataEntry {
    pub chunk_index: u32,
    pub time1_ms: u32,
    pub time2_ms: u32,
    pub byte_offset: u64,
    pub byte_len: u64,
}

/// Both lists retain physical order, including duplicate IDs and times.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CheckpointIndex {
    pub checkpoints: Vec<CheckpointEntry>,
    pub replay_data: Vec<ReplayDataEntry>,
}

impl CheckpointIndex {
    /// Resolve equal clocks to the last physical checkpoint.
    pub fn at_or_before(&self, time_ms: u32) -> Option<&CheckpointEntry> {
        self.before_offset(time_ms, u64::MAX)
    }

    fn before_offset(&self, time_ms: u32, offset: u64) -> Option<&CheckpointEntry> {
        self.checkpoints
            .iter()
            .take_while(|cp| cp.byte_offset < offset)
            .filter(|cp| cp.time1_ms <= time_ms)
            .max_by_key(|cp| cp.time1_ms)
    }
}

/// Read only the preamble, chunk headers, checkpoint envelopes and data prologues.
pub fn index_checkpoints(bytes: &[u8]) -> Result<CheckpointIndex, Fault> {
    scan(&mut Cursor::new(bytes))
}

/// File-backed equivalent of [index_checkpoints].
#[cfg(not(target_arch = "wasm32"))]
pub fn index_checkpoints_path(path: impl AsRef<Path>) -> Result<CheckpointIndex, Fault> {
    scan(&mut File::open(path)?)
}

fn reserve<T>(rows: &mut Vec<T>) -> Result<u32, Fault> {
    const LIMIT: usize = 1 << 20;
    if rows.len() >= LIMIT {
        return Err(Fault::CheckpointIndexLimit { limit: LIMIT });
    }
    rows.try_reserve(1)
        .map_err(|err| io::Error::new(io::ErrorKind::OutOfMemory, err))?;
    Ok(rows.len() as u32)
}

fn scan(input: &mut (impl Read + Seek)) -> Result<CheckpointIndex, Fault> {
    let len = input.seek(SeekFrom::End(0))?;
    let mut byte_offset = read_preamble_seek(input)?.remaining_offset as u64;
    let mut index = CheckpointIndex::default();
    while let Some((kind, size)) = read_chunk_header(input, len.saturating_sub(byte_offset))? {
        let byte_len = 8 + size as u64;
        match kind {
            ChunkType::Checkpoint => {
                let checkpoint_index = reserve(&mut index.checkpoints)?;
                let cp = read_checkpoint_header_with_id(&mut *input, size)
                    .map_err(|(id, err)| at_checkpoint(checkpoint_index, id.as_deref(), err))?;
                index.checkpoints.push(CheckpointEntry {
                    checkpoint_index,
                    id: cp.id,
                    time1_ms: cp.time1,
                    time2_ms: cp.time2,
                    byte_offset,
                    byte_len,
                });
            }
            ChunkType::ReplayData => {
                let chunk_index = reserve(&mut index.replay_data)?;
                let mut prefix = [0; 16];
                let prefix = &mut prefix[..size.min(16)];
                input.read_exact(prefix)?;
                let data = parse_replay_data_meta(prefix)?;
                index.replay_data.push(ReplayDataEntry {
                    chunk_index,
                    time1_ms: data.time1,
                    time2_ms: data.time2,
                    byte_offset,
                    byte_len,
                });
            }
            _ => {}
        }
        byte_offset += byte_len;
        seek_to(input, byte_offset)?;
    }
    Ok(index)
}

/// Inclusive replay clock bounds, in milliseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimeInterval {
    pub start_ms: u32,
    pub end_ms: u32,
}

impl TimeInterval {
    fn contains(self, time: u32) -> bool {
        (self.start_ms..=self.end_ms).contains(&time)
    }
}

/// Physical work on ReplayData only. Frame and packet totals include the
/// out-of-window portions of decoded chunks, even empty frames and packets.
/// Skipped chunks include both the prefix and the uninflated suffix.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SeekSummary {
    pub checkpoint_used: Option<u32>,
    pub chunks_skipped: u64,
    pub chunks_decoded: u64,
    pub frames_visited: u64,
    /// Visited frames with no usable timestamp, including packetless frames.
    pub non_finite_frame_times: u64,
    pub packets_visited: u64,
    /// Wall time including the scan and visitor. Zero on wasm32 without a clock.
    pub elapsed_ms: u64,
}

/// Send metadata once, then only container events (by time1) and packet
/// batches inside the interval. Snapshot rows and untimed end-of-stream
/// fragment drains are private to the seek. Packets with non-finite frame
/// clocks update replication state but never match a window, even at zero.
/// Container events can follow later data chunks. All observations remain
/// provisional until the read succeeds. Visitor errors stop delivery.
///
/// Choose the latest checkpoint at or before the start that precedes the
/// first overlapping chunk. At a shared endpoint the snapshot following
/// that chunk already reflects its final actor closes. Starting there would
/// lose those events. With no preceding snapshot, walk from packet zero.
/// Selection uses the declared bounds even if a rounded frame clock falls
/// just outside its chunk.
pub fn read_interval<V: ReplayVisitor>(
    bytes: &[u8],
    interval: TimeInterval,
    visitor: &mut V,
) -> Result<SeekSummary, ReadError<V::Error>> {
    read_interval_with(bytes, interval, ReadOptions::default(), visitor)
}

/// Like [read_interval] with explicit routes, movement mode and schema limits.
/// Seeking is always serial and the seed snapshot stays internal regardless
/// of the checkpoint delivery policy.
pub fn read_interval_with<V: ReplayVisitor>(
    bytes: &[u8],
    interval: TimeInterval,
    options: ReadOptions,
    visitor: &mut V,
) -> Result<SeekSummary, ReadError<V::Error>> {
    read(&mut Cursor::new(bytes), interval, options, visitor)
}

/// Seek directly on a stable file without buffering the replay.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_interval_path<V: ReplayVisitor>(
    path: impl AsRef<Path>,
    interval: TimeInterval,
    visitor: &mut V,
) -> Result<SeekSummary, ReadError<V::Error>> {
    read_interval_path_with(path, interval, ReadOptions::default(), visitor)
}

/// File-backed equivalent of [read_interval_with].
#[cfg(not(target_arch = "wasm32"))]
pub fn read_interval_path_with<V: ReplayVisitor>(
    path: impl AsRef<Path>,
    interval: TimeInterval,
    options: ReadOptions,
    visitor: &mut V,
) -> Result<SeekSummary, ReadError<V::Error>> {
    read(&mut File::open(path)?, interval, options, visitor)
}

fn read<V: ReplayVisitor>(
    input: &mut (impl Read + Seek),
    interval: TimeInterval,
    options: ReadOptions,
    visitor: &mut V,
) -> Result<SeekSummary, ReadError<V::Error>> {
    #[cfg(not(target_arch = "wasm32"))]
    let start = Instant::now();
    if interval.start_ms > interval.end_ms {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "inverted seek interval").into());
    }
    let index = scan(input)?;
    let (meta, mut source) = Source::seek(input)?;
    let mut stream = Window::new(&meta, options)?;
    visitor
        .visit(ReplayEvent::Metadata(&meta))
        .map_err(ReadError::Consumer)?;
    let mut scratch = Vec::new();
    let first = index
        .replay_data
        .iter()
        .find(|entry| entry.time2_ms >= interval.start_ms)
        .map_or(source.len, |entry| entry.byte_offset);
    let checkpoint = index.before_offset(interval.start_ms, first);
    if let Some(cp) = checkpoint {
        source.pos = cp.byte_offset;
        source.skip()?;
        let size = (cp.byte_len - 8) as usize;
        if source.next()? != Some((ChunkType::Checkpoint, size)) {
            return Err(changed().into());
        }
        let context = InflateContext::checkpoint(meta.info.compressed, meta.info.encrypted);
        let (_, archive) = source.checkpoint(size, cp.checkpoint_index, context, &mut scratch)?;
        stream
            .hydrate(archive)
            .map_err(|err| at_checkpoint(cp.checkpoint_index, Some(&cp.id), err))?;
        source.pos = meta.remaining_offset as u64;
        source.skip()?;
    }
    let context = InflateContext::replay_data(meta.info.compressed, meta.info.encrypted);
    let mut summary = SeekSummary {
        checkpoint_used: checkpoint.map(|cp| cp.checkpoint_index),
        ..Default::default()
    };
    let mut data = index.replay_data.iter();
    while let Some((kind, size)) = source.next()? {
        match kind {
            ChunkType::ReplayData => {
                let entry = data.next().ok_or_else(changed)?;
                if entry.byte_offset + entry.byte_len != source.pos
                    || entry.byte_len != size as u64 + 8
                {
                    return Err(changed().into());
                }
                // Only ReplayData bounds are ordered. Native events can
                // still fall in the window after any number of late chunks.
                if entry.time1_ms > interval.end_ms
                    || (checkpoint.is_some() && entry.time2_ms < interval.start_ms)
                {
                    source.skip()?;
                    summary.chunks_skipped += 1;
                    continue;
                }
                source.data(size, context, &mut scratch)?;
                let counts = stream.walk(&scratch, Some(interval), &mut Target::Reader(visitor))?;
                summary.chunks_decoded += 1;
                summary.frames_visited += u64::from(counts.frames);
                summary.non_finite_frame_times += u64::from(counts.non_finite_times);
                summary.packets_visited += u64::from(counts.packets);
            }
            ChunkType::Event => {
                let event =
                    parse_event_chunk(source.event(size, &mut scratch)?).map_err(Fault::from)?;
                if interval.contains(event.time1) {
                    visitor
                        .visit(ReplayEvent::ContainerEvent(event))
                        .map_err(ReadError::Consumer)?;
                }
            }
            _ => source.skip()?,
        }
    }
    stream.network.finish();
    #[cfg(not(target_arch = "wasm32"))]
    {
        summary.elapsed_ms = start.elapsed().as_millis() as u64;
    }
    Ok(summary)
}

fn changed() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "replay changed during seek")
}

// Keep the checkpoint tables, open channels, and decoder bindings alive
// together. A normal Snapshot::decode finishes and consumes its stream.
// Filter at packet receipt because rejected partial rows have no clock.
struct Window {
    flags: u32,
    registry: Registry,
    network: ReplicationReader,
    decoder: Decoder<'static>,
    packets: u32,
}

impl Window {
    fn new(meta: &Preamble, options: ReadOptions) -> Result<Self, Fault> {
        let build = Transform::require(&meta.header.replay_version.branch)?.build();
        Ok(Self {
            flags: meta.header.flags,
            registry: Registry::with_limits(options.schema_limits()),
            network: ReplicationReader::from_build(build),
            decoder: Decoder::new(build, options, Mode::Records, None, 0),
            packets: 0,
        })
    }

    fn hydrate(&mut self, archive: &[u8]) -> Result<(), Fault> {
        let tables = read_checkpoint_tables(archive, &mut self.registry)?;
        self.walk(
            &archive[tables.frame_offset..],
            None,
            &mut Target::Validation,
        )
        .map_err(crate::walk::structural)?;
        // Fragments belong to the archive that started them. Discard any
        // incomplete snapshot chain before admitting main-stream packets.
        self.network.finish();
        Ok(())
    }

    fn walk<E>(
        &mut self,
        bytes: &[u8],
        interval: Option<TimeInterval>,
        target: &mut Target<'_, E>,
    ) -> Result<vrf_net::FrameWalk, ReadError<E>> {
        let mut result = Ok(());
        let decoder = &mut self.decoder;
        let mut process = |packet: DemoPacket<'_>, registry: &mut Registry, deliver: bool| {
            if result.is_err() {
                return;
            }
            let Ok(id) = i32::try_from(self.packets) else {
                result = Err(Fault::from(FrameError::CountOverflow {
                    counter: "packet ID",
                })
                .into());
                return;
            };
            decoder.begin(packet.time_ms, self.packets);
            self.packets += 1;
            if let Err(err) = self
                .network
                .process_packet(packet.data, id, registry, decoder)
            {
                result = Err(match err {
                    ReadError::Consumer(limit) => ReadError::Replay(limit.into()),
                    ReadError::Replay(fault) => ReadError::Replay(fault),
                    ReadError::InputLimit { limit } => ReadError::InputLimit { limit },
                });
                return;
            }
            if deliver {
                decoder.buffers.end_block(registry);
                result = target
                    .packet(&mut decoder.buffers, registry, None)
                    .map_err(ReadError::Consumer);
            }
        };
        // The compact walker maps unknown clocks to zero. Only windows
        // containing zero need the raw clock and detailed level metadata.
        let counts = match interval {
            Some(window) if window.start_ms == 0 => {
                walk_frames_detailed(bytes, self.flags, &mut self.registry, |detail, registry| {
                    let deliver = detail.frame.time_seconds.is_finite()
                        && window.contains(detail.packet.time_ms);
                    process(detail.packet, registry, deliver);
                })
            }
            _ => walk_demo_frames(bytes, self.flags, &mut self.registry, |packet, registry| {
                let deliver = interval.is_some_and(|window| window.contains(packet.time_ms));
                process(packet, registry, deliver);
            }),
        };
        result?;
        Ok(counts.map_err(Fault::from)?)
    }
}
