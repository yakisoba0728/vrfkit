#![forbid(unsafe_code)]

//! A ReplayData chunk and a checkpoint's frame suffix use the same grammar.
//! Pass a fresh registry for each checkpoint and keep one across ReplayData
//! chunks. Packet indices and frame indices here are local to the slice.

use vrf_base::{Cause, Cursor, Fault, MAX_ARCHIVE_FSTRING_BYTES, MAX_PACKET_SIZE_BYTES};
use vrf_records::{FieldExportCommand, Registry, SchemaError};

pub const FLAG_HAS_STREAMING_FIXES: u32 = 0x02;
pub const FLAG_GAME_SPECIFIC_FRAME_DATA: u32 = 0x08;

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum FrameError {
    #[error("bit-IO error during frame parsing: {0}")]
    Bit(String),
    #[error("schema error during frame parsing: {0}")]
    Schema(#[from] SchemaError),
    #[error("negative packet size: {size}")]
    NegativePacketSize { size: i32 },
    #[error("packet size {size} exceeds maximum {max}")]
    PacketTooLarge { size: i32, max: i32 },
    #[error("frame time {seconds} s is outside the representable millisecond range")]
    TimeOutOfRange { seconds: f32 },
    #[error("{counter} exceeds its representable range")]
    CountOverflow { counter: &'static str },
    #[error("{context}: needed {needed} bytes, only {available} available")]
    Truncated {
        context: &'static str,
        needed: usize,
        available: usize,
    },
}

impl From<Fault> for FrameError {
    fn from(error: Fault) -> Self {
        Self::Bit(error.to_string())
    }
}

impl From<FrameError> for Fault {
    fn from(error: FrameError) -> Self {
        Self::Frame(Cause::new(error))
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct FrameSkips {
    pub external_data_blobs: u64,
    /// Includes padding in each blob's last byte. Excludes its GUID.
    pub external_data_bytes: u64,
    pub game_specific_bytes: u64,
}

impl FrameSkips {
    pub fn absorb(&mut self, other: Self) {
        self.external_data_blobs += other.external_data_blobs;
        self.external_data_bytes += other.external_data_bytes;
        self.game_specific_bytes += other.game_specific_bytes;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct FrameTimeRange {
    pub min_ms: u32,
    pub max_ms: u32,
}

impl FrameTimeRange {
    #[must_use]
    pub const fn at(time_ms: u32) -> Self {
        Self {
            min_ms: time_ms,
            max_ms: time_ms,
        }
    }

    #[must_use]
    pub fn single_ms(self) -> Option<u32> {
        (self.min_ms == self.max_ms).then_some(self.min_ms)
    }

    #[must_use]
    pub fn union(self, other: Self) -> Self {
        Self {
            min_ms: self.min_ms.min(other.min_ms),
            max_ms: self.max_ms.max(other.max_ms),
        }
    }
}

/// One complete walk. Packetless frames also contribute to the time range.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct FrameWalk {
    pub packets: u32,
    pub frames: u32,
    pub frame_times: Option<FrameTimeRange>,
    pub skipped: FrameSkips,
    /// Non-finite clocks yield zero on packet rows and no range sample.
    pub non_finite_times: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DemoPacket<'a> {
    pub time_ms: u32,
    pub packet_index: u32,
    /// Byte position of the sentinel-terminated packet within the input slice.
    pub byte_offset: usize,
    pub data: &'a [u8],
}

#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct FrameMeta {
    pub frame_index: u32,
    pub current_level_index: i32,
    pub time_seconds: f32,
    pub time_ms: u32,
    /// Signed difference of adjacent rounded frame clocks. Absent at the
    /// start of this slice and across any non-finite clock.
    pub delta_ms: Option<i64>,
    pub streaming_levels: Vec<String>,
}

#[derive(Clone, Copy, Debug)]
pub struct DetailedPacket<'a> {
    pub packet: DemoPacket<'a>,
    /// Absent for verbose frames.
    pub seen_level_index: Option<u32>,
    pub frame: &'a FrameMeta,
}

/// One live field command. These arrive even on frames with no packets.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct FrameExport<'a> {
    pub frame_index: u32,
    pub time_ms: u32,
    pub first_packet_index: u32,
    pub command: FieldExportCommand<'a>,
}

/// Apply each frame's declarations before visiting its packets. The callback
/// may register more paths, which are visible to later packets and frames.
pub fn walk_demo_frames(
    data: &[u8],
    flags: u32,
    registry: &mut Registry,
    mut on_packet: impl FnMut(DemoPacket<'_>, &mut Registry),
) -> Result<FrameWalk, FrameError> {
    walk::<false>(data, flags, registry, |_| {}, |p, r| on_packet(p.packet, r))
}

/// Convenience form returning (packet count, frame count).
pub fn iter_demo_frames(
    data: &[u8],
    flags: u32,
    registry: &mut Registry,
    on_packet: impl FnMut(DemoPacket<'_>, &mut Registry),
) -> Result<(u32, u32), FrameError> {
    let counts = walk_demo_frames(data, flags, registry, on_packet)?;
    Ok((counts.packets, counts.frames))
}

/// Include the raw clock, level metadata and seen level index in each visit.
pub fn walk_frames_detailed(
    data: &[u8],
    flags: u32,
    registry: &mut Registry,
    on_packet: impl FnMut(DetailedPacket<'_>, &mut Registry),
) -> Result<FrameWalk, FrameError> {
    walk::<true>(data, flags, registry, |_| {}, on_packet)
}

/// Observe both declarations and detailed packets in physical order.
pub fn walk_frames_with_exports(
    data: &[u8],
    flags: u32,
    registry: &mut Registry,
    on_export: impl FnMut(FrameExport<'_>),
    on_packet: impl FnMut(DetailedPacket<'_>, &mut Registry),
) -> Result<FrameWalk, FrameError> {
    walk::<true>(data, flags, registry, on_export, on_packet)
}

fn next_index(count: &mut u32, counter: &'static str) -> Result<u32, FrameError> {
    let index = *count;
    *count = index
        .checked_add(1)
        .ok_or(FrameError::CountOverflow { counter })?;
    Ok(index)
}

impl FrameWalk {
    fn clock(&mut self, seconds: f32) -> Result<Option<u32>, FrameError> {
        if !seconds.is_finite() {
            self.non_finite_times += 1;
            return Ok(None);
        }
        // The product is exact in f64 for an f32 input. On the accepted
        // range, adding half a millisecond and truncating rounds ties up.
        // Exclude exactly -0.5 ms, which rounds away from zero to -1.
        let biased = f64::from(seconds) * 1000. + 0.5;
        if biased <= 0. || biased >= f64::from(u32::MAX) + 1. {
            return Err(FrameError::TimeOutOfRange { seconds });
        }
        let ms = biased as u32;
        let time = FrameTimeRange::at(ms);
        self.frame_times = Some(self.frame_times.map_or(time, |prev| prev.union(time)));
        Ok(Some(ms))
    }
}

fn walk<const DETAIL: bool>(
    data: &[u8],
    flags: u32,
    registry: &mut Registry,
    mut observe: impl FnMut(FrameExport<'_>),
    mut packet: impl FnMut(DetailedPacket<'_>, &mut Registry),
) -> Result<FrameWalk, FrameError> {
    let mut input = Cursor::new(data);
    let compact = flags & FLAG_HAS_STREAMING_FIXES != 0;
    let can_skip_sections = compact && flags & FLAG_GAME_SPECIFIC_FRAME_DATA == 0;
    let mut totals = FrameWalk::default();
    let mut meta = FrameMeta::default();
    let mut previous = None;
    while !input.at_end() {
        meta.frame_index = next_index(&mut totals.frames, "frame count")?;
        let simple = can_skip_sections && compact_header(&mut input, &mut meta);
        if !simple {
            meta.current_level_index = input.read_i32()?;
            meta.time_seconds = input.read_f32()?;
        }
        let time = totals.clock(meta.time_seconds)?;
        meta.time_ms = time.unwrap_or_default();
        if DETAIL {
            meta.delta_ms = time
                .zip(previous)
                .map(|(now, then)| i64::from(now) - i64::from(then));
            previous = time;
            meta.streaming_levels.clear();
        }

        if !simple {
            registry.apply_with(&mut input, |command| {
                observe(FrameExport {
                    frame_index: meta.frame_index,
                    time_ms: meta.time_ms,
                    first_packet_index: totals.packets,
                    command,
                })
            })?;
            levels(
                &mut input,
                compact,
                DETAIL.then_some(&mut meta.streaming_levels),
            )?;
            skip_blobs(&mut input, flags, &mut totals.skipped)?;
        }

        // All frame sections end on byte boundaries. Traverse consecutive
        // packets as slices and resynchronize the bit cursor once per list.
        let mut tail = input
            .remaining_span()
            .as_bytes()
            .expect("byte-aligned frame");
        loop {
            let (seen_level_index, size) = packet_header(&mut input, &mut tail, compact)?;
            match size {
                0 => break,
                ..0 => return Err(FrameError::NegativePacketSize { size }),
                1..=MAX_PACKET_SIZE_BYTES => {}
                _ => {
                    return Err(FrameError::PacketTooLarge {
                        size,
                        max: MAX_PACKET_SIZE_BYTES,
                    });
                }
            }
            let byte_offset = data.len() - tail.len();
            let size = size as usize;
            let Some((data, next)) = tail.split_at_checked(size) else {
                return Err(FrameError::Truncated {
                    context: "packet data",
                    needed: size,
                    available: tail.len(),
                });
            };
            tail = next;
            let packet_index = next_index(&mut totals.packets, "packet count")?;
            packet(
                DetailedPacket {
                    packet: DemoPacket {
                        time_ms: meta.time_ms,
                        packet_index,
                        byte_offset,
                        data,
                    },
                    seen_level_index,
                    frame: &meta,
                },
                registry,
            );
        }
        input.skip_bits(input.remaining() - tail.len() as u64 * 8)?;
    }
    Ok(totals)
}

// In compact frames the level and clock are usually followed by three
// empty lists, an arbitrary 64-bit external offset and a zero terminator.
// A short input falls back to individual reads for exact diagnostics.
#[inline]
fn compact_header(input: &mut Cursor<'_>, meta: &mut FrameMeta) -> bool {
    let Some(bytes) = input
        .remaining_span()
        .as_bytes()
        .and_then(|b| b.first_chunk::<20>())
    else {
        return false;
    };
    if bytes[8] | bytes[9] | bytes[10] | bytes[19] != 0 {
        return false;
    }
    meta.current_level_index = i32::from_le_bytes(bytes[..4].try_into().unwrap());
    meta.time_seconds = f32::from_le_bytes(bytes[4..8].try_into().unwrap());
    input.skip_bits(160).is_ok()
}

fn levels(
    input: &mut Cursor<'_>,
    compact: bool,
    mut names: Option<&mut Vec<String>>,
) -> Result<(), FrameError> {
    for _ in 0..input.packed()? {
        match names.as_deref_mut() {
            Some(out) => out.push(input.read_fstring(MAX_ARCHIVE_FSTRING_BYTES)?),
            None => input.validate_fstring(MAX_ARCHIVE_FSTRING_BYTES)?,
        }
        if !compact {
            input.validate_fstring(MAX_ARCHIVE_FSTRING_BYTES)?;
            input.skip_bits(40 * 8)?;
        }
    }
    if compact {
        input.skip_bits(64)?;
    }
    Ok(())
}

fn skip_blobs(
    input: &mut Cursor<'_>,
    flags: u32,
    counts: &mut FrameSkips,
) -> Result<(), FrameError> {
    loop {
        let bits = input.packed()?;
        if bits == 0 {
            break;
        }
        let _guid = input.packed()?;
        let bytes = u64::from(bits.div_ceil(8));
        input.skip_bits(bytes * 8)?;
        counts.external_data_blobs += 1;
        counts.external_data_bytes += bytes;
    }
    if flags & FLAG_GAME_SPECIFIC_FRAME_DATA != 0 {
        let bytes = input.read_u64()?;
        input.skip_bits(bytes.saturating_mul(8))?;
        counts.game_specific_bytes += bytes;
    }
    Ok(())
}

#[inline]
fn packet_header<'a>(
    input: &mut Cursor<'a>,
    tail: &mut &'a [u8],
    compact: bool,
) -> Result<(Option<u32>, i32), FrameError> {
    if compact {
        if let [level, a, b, c, d, rest @ ..] = *tail {
            if level & 1 == 0 {
                *tail = rest;
                return Ok((
                    Some(u32::from(level >> 1)),
                    i32::from_le_bytes([*a, *b, *c, *d]),
                ));
            }
        }
    } else if let Some((size, rest)) = tail.split_first_chunk() {
        *tail = rest;
        return Ok((None, i32::from_le_bytes(*size)));
    }
    // Keep absolute error positions for long indices and truncated headers.
    input.skip_bits(input.remaining() - tail.len() as u64 * 8)?;
    let level = compact.then(|| input.packed()).transpose()?;
    let size = input.read_i32()?;
    *tail = input
        .remaining_span()
        .as_bytes()
        .expect("byte-aligned packet");
    Ok((level, size))
}

#[cfg(test)]
mod tests;
