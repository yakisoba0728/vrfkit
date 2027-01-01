#![forbid(unsafe_code)]

//! Stream state and dispatch. Bunch callbacks run inline so that a valid
//! prefix can update channel and GUID state before the next header.

use crate::blocks::{Blocks, Position};
use crate::channel::Channel;
use crate::fragments::Fragments;
use crate::slots::Slots;
use crate::{
    BlockDecision, BlockEvent, BlockSink, BunchHeader, FrameError, NetStats, PartialPayloadReason,
    RawPacketReader, RejectedPartialFragment, Transform,
};
use std::convert::Infallible;
use vrf_base::{BitSpan, Cursor, Fault, ReadError};
use vrf_data::BuildId;
use vrf_records::{NetGuid, Registry, SchemaError, load_object};

/// State for exactly one stream. Share across ReplayData chunks. Start a
/// new reader with the checkpoint's own registry for every snapshot.
pub struct ReplicationReader {
    packets: RawPacketReader,
    stream: Stream,
}

struct Stream {
    channels: Slots<Channel>,
    fragments: Fragments,
    blocks: Blocks,
    stats: NetStats,
}

/// A packet borrows the engine's registry. Inline registration errors are
/// deferred until the packet ends. They prevent further writes in this
/// packet even if a later GUID would fit.
pub(crate) struct Packet<'a, S: ?Sized> {
    registry: &'a mut Registry,
    sink: &'a mut S,
    refusal: Option<SchemaError>,
}

impl<S: BlockSink + ?Sized> Packet<'_, S> {
    #[inline(always)]
    pub(crate) fn emit(&mut self, event: BlockEvent<'_>) -> Result<BlockDecision, S::Error> {
        self.sink.block(event, self.registry)
    }

    pub(crate) fn path(&self, guid: NetGuid) -> Option<&str> {
        if guid.is_valid() {
            self.registry.get_path_by_guid(guid.0)
        } else {
            None
        }
    }

    #[inline(always)]
    pub(crate) fn object(
        &mut self,
        input: &mut Cursor<'_>,
        exporting: bool,
    ) -> Result<NetGuid, SchemaError> {
        // An ordinary reference is just a packed integer. The default GUID
        // and package-map exports can carry recursively declared paths.
        if !exporting {
            let checkpoint = input.clone();
            let guid = NetGuid(input.packed()?);
            if !guid.is_default() {
                return Ok(guid);
            }
            *input = checkpoint;
        }
        self.object_with_paths(input, exporting)
    }

    #[cold]
    fn object_with_paths(
        &mut self,
        input: &mut Cursor<'_>,
        exporting: bool,
    ) -> Result<NetGuid, SchemaError> {
        load_object(input, exporting, 4096, 0, &mut |id, path, outer| {
            if self.refusal.is_none() {
                self.refusal = self.registry.set_net_guid_path(id, path, Some(outer)).err();
            }
        })
    }
}

impl ReplicationReader {
    /// Refuse an unknown full branch before allocating stream state.
    pub fn new(branch: &str) -> Result<Self, Fault> {
        Self::from_branch(branch)
    }

    /// Select the exact payload transform named in the header.
    pub fn from_branch(branch: &str) -> Result<Self, Fault> {
        Ok(Self::from_transform(Transform::require(branch)?))
    }

    #[must_use]
    pub fn from_build(build: BuildId) -> Self {
        Self::from_transform(Transform::from_build(build))
    }

    #[must_use]
    pub fn from_transform(transform: Transform) -> Self {
        Self {
            packets: RawPacketReader::new(),
            stream: Stream {
                channels: Slots::default(),
                fragments: Fragments::default(),
                blocks: Blocks::new(transform),
                stats: NetStats::default(),
            },
        }
    }

    #[must_use]
    pub fn stats(&self) -> &NetStats {
        &self.stream.stats
    }

    /// Call [Self::finish_with_sink] or [Self::finish] first to count
    /// fragments still pending at the end of the stream.
    #[must_use]
    pub fn into_stats(self) -> NetStats {
        self.stream.stats
    }

    /// Process one frame packet. Structural packet and block failures are
    /// counted locally. A registry refusal is a frame schema error. A sink
    /// failure stops delivery and preserves its original error value.
    pub fn process_packet<S: BlockSink + ?Sized>(
        &mut self,
        data: &[u8],
        packet_id: i32,
        registry: &mut Registry,
        sink: &mut S,
    ) -> Result<(), ReadError<S::Error>> {
        let mut packet = Packet {
            registry,
            sink,
            refusal: None,
        };
        let stream = &mut self.stream;
        stream.stats.packets += 1;
        let report = self
            .packets
            .scan::<false, _>(data, packet_id, |index, h, payload| {
                stream.bunch(&mut packet, index, h, payload)
            })
            .map_err(ReadError::Consumer)?;
        if report.is_malformed {
            stream.stats.malformed_packets += 1;
            stream.stats.framing_residuals.malformed_packet_bits += report.malformed_bits;
            stream.fragments.interrupt();
        }
        if let Some(reason) = packet.refusal {
            return Err(Fault::from(FrameError::Schema(reason)).into());
        }
        Ok(())
    }

    /// Account for unfinished chains and emit their evidence in ascending
    /// channel order. A second finish has no effect.
    pub fn finish_with_sink<S: BlockSink + ?Sized>(
        &mut self,
        registry: &Registry,
        sink: &mut S,
    ) -> Result<(), S::Error> {
        self.stream.finish(|row| {
            sink.block(BlockEvent::RejectedPartial(row), registry)
                .map(drop)
        })
    }

    /// Count unfinished chains without retaining any rows.
    pub fn finish(&mut self) {
        let Ok(()) = self.stream.finish(|_| Ok::<_, Infallible>(()));
    }
}

impl Stream {
    fn bunch<S: BlockSink + ?Sized>(
        &mut self,
        packet: &mut Packet<'_, S>,
        index: u32,
        h: &BunchHeader,
        payload: BitSpan<'_>,
    ) -> Result<(), S::Error> {
        let stats = &mut self.stats;
        let global = stats.bunches;
        stats.bunches += 1;
        let channel = if h.channel_limit_error {
            None
        } else {
            self.channels.admit(h.channel_index)
        };
        if let Some(channel) = channel {
            channel.bunches += 1;
            let position = Position {
                packet: h.packet_id,
                local: index,
                global,
                channel: channel.bunches,
            };
            if !h.partial {
                self.blocks
                    .bunch(h, payload, position, channel, stats, packet)?;
            } else if let Some(chain) = self.fragments.push(*h, payload, channel, stats, |row| {
                packet.emit(BlockEvent::RejectedPartial(row)).map(drop)
            })? {
                let assembled = chain.completed_header(h);
                self.blocks
                    .bunch(&assembled, chain.span(), position, channel, stats, packet)?;
                self.fragments.recycle(chain);
            }
        } else {
            stats.channel_state_limit_failures += 1;
            if h.partial {
                stats.partial_bunches += 1;
                let row = RejectedPartialFragment::current(
                    h,
                    payload,
                    PartialPayloadReason::ChannelStateLimit,
                );
                packet.emit(BlockEvent::RejectedPartial(row))?;
            }
            stats.bunch_header_failures += 1;
            stats.skipped_bits += payload.bit_len();
            if let Some(existing) = self.channels.get_mut(h.channel_index) {
                existing.abandon_open(h, stats);
            }
        }
        // Even a refused fragment can close the channel. An attempted
        // reopen is resolved first so it cannot close the wrong actor.
        if h.close {
            self.close(h, packet)?;
        }
        Ok(())
    }

    #[cold]
    fn close<S: BlockSink + ?Sized>(
        &mut self,
        h: &BunchHeader,
        packet: &mut Packet<'_, S>,
    ) -> Result<(), S::Error> {
        let channel_index = h.channel_index;
        if let Some(actor_net_guid) = self
            .channels
            .get_mut(channel_index)
            .and_then(Channel::close)
        {
            self.stats.actor_closes += 1;
            packet.emit(BlockEvent::ActorClose {
                channel_index,
                actor_net_guid,
                dormant: h.dormant,
            })?;
        }
        if !h.dormant {
            if self.channels.remove(channel_index) {
                packet.sink.retire_channel(channel_index);
            }
            if let Some(chain) = self.fragments.take(channel_index) {
                self.stats.partial_channel_close += 1;
                self.stats.partial_errors += 1;
                self.stats.skipped_bits += chain.span().bit_len();
                let row = chain.rejected(PartialPayloadReason::ChannelClosed, Some(h.packet_id));
                packet.emit(BlockEvent::RejectedPartial(row))?;
                self.fragments.recycle(chain);
            }
        }
        Ok(())
    }

    fn finish<E>(
        &mut self,
        mut emit: impl FnMut(RejectedPartialFragment<'_>) -> Result<(), E>,
    ) -> Result<(), E> {
        for index in self.fragments.unfinished() {
            let Some(chain) = self.fragments.take(index) else {
                continue;
            };
            if let Some(channel) = self.channels.get_mut(index) {
                channel.discard_opening(&mut self.stats);
            }
            self.stats.unfinished_partials += 1;
            self.stats.unfinished_partial_bits += chain.span().bit_len();
            emit(chain.rejected(PartialPayloadReason::EndOfStream, None))?;
        }
        Ok(())
    }
}
