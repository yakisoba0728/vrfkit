//! The decode pass every subcommand runs: `validate`, `diag` and `export`, over
//! the ReplayData stream and over each Checkpoint snapshot.

use std::marker::PhantomData;
use std::sync::Arc;
use std::sync::mpsc::sync_channel;
use std::thread;

use vrf_container::{
    ChunkIterator, ChunkType, ContainerError, Preamble, decompress_replay_data_with_trailing,
};
use vrf_export::{CheckpointIdentity, NetGuidRecord};
use vrf_frame::{FrameError, FrameSkips, walk_demo_frames};
use vrf_net::pipeline::ReplicationReader;
use vrf_schema::{NetGuidCache, NetGuidEntry, SchemaLimits};

use crate::error::{CliError, replication_reader};
use crate::sink::{ArrayRoutePlan, ChannelState, ExportSink, ExportStats, RecordBuffers};

/// What every pass needs from the preamble.
pub(crate) struct Replay<'a> {
    pub branch: &'a str,
    pub flags: u32,
    pub compressed: bool,
    pub encrypted: bool,
    first_chunk: usize,
}

impl<'a> Replay<'a> {
    pub fn new(preamble: &'a Preamble) -> Self {
        Self {
            branch: &preamble.header.replay_version.branch,
            flags: preamble.header.flags,
            compressed: preamble.info.compressed,
            encrypted: preamble.info.encrypted,
            first_chunk: preamble.remaining_offset,
        }
    }

    /// Each chunk's type and payload in file order, ending after the first
    /// error. `next_chunk` refuses a size that runs past the file, so the
    /// slice is in bounds.
    pub fn chunks<'d>(
        &self,
        data: &'d [u8],
    ) -> impl Iterator<Item = Result<(ChunkType, &'d [u8]), ContainerError>> + 'd {
        let mut chunks = Some(ChunkIterator::new(data, self.first_chunk));
        std::iter::from_fn(move || {
            let next = chunks.as_mut()?.next_chunk();
            let Ok(Some(c)) = next else {
                chunks = None;
                return next.err().map(Err);
            };
            Some(Ok((
                c.chunk_type,
                &data[c.data_offset..][..c.size_in_bytes as usize],
            )))
        })
    }
}

/// One chunk as [`for_each_chunk`] hands it over.
pub(crate) enum Chunk<'d> {
    /// Decompressed frames, borrowed from a buffer the walk reuses for the next
    /// chunk, and the payload bytes no reader consumed
    /// (`decompress_replay_data_with_trailing`).
    ReplayData(&'d [u8], usize),
    Checkpoint(&'d [u8]),
    #[cfg_attr(not(feature = "export"), allow(dead_code))]
    Event(&'d [u8]),
}

/// Call `on_chunk` for every ReplayData, Checkpoint and Event chunk in file
/// order, and return how many chunks had a type no reader knows: counted, zero
/// included, so a build that adds one cannot pass unseen. A Header chunk after
/// the preamble's is skipped (`inspect` counts it). A helper thread
/// decompresses the next ReplayData chunk while `on_chunk` handles the ones
/// before it (Oodle is ~20% of `validate` and order-free); errors still reach
/// the caller at their own chunk, and an early return stops the helper.
pub(crate) fn for_each_chunk(
    data: &[u8],
    replay: &Replay<'_>,
    mut on_chunk: impl FnMut(Chunk<'_>) -> Result<(), CliError>,
) -> Result<u64, CliError> {
    let (compressed, encrypted) = (replay.compressed, replay.encrypted);
    thread::scope(|scope| {
        // Rendezvous: the helper holds at most one decompressed chunk ahead.
        let (tx, rx) = sync_channel(0);
        let chunks = replay.chunks(data).map_while(Result::ok);
        scope.spawn(move || {
            for (_, payload) in chunks.filter(|(kind, _)| *kind == ChunkType::ReplayData) {
                let plain = decompress_replay_data_with_trailing(payload, compressed, encrypted);
                if tx.send(plain).is_err() {
                    return;
                }
            }
        });
        let mut unknown = 0;
        for chunk in replay.chunks(data) {
            let (kind, payload) = chunk?;
            let plain;
            on_chunk(match kind {
                ChunkType::ReplayData => {
                    // Closed early only by a panic, which the scope re-raises.
                    let decompressed = rx.recv().map_err(|_| {
                        CliError::Usage("the decompression thread stopped".to_owned())
                    })?;
                    let unread;
                    (plain, unread) = decompressed?;
                    Chunk::ReplayData(&plain, unread)
                }
                ChunkType::Checkpoint => Chunk::Checkpoint(payload),
                ChunkType::Event => Chunk::Event(payload),
                ChunkType::Header => continue,
                ChunkType::Unknown(_) => {
                    unknown += 1;
                    continue;
                }
            })?;
        }
        Ok(unknown)
    })
}

/// One replication stream -- the ReplayData stream, or one checkpoint
/// snapshot -- and what walking it counted.
pub(crate) struct Pass<'a> {
    /// The branch's measured array routes, resolved once rather than per packet.
    array_routes: ArrayRoutePlan,
    flags: u32,
    pub cache: NetGuidCache,
    pub reader: ReplicationReader,
    pub channels: ChannelState,
    pub buffers: RecordBuffers,
    /// Packets walked, and so the next packet's id.
    pub packets: u32,
    pub frames: u32,
    pub frame_skips: FrameSkips,
    pub non_finite_frame_times: u64,
    /// The snapshot's block rows' checkpoint and
    /// running field-row and block offsets, advanced after every packet.
    pub block_scope: Option<(CheckpointIdentity, u64, u32)>,
    /// Ties the pass to the replay's branch borrow, which callers' types name.
    branch: PhantomData<&'a str>,
}

impl<'a> Pass<'a> {
    pub fn new(replay: &Replay<'a>) -> Result<Self, CliError> {
        Self::with_schema_limits(replay, SchemaLimits::default())
    }

    pub fn with_schema_limits(
        replay: &Replay<'a>,
        schema_limits: SchemaLimits,
    ) -> Result<Self, CliError> {
        Ok(Self {
            array_routes: ArrayRoutePlan::for_branch(replay.branch),
            flags: replay.flags,
            cache: NetGuidCache::with_limits(schema_limits),
            reader: replication_reader(replay.branch)?,
            channels: ChannelState::default(),
            buffers: RecordBuffers::default(),
            packets: 0,
            frames: 0,
            frame_skips: FrameSkips::default(),
            non_finite_frame_times: 0,
            block_scope: None,
            branch: PhantomData,
        })
    }

    /// Read every packet in `frames` through a fresh sink counting into
    /// `stats`, then hand its rows to `drain`. The first `drain` error is
    /// parked and later packets are skipped (the frame callback cannot return
    /// it); a frame error from the rest of the walk takes precedence.
    pub fn walk(
        &mut self,
        frames: &[u8],
        stats: &mut ExportStats,
        drain: impl FnMut(&mut RecordBuffers) -> Result<(), CliError>,
    ) -> Result<(), CliError> {
        self.walk_inner(frames, stats, true, drain)
    }

    /// The validation and diagnostic main passes consume every decode and
    /// counter, but no fields or movement records leave the packet.
    pub fn walk_for_stats(
        &mut self,
        frames: &[u8],
        stats: &mut ExportStats,
    ) -> Result<(), CliError> {
        debug_assert!(self.block_scope.is_none());
        debug_assert_eq!(
            self.buffers.movement_capture,
            crate::sink::MovementCapture::Rows
        );
        self.walk_inner(frames, stats, false, |_| Ok(()))
    }

    fn walk_inner(
        &mut self,
        frames: &[u8],
        stats: &mut ExportStats,
        retain_fields_and_movement: bool,
        mut drain: impl FnMut(&mut RecordBuffers) -> Result<(), CliError>,
    ) -> Result<(), CliError> {
        let array_routes = self.array_routes;
        let Self {
            cache,
            reader,
            channels,
            buffers,
            packets,
            ..
        } = self;
        let block_scope = &mut self.block_scope;
        let mut failed = None;
        let walk = walk_demo_frames(frames, self.flags, cache, |pkt, cache| {
            if failed.is_some() {
                return;
            }
            // The network reader uses signed packet IDs for partial
            // reassembly and provenance. Refuse the first unrepresentable
            // ID before either the reader or a consumer sees this packet.
            let Ok(packet_id) = i32::try_from(*packets) else {
                failed = Some(
                    FrameError::CountOverflow {
                        counter: "packet ID",
                    }
                    .into(),
                );
                return;
            };
            // Lent, not folded: the totals are counted in place.
            let mut packet = ExportSink::new(cache, channels, buffers, stats);
            packet.set_array_routes(array_routes);
            packet.retain_fields_and_movement = retain_fields_and_movement;
            if let Some((checkpoint, fields, blocks)) = block_scope {
                packet.enable_checkpoint_block_context(checkpoint.clone(), *fields, *blocks);
            }
            packet.time_ms = pkt.time_ms;
            packet.packet_id = *packets;
            reader.process_packet(pkt.data, packet_id, &mut packet);
            *packets += 1;
            if let Some((_, fields, blocks)) = block_scope {
                *fields += buffers.fields.len() as u64;
                *blocks += buffers.checkpoint_blocks.len() as u32;
            }
            if let Err(error) = drain(buffers) {
                failed = Some(error);
            }
        })?;
        if let Some(error) = failed {
            return Err(error);
        }
        self.frames = self
            .frames
            .checked_add(walk.frames)
            .ok_or(FrameError::CountOverflow {
                counter: "frame count",
            })?;
        self.frame_skips.absorb(walk.skipped);
        self.non_finite_frame_times += u64::from(walk.non_finite_times);
        Ok(())
    }

    /// End of stream: every bunch still in partial reassembly is counted and
    /// becomes a `buffers.partials` row. Until the stream stops, an
    /// unfinished partial cannot be told from one in flight.
    pub fn finish(&mut self) {
        let mut stats = ExportStats::default();
        let mut sink = ExportSink::new(
            &mut self.cache,
            &mut self.channels,
            &mut self.buffers,
            &mut stats,
        );
        self.reader.finish_with_sink(&mut sink);
    }
}

/// What the export keeps of the main pass once its tables are written: the
/// schema and the totals its manifest and summary report. The decode state
/// (reader, channels, record buffers) is gone, so a serial export's snapshot
/// pass does not run beside it.
#[cfg(feature = "export")]
pub(crate) struct PassSummary {
    pub cache: NetGuidCache,
    pub net: vrf_net::stats::NetStats,
    /// Players whose account is known, by their actor's GUID.
    pub players: Vec<(u32, crate::sink::PlayerIdentity)>,
    pub packets: u32,
    pub frames: u32,
    pub frame_skips: FrameSkips,
    pub non_finite_frame_times: u64,
}

#[cfg(feature = "export")]
impl Pass<'_> {
    /// Drop the decode state and keep the [`PassSummary`]. Call after
    /// [`Self::finish`] and after the last buffered row was written.
    pub fn into_summary(self) -> PassSummary {
        let mut players: Vec<_> = (self.channels.players().iter())
            .filter(|(_, id)| id.subject.is_some())
            .map(|(&guid, id)| (guid, id.clone()))
            .collect();
        players.sort_unstable_by_key(|(guid, _)| *guid);
        PassSummary {
            cache: self.cache,
            net: self.reader.into_stats(),
            players,
            packets: self.packets,
            frames: self.frames,
            frame_skips: self.frame_skips,
            non_finite_frame_times: self.non_finite_frame_times,
        }
    }
}

/// Stable final GUID rows for both main and independent checkpoint streams:
/// the cache's entries by GUID, borrowing their paths. A caller turns each
/// into a [`NetGuidRecord`] with [`net_guid_record`] as it writes, so the owned
/// copies never all exist at once.
pub(crate) fn sorted_net_guid_entries(cache: &NetGuidCache) -> Vec<NetGuidEntry<'_>> {
    let mut entries = cache.net_guid_entries();
    entries.sort_unstable_by_key(|entry| entry.net_guid);
    entries
}

pub(crate) fn net_guid_record(entry: &NetGuidEntry<'_>) -> NetGuidRecord {
    NetGuidRecord {
        net_guid: entry.net_guid,
        path: Arc::clone(entry.path),
        outer_net_guid: entry.outer_net_guid,
    }
}

/// [`sorted_net_guid_entries`] as owned rows.
pub(crate) fn net_guid_rows(cache: &NetGuidCache) -> Vec<NetGuidRecord> {
    sorted_net_guid_entries(cache)
        .iter()
        .map(net_guid_record)
        .collect()
}

#[cfg(test)]
#[path = "../tests/common/replay.rs"]
pub(crate) mod replay_fixtures;

#[cfg(test)]
mod tests {
    use vrf_container::parse_preamble;
    use vrf_testkit::{
        BitWrite, BitWriter, Info, add_i32, add_u32, chunk, header_payload, pack, replay_info,
    };

    use super::replay_fixtures::frame;
    use super::*;

    /// An unresolved actor ClassNetCache block emits one opaque field,
    /// regardless of how the branch interprets the byte of payload.
    fn open_packet(channel: u32) -> Vec<u8> {
        let mut payload = BitWriter::new();
        payload
            .int_packed(3)
            .extend_bits(&[false, true])
            .int_packed(8)
            .bits(42, 8);
        let mut bits = BitWriter::new();
        bits.extend_bits(&[true, true, false, false, true]) // control, open, close, paused, reliable
            .int_packed(channel)
            .extend_bits(&[false, false, false, false]) // exports, must be mapped, partial, Valorant
            .bit(true) // hardcoded channel name
            .int_packed(1)
            .serialized_int(payload.len() as u32, 2 * 1024 * 8)
            .extend_bits(&payload)
            .bit(true); // end-of-packet marker
        pack(&bits)
    }

    /// Every packet's sink counts into the one `ExportStats` the caller lent,
    /// so its tallies match the reader's across packets and walks.
    #[test]
    fn walk_accumulates_every_packets_sink_counters() {
        let preamble = test_preamble();
        let replay = Replay::new(&preamble);
        let mut pass = Pass::new(&replay).unwrap();
        let mut counts = Pass::new(&replay).unwrap();
        let mut stats = ExportStats::default();
        let mut counters = ExportStats::default();
        for channels in [[2, 4], [6, 8]] {
            let packets = channels.map(open_packet);
            let frames = frame(1.0, &[], 0, &[&packets[0], &packets[1]]);
            pass.walk(&frames, &mut stats, |rows| {
                assert_eq!(rows.fields.len(), 1);
                Ok(())
            })
            .unwrap();
            counts.walk_for_stats(&frames, &mut counters).unwrap();
            assert_eq!(counts.buffers.fields.capacity(), 0);
            assert_eq!(counters.counters(), stats.counters());
        }
        let net = pass.reader.stats();
        assert_eq!((net.actor_opens, net.content_blocks), (4, 4));
        assert_eq!((stats.actor_opens, stats.content_blocks), (4, 4));
        assert_eq!(counters.fields_emitted, 4);
    }

    fn test_preamble() -> Preamble {
        let mut data = replay_info(&Info::default());
        data.extend(chunk(0, &header_payload()));
        parse_preamble(&data).unwrap()
    }

    #[test]
    fn packet_ids_cannot_wrap_into_negative_provenance() {
        let preamble = test_preamble();
        let mut pass = Pass::new(&Replay::new(&preamble)).unwrap();
        pass.packets = i32::MAX as u32;
        let mut stats = ExportStats::default();
        let frames = frame(1.0, &[], 0, &[&open_packet(2), &open_packet(4)]);
        let mut seen = Vec::new();
        let result = pass.walk(&frames, &mut stats, |rows| {
            seen.push(rows.fields[0].packet_id);
            Ok(())
        });
        assert!(matches!(
            result,
            Err(CliError::Frame(FrameError::CountOverflow {
                counter: "packet ID"
            }))
        ));
        assert_eq!(seen, [i32::MAX as u32]);
        assert_eq!(pass.reader.stats().packets, 1);
    }

    #[test]
    fn frame_totals_cannot_wrap_across_chunks() {
        let preamble = test_preamble();
        let mut pass = Pass::new(&Replay::new(&preamble)).unwrap();
        pass.frames = u32::MAX - 1;
        let mut stats = ExportStats::default();
        let empty = frame(1.0, &[], 0, &[]);
        pass.walk_for_stats(&empty, &mut stats).unwrap();
        assert_eq!(pass.frames, u32::MAX);
        assert!(matches!(
            pass.walk_for_stats(&empty, &mut stats),
            Err(CliError::Frame(FrameError::CountOverflow {
                counter: "frame count"
            }))
        ));
        assert_eq!(pass.frames, u32::MAX);
    }

    /// An uncompressed ReplayData chunk of 4 frame bytes declaring
    /// `memory_size`: anything but 4 fails decompression.
    fn replay_data(memory_size: i32) -> Vec<u8> {
        let mut buf = Vec::new();
        add_u32(&mut buf, 0);
        add_u32(&mut buf, 60_000);
        add_i32(&mut buf, 4);
        add_i32(&mut buf, memory_size);
        buf.extend([0; 4]);
        chunk(1, &buf)
    }

    /// A chunk type no reader knows is counted, never handed over.
    #[test]
    fn unknown_chunk_types_are_counted() {
        let mut data = replay_info(&Info::default());
        data.extend(chunk(0, &header_payload()));
        data.extend(replay_data(4));
        data.extend(chunk(4, &[0; 64]));
        data.extend(chunk(0, &header_payload()));
        let preamble = parse_preamble(&data).unwrap();
        let mut handed = 0;
        let unknown = for_each_chunk(&data, &Replay::new(&preamble), |_| {
            handed += 1;
            Ok(())
        });
        assert_eq!((unknown.unwrap(), handed), (1, 1));
    }

    /// The helper decompresses ahead, yet a bad chunk's error arrives only
    /// after the chunk before it, and an `on_chunk` error wins over it.
    #[test]
    fn errors_arrive_at_their_own_chunk_and_on_chunk_errors_stop_the_walk() {
        let mut data = replay_info(&Info::default());
        data.extend(chunk(0, &header_payload()));
        for memory_size in [4, 5, 4] {
            data.extend(replay_data(memory_size));
        }
        let preamble = parse_preamble(&data).unwrap();
        let replay = Replay::new(&preamble);

        let mut walked = 0;
        let result = for_each_chunk(&data, &replay, |chunk| {
            walked += u32::from(matches!(chunk, Chunk::ReplayData(..)));
            Ok(())
        });
        assert!(matches!(result, Err(CliError::Container(_))), "{result:?}");
        assert_eq!(walked, 1, "the chunk before the bad one was walked first");

        let result = for_each_chunk(&data, &replay, |chunk| match chunk {
            Chunk::ReplayData(..) => Err(CliError::Usage("stop".into())),
            _ => Ok(()),
        });
        assert!(
            matches!(&result, Err(CliError::Usage(m)) if m == "stop"),
            "{result:?}"
        );
    }
}
