//! DemoFrame iteration: decompressed replay-data chunk -> `(time_ms, packet)` sequence.
//!
//! A stage between the container (decompressed chunks) and the replication
//! reader (packets): a valid container can hold an invalid frame stream.
//!
//! # DemoFrame wire layout
//!
//! A ReplayData chunk is a sequence of DemoFrames, read byte-aligned
//! (`FBinaryArchive`: `IntPacked` is still 7 bits per byte, `FString` an i32
//! length, the bytes and a null):
//!
//! ```text
//! currentLevelIndex   : i32 (ignored by `walk_demo_frames`; `FrameMeta` keeps it)
//! timeSeconds         : f32 (the frame time)
//! ExportData          : numLayoutCmdExports : IntPacked -> ReadNetFieldExports
//!                       numExportGuids      : IntPacked -> ReadExportGuids
//! StreamingLevelFixes : numLevels : IntPacked, then per level
//!                       HasStreamingFixes: FString; then externalOffset : u64
//!                       otherwise: FString, FString, FTransform (40 bytes)
//! ExternalData        : until numBits is 0: numBits : IntPacked,
//!                       netGuid : IntPacked, ceil(numBits / 8) bytes
//! GameSpecificFrameData (flag set): skipExternalOffset : u64, that many bytes
//! packets             : until packetSize is 0:
//!                       seenLevelIndex : IntPacked (HasStreamingFixes; ignored
//!                       by `walk_demo_frames`, kept by `walk_frames_detailed`)
//!                       packetSize : i32 (negative -> error), packetSize bytes
//! ```
//!
//! # Flag semantics
//!
//! | Bit | Name | Effect |
//! |-----|------|--------|
//! | 1 (0x02) | `HasStreamingFixes` | Enables the streaming-level-fixes path and per-packet `seenLevelIndex` |
//! | 3 (0x08) | `GameSpecificFrameData` | Enables the game-specific skip section |
//!
//! Every measured replay sets only `HasStreamingFixes` and sends no ExternalData
//! (docs/PERFORMANCE_NOTES.md#measured-shape-on-real-replays); [`FrameSkips`]
//! moves if that changes.
//!
//! No Cargo features: every section must be consumed, in order, to keep the
//! frame cursor aligned.

#![forbid(unsafe_code)]

mod error;
mod sections;

pub use error::FrameError;

use vrf_bitio::BitReader;
use vrf_schema::NetGuidCache;

use sections::{read_external_data, read_game_specific_frame_data, read_streaming_level_fixes};

/// Replay header flags that control DemoFrame parsing.
pub const FLAG_HAS_STREAMING_FIXES: u32 = 1 << 1;
/// Replay header flag: each frame carries a length-prefixed game-specific
/// payload after its external data.
pub const FLAG_GAME_SPECIFIC_FRAME_DATA: u32 = 1 << 3;

/// Unreal's `MaxPacketSizeInBits`, in bytes.
const MAX_PACKET_SIZE_BYTES: i32 = 16384 / 8;

/// A packet from the DemoFrame stream.
#[derive(Debug, Clone)]
pub struct DemoPacket<'a> {
    /// The enclosing DemoFrame's `timeSeconds` in ms; see [`walk_demo_frames`].
    pub time_ms: u32,
    /// Sequential packet index (0-based across the entire chunk).
    pub packet_index: u32,
    /// Raw packet bytes (pass to `ReplicationReader::process_packet`).
    pub data: &'a [u8],
}

/// Section bytes a DemoFrame walk stepped over undecoded, by their declared
/// lengths, so nothing else moves when a build starts sending them: zero is a
/// measurement, not a default. `#[non_exhaustive]` so a further tally is not
/// a breaking change.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct FrameSkips {
    /// ExternalData blobs stepped over: one per non-zero `numBits`.
    pub external_data_blobs: u64,
    /// Their bytes, `ceil(numBits / 8)` each; the net GUIDs read between them
    /// are not counted.
    pub external_data_bytes: u64,
    /// Bytes skipped by GameSpecificFrameData's `skipExternalOffset`, counted
    /// only in frames whose header flag enables the section.
    pub game_specific_bytes: u64,
}

impl FrameSkips {
    /// Add another walk's tallies to these.
    pub fn absorb(&mut self, other: FrameSkips) {
        self.external_data_blobs += other.external_data_blobs;
        self.external_data_bytes += other.external_data_bytes;
        self.game_specific_bytes += other.game_specific_bytes;
    }
}

/// Inclusive bounds of the finite frame times, even for packetless frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct FrameTimeRange {
    pub min_ms: u32,
    pub max_ms: u32,
}

impl FrameTimeRange {
    /// Inclusive bounds for a single observed frame time.
    #[must_use]
    pub const fn at(time_ms: u32) -> Self {
        Self {
            min_ms: time_ms,
            max_ms: time_ms,
        }
    }

    /// The common rounded millisecond, if the finite frames agree.
    /// Check the walk's non-finite count before comparing complete snapshots.
    #[must_use]
    pub fn single_ms(self) -> Option<u32> {
        (self.min_ms == self.max_ms).then_some(self.min_ms)
    }

    /// Extend the bounds across another chunk, irrespective of file order.
    #[must_use]
    pub fn union(self, other: Self) -> Self {
        Self {
            min_ms: self.min_ms.min(other.min_ms),
            max_ms: self.max_ms.max(other.max_ms),
        }
    }
}

/// Totals from one [`walk_demo_frames`] call.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct FrameWalk {
    /// Packets yielded to the callback.
    pub packets: u32,
    /// DemoFrames walked; not derivable from `packets`, since a frame carries
    /// any number of packets.
    pub frames: u32,
    /// `None` when no frame had a finite time.
    pub frame_times: Option<FrameTimeRange>,
    /// Section bytes stepped over without being decoded.
    pub skipped: FrameSkips,
    /// Frames whose `timeSeconds` was NaN or infinite. Their packets carry
    /// 0 ms: a plausible wrong time, so it is counted.
    pub non_finite_times: u32,
}

/// What a DemoFrame carries besides its packets, exactly as the wire has it:
/// the fields [`walk_demo_frames`] reads and drops. Handed to
/// [`walk_frames_detailed`]'s callback by reference, one per frame, reused
/// across frames (clone what outlives the call). `#[non_exhaustive]`, like
/// [`FrameWalk`].
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct FrameMeta {
    /// 0-based position of the frame in the chunk.
    pub frame_index: u32,
    /// `currentLevelIndex`, verbatim.
    pub current_level_index: i32,
    /// `timeSeconds`, verbatim: NaN and infinities survive here, where
    /// `time_ms` has to say 0.
    pub time_seconds: f32,
    /// The packets' `time_ms`: `time_seconds` rounded to milliseconds (0 when
    /// not finite; see [`FrameWalk::non_finite_times`]).
    pub time_ms: u32,
    /// The StreamingLevelFixes section's level names, in wire order (a
    /// verbose-form entry contributes its `packageName`). Empty when the frame
    /// names none, which is nearly every frame.
    pub streaming_levels: Vec<String>,
}

/// A packet with the frame-level fields [`walk_frames_detailed`] keeps.
#[derive(Debug, Clone)]
pub struct DetailedPacket<'a> {
    /// The packet as [`walk_demo_frames`] yields it.
    pub packet: DemoPacket<'a>,
    /// The packet's `seenLevelIndex`; `None` when the header flags do not set
    /// `HasStreamingFixes` (the wire has no such field then; absent, not 0).
    pub seen_level_index: Option<u32>,
    /// The enclosing frame.
    pub frame: &'a FrameMeta,
}

/// [`walk_demo_frames`] returning only `(packets, frames)`, for callers of the
/// published function.
pub fn iter_demo_frames(
    data: &[u8],
    flags: u32,
    cache: &mut NetGuidCache,
    on_packet: impl FnMut(DemoPacket<'_>, &mut NetGuidCache),
) -> Result<(u32, u32), FrameError> {
    let walk = walk_demo_frames(data, flags, cache, on_packet)?;
    Ok((walk.packets, walk.frames))
}

/// Walk every DemoFrame in a decompressed ReplayData chunk (`data`), calling
/// `on_packet` for each packet. `flags` is `ReplayHeader.flags`.
///
/// Each frame's ExportData is applied to `cache` before its packets.
/// `on_packet` gets the frame's time, the packet's bytes (a slice of `data`)
/// and the cache as of that packet's wire position; a mutation it makes is
/// visible to the next packet before a later frame's ExportData.
///
/// [`walk_frames_detailed`] is the same walk that also keeps what this one
/// reads and drops.
pub fn walk_demo_frames(
    data: &[u8],
    flags: u32,
    cache: &mut NetGuidCache,
    mut on_packet: impl FnMut(DemoPacket<'_>, &mut NetGuidCache),
) -> Result<FrameWalk, FrameError> {
    walk::<false>(
        data,
        flags,
        cache,
        |_| {},
        |packet, _, _, cache| {
            on_packet(packet, cache);
        },
    )
}

/// [`walk_demo_frames`] that also hands the callback each frame's
/// [`FrameMeta`] (exact `timeSeconds`, `currentLevelIndex`, the streaming
/// level names) and each packet's `seenLevelIndex`. The walk, its errors, its
/// returned tallies and the order of cache mutations are the same; only the
/// extra reads are kept.
pub fn walk_frames_detailed(
    data: &[u8],
    flags: u32,
    cache: &mut NetGuidCache,
    on_packet: impl FnMut(DetailedPacket<'_>, &mut NetGuidCache),
) -> Result<FrameWalk, FrameError> {
    walk_frames_with_exports(data, flags, cache, |_| {}, on_packet)
}

/// A live field declaration at its original frame position.
/// Both indices start at zero for each decompressed ReplayData chunk.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct FrameExport<'a> {
    /// Frame containing the command, including frames with no packets.
    pub frame_index: u32,
    /// Same timestamp conversion as [`DemoPacket::time_ms`].
    pub time_ms: u32,
    /// Number of packets before this frame. Also the first packet index
    /// if this frame carries packets. Empty frames can share this value.
    pub first_packet_index: u32,
    /// The borrowed command, in wire order within this frame.
    pub command: vrf_schema::FieldExportCommand<'a>,
}

/// A detailed walk that also observes field export commands. All of
/// a frame's commands precede any of its packets. An observation alone
/// does not establish which packet used a declaration. Check the returned
/// result before treating a walk as complete.
pub fn walk_frames_with_exports(
    data: &[u8],
    flags: u32,
    cache: &mut NetGuidCache,
    on_export: impl FnMut(FrameExport<'_>),
    mut on_packet: impl FnMut(DetailedPacket<'_>, &mut NetGuidCache),
) -> Result<FrameWalk, FrameError> {
    walk::<true>(
        data,
        flags,
        cache,
        on_export,
        |packet, frame, seen_level_index, cache| {
            on_packet(
                DetailedPacket {
                    packet,
                    seen_level_index,
                    frame,
                },
                cache,
            );
        },
    )
}

/// The consumer bundle's rule: `seconds * 1000` in f64, rounded half away from
/// zero. Outside u32 ms after rounding is refused, not saturated (-1.0 s would
/// read as the first frame). `None` when not finite.
#[inline]
fn frame_time_ms(seconds: f32) -> Result<Option<u32>, FrameError> {
    if !seconds.is_finite() {
        return Ok(None);
    }
    let ms = (f64::from(seconds) * 1000.0).round();
    if ms < 0.0 || ms > f64::from(u32::MAX) {
        return Err(FrameError::TimeOutOfRange { seconds });
    }
    Ok(Some(ms as u32))
}

/// Everything between `timeSeconds` and the first packet, in wire order:
/// ExportData (applied to `cache`), the level names (kept in `meta` when
/// `DETAIL`) and the skipped sections, whose tallies it returns.
#[inline]
fn read_frame_sections<const DETAIL: bool>(
    reader: &mut BitReader<'_>,
    cache: &mut NetGuidCache,
    flags: u32,
    meta: &mut FrameMeta,
    first_packet_index: u32,
    on_export: &mut impl FnMut(FrameExport<'_>),
) -> Result<FrameSkips, FrameError> {
    // Empty compact sections are three zero packed counts (field exports,
    // GUID exports, levels), the ignored external offset, then a zero blob
    // length. Commit only a complete match so short reads retain their errors.
    if flags == FLAG_HAS_STREAMING_FIXES {
        let mut probe = reader.clone();
        if probe.read_bits(24) == Ok(0) && probe.skip_bits(64).is_ok() && probe.read_u8() == Ok(0) {
            *reader = probe;
            meta.streaming_levels.clear();
            return Ok(FrameSkips::default());
        }
    }
    let _ = vrf_schema::read_net_field_exports_with(reader, cache, |command| {
        on_export(FrameExport {
            frame_index: meta.frame_index,
            time_ms: meta.time_ms,
            first_packet_index,
            command,
        });
    })?;
    let _ = vrf_schema::read_export_guids(reader, cache)?;
    meta.streaming_levels.clear();
    read_streaming_level_fixes(
        reader,
        (flags & FLAG_HAS_STREAMING_FIXES) != 0,
        DETAIL.then_some(&mut meta.streaming_levels),
    )?;

    let (external_data_blobs, external_data_bytes) = read_external_data(reader)?;
    let game_specific_bytes =
        read_game_specific_frame_data(reader, (flags & FLAG_GAME_SPECIFIC_FRAME_DATA) != 0)?;
    Ok(FrameSkips {
        external_data_blobs,
        external_data_bytes,
        game_specific_bytes,
    })
}

/// A packet's `seenLevelIndex` and bytes.
type WirePacket<'a> = (Option<u32>, &'a [u8]);

/// A single-byte level index and the following size fit in one load.
/// Longer indices and truncated headers still use the individual reads.
#[inline]
fn packet_header(
    reader: &mut BitReader<'_>,
    streaming: bool,
) -> Result<(Option<u32>, i32), FrameError> {
    if !streaming {
        return Ok((None, reader.read_i32()?));
    }
    let mut probe = reader.clone();
    if let Ok(word) = probe.read_bits(40) {
        if word & 1 == 0 {
            *reader = probe;
            return Ok((Some(u32::from(word as u8 >> 1)), (word >> 8) as i32));
        }
    }
    Ok((Some(reader.read_int_packed()?), reader.read_i32()?))
}

/// One packet-loop entry: its `seenLevelIndex` (with streaming fixes) and its
/// bytes, a slice of `data`, which `reader` reads; `None` at the zero-size
/// terminator.
#[inline]
fn read_packet<'a>(
    reader: &mut BitReader<'_>,
    data: &'a [u8],
    has_streaming_fixes: bool,
) -> Result<Option<WirePacket<'a>>, FrameError> {
    let (seen_level_index, packet_size) = packet_header(reader, has_streaming_fixes)?;
    if packet_size == 0 {
        return Ok(None);
    }
    if packet_size < 0 {
        return Err(FrameError::NegativePacketSize { size: packet_size });
    }
    if packet_size > MAX_PACKET_SIZE_BYTES {
        return Err(FrameError::PacketTooLarge {
            size: packet_size,
            max: MAX_PACKET_SIZE_BYTES,
        });
    }

    let packet_size_usize = packet_size as usize;
    let bit_count = (packet_size_usize as u64) * 8;
    if reader.bits_remaining() < bit_count {
        return Err(FrameError::Truncated {
            context: "packet data",
            needed: packet_size_usize,
            available: (reader.bits_remaining() / 8) as usize,
        });
    }

    // Every frame read, ExportData included, is whole bytes.
    debug_assert_eq!(reader.position() % 8, 0);
    let byte_offset = (reader.position() / 8) as usize;
    let packet_data = &data[byte_offset..byte_offset + packet_size_usize];
    reader.skip_bits(bit_count)?;
    Ok(Some((seen_level_index, packet_data)))
}

/// The one walk. `DETAIL` decides whether level names and the current level
/// index are kept; the non-detailed walk skips the index instead of reading it.
fn walk<const DETAIL: bool>(
    data: &[u8],
    flags: u32,
    cache: &mut NetGuidCache,
    mut on_export: impl FnMut(FrameExport<'_>),
    mut on_packet: impl FnMut(DemoPacket<'_>, &FrameMeta, Option<u32>, &mut NetGuidCache),
) -> Result<FrameWalk, FrameError> {
    let has_streaming_fixes = (flags & FLAG_HAS_STREAMING_FIXES) != 0;

    let mut reader = BitReader::new(data);
    let mut packet_index: u32 = 0;
    let mut frame_count: u32 = 0;
    let mut skipped = FrameSkips::default();
    let mut non_finite_times: u32 = 0;
    let mut frame_times: Option<FrameTimeRange> = None;
    let mut meta = FrameMeta::default();

    while !reader.at_end() {
        meta.frame_index = frame_count;
        frame_count = frame_count
            .checked_add(1)
            .ok_or(FrameError::CountOverflow {
                counter: "frame count",
            })?;
        if DETAIL {
            meta.current_level_index = reader.read_i32()?;
        } else {
            reader.skip_bits(32)?;
        }
        meta.time_seconds = reader.read_f32()?;
        let time_ms = match frame_time_ms(meta.time_seconds)? {
            Some(ms) => {
                let time = FrameTimeRange::at(ms);
                frame_times = Some(frame_times.map_or(time, |range| range.union(time)));
                ms
            }
            None => {
                non_finite_times += 1;
                0
            }
        };
        meta.time_ms = time_ms;

        skipped.absorb(read_frame_sections::<DETAIL>(
            &mut reader,
            cache,
            flags,
            &mut meta,
            packet_index,
            &mut on_export,
        )?);

        while let Some((seen_level_index, packet_data)) =
            read_packet(&mut reader, data, has_streaming_fixes)?
        {
            let index = packet_index;
            packet_index = packet_index
                .checked_add(1)
                .ok_or(FrameError::CountOverflow {
                    counter: "packet count",
                })?;
            on_packet(
                DemoPacket {
                    time_ms,
                    packet_index: index,
                    data: packet_data,
                },
                &meta,
                seen_level_index,
                cache,
            );
        }
    }

    Ok(FrameWalk {
        packets: packet_index,
        frames: frame_count,
        frame_times,
        skipped,
        non_finite_times,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use vrf_testkit::add_int_packed;

    /// One DemoFrame: `exports` is the whole ExportData section, then no
    /// streaming levels, the ExternalData blobs `(numBits, netGuid, payload)`,
    /// `game_specific` when `flags` enables that section, and `packets`.
    fn build_frame(
        flags: u32,
        time_secs: f32,
        exports: &[u8],
        external: &[(u32, u32, &[u8])],
        game_specific: &[u8],
        packets: &[&[u8]],
    ) -> Vec<u8> {
        let streaming = flags & FLAG_HAS_STREAMING_FIXES != 0;
        let mut data = Vec::new();
        data.extend_from_slice(&0i32.to_le_bytes()); // currentLevelIndex
        data.extend_from_slice(&time_secs.to_le_bytes());
        data.extend_from_slice(exports);
        data.push(0); // numLevels
        if streaming {
            data.extend_from_slice(&0u64.to_le_bytes()); // externalOffset
        }
        for &(num_bits, net_guid, payload) in external {
            add_int_packed(&mut data, num_bits);
            add_int_packed(&mut data, net_guid);
            data.extend_from_slice(payload);
        }
        data.push(0); // ExternalData terminator
        if flags & FLAG_GAME_SPECIFIC_FRAME_DATA != 0 {
            data.extend_from_slice(&(game_specific.len() as u64).to_le_bytes());
            data.extend_from_slice(game_specific);
        }
        // The empty packet is the frame terminator: packetSize 0.
        for packet in packets.iter().chain([&[][..]].iter()) {
            if streaming {
                data.push(0); // seenLevelIndex
            }
            data.extend_from_slice(&(packet.len() as i32).to_le_bytes());
            data.extend_from_slice(packet);
        }
        data
    }

    /// An ExportData section declaring `/Script/G.Thing` at index 7 with
    /// `field_count` slots, no field and no export GUIDs.
    fn group_export(field_count: u32) -> Vec<u8> {
        let mut data = Vec::new();
        add_int_packed(&mut data, 1); // one layout export
        add_int_packed(&mut data, 7); // path-name index
        add_int_packed(&mut data, 1); // path is exported
        let path = b"/Script/G.Thing";
        data.extend_from_slice(&((path.len() + 1) as i32).to_le_bytes());
        data.extend_from_slice(path);
        data.push(0);
        add_int_packed(&mut data, field_count);
        data.push(0); // no field exported
        add_int_packed(&mut data, 0); // no export GUIDs
        data
    }

    /// Two frames, so the tally must add across frames, not keep the last.
    #[test]
    fn external_data_blobs_are_counted_and_the_packets_still_arrive() {
        // 12 bits -> 2 bytes, 17 bits -> 3 bytes; then 1 bit -> 1 byte.
        let flags = FLAG_HAS_STREAMING_FIXES;
        let external: &[(u32, u32, &[u8])] = &[(12, 6, &[0xAA, 0xBB]), (17, 9, &[1, 2, 3])];
        let mut data = build_frame(flags, 1.0, &[0, 0], external, &[], &[&[0xDE, 0xAD]]);
        data.extend(build_frame(
            flags,
            1.0,
            &[0, 0],
            &[(1, 4, &[0x01])],
            &[],
            &[&[0xBE]],
        ));
        let mut cache = NetGuidCache::new();
        let mut received = Vec::new();

        let walk = walk_demo_frames(&data, flags, &mut cache, |pkt, _| {
            received.push(pkt.data.to_vec());
        })
        .unwrap();

        assert_eq!((walk.packets, walk.frames), (2, 2));
        assert_eq!(
            walk.skipped,
            FrameSkips {
                external_data_blobs: 3,
                external_data_bytes: 6,
                game_specific_bytes: 0,
            }
        );
        assert_eq!(received, [vec![0xDE, 0xAD], vec![0xBE]]);
    }

    /// Counted in bytes, and only when the header flag enables the section.
    #[test]
    fn game_specific_bytes_are_counted_and_the_packet_still_arrives() {
        let flags = FLAG_HAS_STREAMING_FIXES | FLAG_GAME_SPECIFIC_FRAME_DATA;
        let data = build_frame(flags, 1.0, &[0, 0], &[], &[1, 2, 3, 4, 5], &[&[0x7F]]);
        let mut cache = NetGuidCache::new();
        let mut received = Vec::new();

        let walk = walk_demo_frames(&data, flags, &mut cache, |pkt, _| {
            received.push(pkt.data.to_vec());
        })
        .unwrap();

        assert_eq!(
            walk.skipped,
            FrameSkips {
                external_data_blobs: 0,
                external_data_bytes: 0,
                game_specific_bytes: 5,
            }
        );
        assert_eq!(received, [vec![0x7F]]);
    }

    /// Empty sections read as zero, the packet keeps its bytes and frame time,
    /// and `iter_demo_frames` reports the walk's packets and frames.
    #[test]
    fn a_frame_with_empty_sections_skips_nothing() {
        let flags = FLAG_HAS_STREAMING_FIXES | FLAG_GAME_SPECIFIC_FRAME_DATA;
        let payload = [0xDE, 0xAD, 0xBE, 0xEF];
        let data = build_frame(flags, 12.5, &[0, 0], &[], &[], &[&payload]);
        let mut received = Vec::new();

        let walk = walk_demo_frames(&data, flags, &mut NetGuidCache::new(), |pkt, _| {
            received.push((pkt.time_ms, pkt.data.to_vec()));
        })
        .unwrap();
        assert_eq!(walk.skipped, FrameSkips::default());
        assert_eq!((walk.packets, walk.frames), (1, 1));
        assert_eq!(received, [(12500, payload.to_vec())]);
        assert_eq!(
            iter_demo_frames(&data, flags, &mut NetGuidCache::new(), |_, _| {}).unwrap(),
            (walk.packets, walk.frames)
        );
    }

    #[test]
    fn each_packet_observes_only_schema_exports_that_precede_it() {
        let flags = FLAG_HAS_STREAMING_FIXES;
        let mut data = build_frame(flags, 1.0, &group_export(1), &[], &[], &[&[1]]);
        data.extend(build_frame(flags, 2.0, &group_export(2), &[], &[], &[&[2]]));
        let mut cache = NetGuidCache::new();
        let mut seen = Vec::new();

        iter_demo_frames(&data, flags, &mut cache, |packet, packet_cache| {
            seen.push((
                packet.data[0],
                packet_cache.get_group_by_index(7).unwrap().len(),
            ));
        })
        .unwrap();

        assert_eq!(seen, [(1, 1), (2, 2)]);
    }

    #[test]
    fn export_observer_includes_packetless_frames_and_same_time_distinct_frames() {
        let flags = FLAG_HAS_STREAMING_FIXES;
        let mut data = build_frame(flags, 1.0, &[0, 0], &[], &[], &[&[4], &[5]]);
        data.extend(build_frame(flags, 1.5, &group_export(1), &[], &[], &[]));
        data.extend(build_frame(flags, 1.5, &group_export(3), &[], &[], &[&[6]]));
        data.extend(build_frame(flags, 2.5, &group_export(2), &[], &[], &[]));
        let mut observed = Vec::new();
        let mut packets = Vec::new();
        let mut cache = NetGuidCache::new();
        let counts = walk_frames_with_exports(
            &data,
            flags,
            &mut cache,
            |e| {
                observed.push((
                    e.frame_index,
                    e.time_ms,
                    e.first_packet_index,
                    e.command.command_index,
                    e.command.declared_slots,
                    e.command.group.len(),
                ));
            },
            |p, c| {
                packets.push((
                    p.frame.frame_index,
                    p.packet.packet_index,
                    p.packet.data[0],
                    c.get_group_by_index(7).map(|g| g.len()),
                ));
            },
        )
        .unwrap();
        assert_eq!(
            observed,
            [
                (1, 1500, 2, 0, Some(1), 1),
                (2, 1500, 2, 0, Some(3), 3),
                (3, 2500, 3, 0, Some(2), 3),
            ]
        );
        assert_eq!(
            packets,
            [(0, 0, 4, None), (0, 1, 5, None), (2, 2, 6, Some(3))]
        );
        assert_eq!((counts.frames, counts.packets), (4, 3));
        let ordinary = walk_demo_frames(&data, flags, &mut NetGuidCache::new(), |_, _| {}).unwrap();
        assert_eq!(counts, ordinary);
    }

    /// One frame at `time_secs`: its packet's `time_ms`, or the walk's error.
    fn frame_time(time_secs: f32) -> Result<u32, FrameError> {
        let flags = FLAG_HAS_STREAMING_FIXES | FLAG_GAME_SPECIFIC_FRAME_DATA;
        let data = build_frame(flags, time_secs, &[0, 0], &[], &[], &[&[0x00]]);
        let mut time_ms = None;
        walk_demo_frames(&data, flags, &mut NetGuidCache::new(), |pkt, _| {
            time_ms = Some(pkt.time_ms);
        })?;
        Ok(time_ms.expect("the frame carries one packet"))
    }

    /// Non-finite times are read as 0 ms and counted per frame; 1.5 s and
    /// -0.0 s between them are not.
    #[test]
    fn non_finite_frame_times_are_counted_not_refused() {
        let flags = FLAG_HAS_STREAMING_FIXES | FLAG_GAME_SPECIFIC_FRAME_DATA;
        let mut data = Vec::new();
        for secs in [f32::NAN, 1.5, f32::INFINITY, -0.0, f32::NEG_INFINITY] {
            data.extend(build_frame(flags, secs, &[0, 0], &[], &[], &[&[0x00]]));
        }
        let mut times = Vec::new();
        let walk = walk_demo_frames(&data, flags, &mut NetGuidCache::new(), |pkt, _| {
            times.push(pkt.time_ms);
        })
        .unwrap();
        assert_eq!(walk.non_finite_times, 3);
        assert_eq!((walk.frames, walk.packets), (5, 5));
        assert_eq!(times, [0, 1_500, 0, 0, 0]);
    }

    #[test]
    fn a_single_millisecond_requires_agreement_across_chunks() {
        for ms in [0, 1, u32::MAX] {
            let range = FrameTimeRange::at(ms);
            assert_eq!(range.union(range).single_ms(), Some(ms));
            assert_eq!(range.union(FrameTimeRange::at(ms ^ 1)).single_ms(), None);
        }
    }

    #[test]
    fn finite_range_includes_empty_frames_and_ignores_synthetic_zero_times() {
        let mut data = Vec::new();
        let mut cache = NetGuidCache::new();
        for (secs, expected) in [
            (f32::INFINITY, None),
            (2.0, Some((2000, 2000))),
            (1.5, Some((1500, 2000))),
            (3.0, Some((1500, 3000))),
            (f32::NAN, Some((1500, 3000))),
        ] {
            data.extend(build_frame(0, secs, &[0, 0], &[], &[], &[]));
            let walk = walk_demo_frames(&data, 0, &mut cache, |_, _| unreachable!()).unwrap();
            assert_eq!(walk.frame_times.map(|t| (t.min_ms, t.max_ms)), expected);
        }
    }

    /// The named cases of the conversion in [`walk_demo_frames`].
    #[test]
    fn time_ms_rounds_like_the_reference() {
        for (secs, ms) in [
            (12.5, 12_500),
            (0.0004, 0),
            (0.0005, 1), // exactly half rounds away from zero
            (0.0006, 1),
            (1.9999, 2_000), // carries into the next second
            // `as u32` alone would give +inf u32::MAX.
            (f32::NAN, 0),
            (f32::NEG_INFINITY, 0),
            (f32::INFINITY, 0),
            // -0.0004 s rounds to -0.0, which the range check accepts.
            (-0.0004, 0),
            (-0.0, 0),
            (0.0, 0),
            // Exact in f32 and just under u32::MAX ms: no off-by-one rejection.
            (4_294_967.0, 4_294_967_000),
        ] {
            assert_eq!(frame_time(secs).unwrap(), ms, "{secs} s");
        }
    }

    #[test]
    fn time_ms_matches_the_reference_formula_across_a_match() {
        // A match's span of uneven timestamps against the rule's expression
        // in f64: catches the rounding rule and f32-vs-f64 drift in the
        // multiply, which named cases would not.
        for step in 0..2000 {
            let secs = (step as f32) * 1.1597; // ~0 to ~2319 s, uneven fractions
            let expected = (f64::from(secs) * 1000.0).round() as u32;
            assert_eq!(frame_time(secs).unwrap(), expected, "at {secs} s");
        }
    }

    /// Refused, not saturated: -1.0 s to 0 ms, 5e6 s to u32::MAX ms (49.7 days).
    #[test]
    fn a_frame_time_outside_the_u32_millisecond_range_is_rejected() {
        for secs in [-1.0, 5.0e6] {
            let err = frame_time(secs).unwrap_err();
            assert!(
                matches!(err, FrameError::TimeOutOfRange { .. }),
                "{secs} s: {err:?}"
            );
        }
    }

    #[test]
    fn empty_data_yields_zero_packets() {
        let mut cache = NetGuidCache::new();
        let (count, frame_count) = iter_demo_frames(
            &[],
            FLAG_HAS_STREAMING_FIXES | FLAG_GAME_SPECIFIC_FRAME_DATA,
            &mut cache,
            |_, _| {},
        )
        .unwrap();
        assert_eq!(count, 0);
        assert_eq!(frame_count, 0);
    }

    /// One frame with nothing but what `walk_frames_detailed` keeps: the
    /// level index, `levels` (compact form when `streaming`), and packets
    /// `(seenLevelIndex, bytes)`; the index is written only when `streaming`.
    fn detailed_frame(
        streaming: bool,
        level_index: i32,
        time_secs: f32,
        levels: &[&str],
        packets: &[(u32, &[u8])],
    ) -> Vec<u8> {
        let mut data = Vec::new();
        data.extend_from_slice(&level_index.to_le_bytes());
        data.extend_from_slice(&time_secs.to_le_bytes());
        data.extend_from_slice(&[0, 0]); // no layout exports, no export GUIDs
        add_int_packed(&mut data, levels.len() as u32);
        if streaming {
            for level in levels {
                data.extend_from_slice(&((level.len() + 1) as i32).to_le_bytes());
                data.extend_from_slice(level.as_bytes());
                data.push(0);
            }
            data.extend_from_slice(&0u64.to_le_bytes()); // externalOffset
        } else {
            assert!(levels.is_empty(), "the verbose form is not built here");
        }
        data.push(0); // ExternalData terminator
        for &(seen, bytes) in packets.iter().chain([&(0, &[][..])]) {
            if streaming {
                add_int_packed(&mut data, seen);
            }
            data.extend_from_slice(&(bytes.len() as i32).to_le_bytes());
            data.extend_from_slice(bytes);
        }
        data
    }

    #[test]
    fn the_detailed_walk_keeps_what_the_plain_walk_drops() {
        let flags = FLAG_HAS_STREAMING_FIXES;
        let mut data = detailed_frame(true, 3, 1.5, &["/Game/Maps/A"], &[(2, &[1]), (5, &[2, 2])]);
        data.extend(detailed_frame(true, -1, f32::NAN, &[], &[(0, &[3])]));
        data.extend(detailed_frame(true, 7, 2.0, &["L1", "L2"], &[(9, &[4])]));

        let mut seen = Vec::new();
        let walk = walk_frames_detailed(&data, flags, &mut NetGuidCache::new(), |p, _| {
            seen.push((
                p.frame.frame_index,
                p.frame.current_level_index,
                p.frame.time_seconds.to_bits(),
                p.frame.time_ms,
                p.frame.streaming_levels.clone(),
                p.seen_level_index,
                p.packet.packet_index,
                p.packet.data.to_vec(),
            ));
        })
        .unwrap();

        let level = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        assert_eq!(
            seen,
            [
                (
                    0,
                    3,
                    1.5f32.to_bits(),
                    1500,
                    level(&["/Game/Maps/A"]),
                    Some(2),
                    0,
                    vec![1]
                ),
                (
                    0,
                    3,
                    1.5f32.to_bits(),
                    1500,
                    level(&["/Game/Maps/A"]),
                    Some(5),
                    1,
                    vec![2, 2]
                ),
                // NaN survives in `time_seconds`; `time_ms` says 0 and the
                // walk counts it. The level list is this frame's, not stale.
                (
                    1,
                    -1,
                    f32::NAN.to_bits(),
                    0,
                    level(&[]),
                    Some(0),
                    2,
                    vec![3]
                ),
                (
                    2,
                    7,
                    2.0f32.to_bits(),
                    2000,
                    level(&["L1", "L2"]),
                    Some(9),
                    3,
                    vec![4]
                ),
            ]
        );
        assert_eq!(
            (walk.packets, walk.frames, walk.non_finite_times),
            (4, 3, 1)
        );
    }

    /// Both walks are one walk: same packets, same tallies, same errors.
    #[test]
    fn the_plain_and_detailed_walks_agree() {
        let flags = FLAG_HAS_STREAMING_FIXES;
        let mut data = detailed_frame(true, 3, 1.5, &["X"], &[(2, &[1]), (5, &[2, 2])]);
        data.extend(detailed_frame(true, 0, 4.25, &[], &[(1, &[9])]));
        let mut plain = Vec::new();
        let plain_walk = walk_demo_frames(&data, flags, &mut NetGuidCache::new(), |p, _| {
            plain.push((p.time_ms, p.packet_index, p.data.to_vec()));
        })
        .unwrap();
        let mut detailed = Vec::new();
        let detailed_walk = walk_frames_detailed(&data, flags, &mut NetGuidCache::new(), |p, _| {
            detailed.push((
                p.packet.time_ms,
                p.packet.packet_index,
                p.packet.data.to_vec(),
            ));
        })
        .unwrap();
        assert_eq!(plain, detailed);
        assert_eq!(plain_walk, detailed_walk);

        // A truncated chunk fails the same way in both.
        let cut = &data[..data.len() - 3];
        let plain_err = walk_demo_frames(cut, flags, &mut NetGuidCache::new(), |_, _| {});
        let detailed_err = walk_frames_detailed(cut, flags, &mut NetGuidCache::new(), |_, _| {});
        assert_eq!(
            plain_err.unwrap_err().to_string(),
            detailed_err.unwrap_err().to_string()
        );
    }

    #[test]
    fn compact_sections_consume_only_the_complete_empty_shape() {
        let mut bytes = [0; 12];
        bytes[3..11].fill(0xff); // the offset is opaque
        for cut in 0..=bytes.len() {
            let mut reader = BitReader::new(&bytes[..cut]);
            let mut meta = FrameMeta {
                streaming_levels: vec!["previous".into()],
                ..Default::default()
            };
            let result = read_frame_sections::<true>(
                &mut reader,
                &mut NetGuidCache::new(),
                FLAG_HAS_STREAMING_FIXES,
                &mut meta,
                0,
                &mut |_| panic!("no exports"),
            );
            if cut == bytes.len() {
                assert_eq!(result.unwrap(), FrameSkips::default());
                assert!(meta.streaming_levels.is_empty());
                assert!(reader.at_end());
            } else {
                assert!(result.is_err());
                let consumed = if (3..11).contains(&cut) { 3 } else { cut };
                assert_eq!(reader.position(), consumed as u64 * 8);
            }
        }
    }

    #[test]
    fn packet_header_matches_individual_reads_at_every_cut() {
        for index in [0, 1, 127, 128, u32::MAX] {
            let mut bytes = Vec::new();
            add_int_packed(&mut bytes, index);
            bytes.extend_from_slice(&(-23i32).to_le_bytes());
            for cut in 0..=bytes.len() {
                let mut actual = BitReader::new(&bytes[..cut]);
                let mut reference = actual.clone();
                let expected = reference
                    .read_int_packed()
                    .and_then(|level| reference.read_i32().map(|size| (Some(level), size)));
                assert_eq!(
                    packet_header(&mut actual, true).map_err(|e| e.to_string()),
                    expected.map_err(|e| FrameError::from(e).to_string())
                );
                assert_eq!(actual.position(), reference.position());
            }
        }
    }

    /// Without HasStreamingFixes the wire has no `seenLevelIndex`: absent,
    /// never 0.
    #[test]
    fn seen_level_index_is_absent_without_streaming_fixes() {
        let data = detailed_frame(false, 4, 1.0, &[], &[(0, &[1]), (0, &[2])]);
        let mut seen = Vec::new();
        walk_frames_detailed(&data, 0, &mut NetGuidCache::new(), |p, _| {
            seen.push((p.seen_level_index, p.frame.current_level_index));
        })
        .unwrap();
        assert_eq!(seen, [(None, 4), (None, 4)]);
    }

    #[test]
    fn packet_extent_checks_precede_reading_or_delivering_the_payload() {
        let flags = FLAG_HAS_STREAMING_FIXES | FLAG_GAME_SPECIFIC_FRAME_DATA;
        let data = build_frame(flags, 1.0, &[0, 0], &[], &[], &[&[0; 2048]]);
        let mut sizes = Vec::new();
        iter_demo_frames(&data, flags, &mut NetGuidCache::new(), |p, _| {
            sizes.push(p.data.len())
        })
        .unwrap();
        assert_eq!(sizes, [2048]);

        let prefix = build_frame(flags, 1.0, &[0, 0], &[], &[], &[]);
        for size in [2048i32, 2049] {
            let mut frame = prefix[..prefix.len() - 4].to_vec();
            frame.extend_from_slice(&size.to_le_bytes());
            frame.extend_from_slice(&[0; 5]);
            let error = iter_demo_frames(&frame, flags, &mut NetGuidCache::new(), |_, _| {
                panic!("invalid packet delivered")
            })
            .unwrap_err();
            if size == 2048 {
                assert!(matches!(
                    error,
                    FrameError::Truncated {
                        context: "packet data",
                        needed: 2048,
                        available: 5
                    }
                ));
            } else {
                assert!(matches!(
                    error,
                    FrameError::PacketTooLarge {
                        size: 2049,
                        max: 2048
                    }
                ));
            }
        }
    }

    #[test]
    fn negative_packet_size_is_error() {
        let flags = FLAG_HAS_STREAMING_FIXES | FLAG_GAME_SPECIFIC_FRAME_DATA;
        let mut data = build_frame(flags, 1.0, &[0, 0], &[], &[], &[]);
        // The frame ends in the terminator's packetSize; make it negative.
        data.truncate(data.len() - 4);
        data.extend_from_slice(&(-1i32).to_le_bytes());

        let mut cache = NetGuidCache::new();
        let err = iter_demo_frames(&data, flags, &mut cache, |_, _| {}).unwrap_err();
        assert!(matches!(err, FrameError::NegativePacketSize { size: -1 }));
    }
}
