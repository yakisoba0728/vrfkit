#![forbid(unsafe_code)]

//! Content headers are plaintext. A malformed header loses its window to
//! the end of the bunch. Once a length fits, any failure is block-local.

use crate::channel::{Actor, Channel};
use crate::field;
use crate::packet::header_word;
use crate::replication::Packet;
use crate::stats::{DiagnosticEvent, SkipReason};
use crate::{
    BlockDecision, BlockEvent, BlockSink, BunchHeader, ContentBlockContext, ContentBlockHeader,
    NetStats, Transform, seed_for,
};
use vrf_base::{BitSpan, Cursor};
use vrf_records::{NetGuid, SchemaError};

pub(crate) struct Blocks {
    transform: Transform,
    decoded: Vec<u8>,
}

// The cursor may use the full scratch allocation for lookahead. Only
// slices of the current block's exact byte window can leave the parser.
pub(crate) struct Decoded<'a> {
    pub(crate) visible: BitSpan<'a>,
    pub(crate) cursor: Cursor<'a>,
}

const LOOKAHEAD: usize = 7;

/// Positions refer to the completing bunch. The initial packet belongs to
/// the assembled header and is intentionally independent.
#[derive(Clone, Copy)]
pub(crate) struct Position {
    pub(crate) packet: i32,
    pub(crate) local: u32,
    pub(crate) global: u64,
    pub(crate) channel: u64,
}

struct Bunch<'a> {
    header: &'a BunchHeader,
    position: Position,
    actor: Actor,
    block_index: u32,
}

struct Failure {
    reason: SkipReason,
    header: Option<ContentBlockHeader>,
    bits: Option<u32>,
    consumed: u64,
    remaining: u64,
    skipped: u64,
}

impl Blocks {
    pub(crate) fn new(transform: Transform) -> Self {
        Self {
            transform,
            decoded: vec![0; vrf_base::MAX_PACKET_SIZE_BYTES as usize + LOOKAHEAD],
        }
    }

    pub(crate) fn bunch<S: BlockSink + ?Sized>(
        &mut self,
        header: &BunchHeader,
        payload: BitSpan<'_>,
        position: Position,
        channel: &mut Channel,
        stats: &mut NetStats,
        packet: &mut Packet<'_, S>,
    ) -> Result<(), S::Error> {
        let mut input = payload.cursor();
        let Some(actor) = channel.prepare(header, &mut input, stats, packet)? else {
            return Ok(());
        };
        let mut bunch = Bunch {
            header,
            position,
            actor,
            block_index: 0,
        };
        while !input.at_end() {
            let (block, bits) = match frame(&mut input, actor.guid, packet) {
                Ok(bounds) => bounds,
                Err(error) => {
                    bunch.report(error, stats, packet);
                    break;
                }
            };
            let context = ContentBlockContext {
                channel_index: header.channel_index,
                actor_net_guid: actor.guid,
                archetype_net_guid: actor.archetype,
                initial_packet_id: header.packet_id,
                completion_packet_id: position.packet,
                bunch_index: position.global,
                block_index: bunch.block_index,
            };
            let reply = packet.emit(BlockEvent::ContentBlock {
                context: &context,
                header: &block,
                bit_count: bits,
            })?;
            stats.content_blocks += 1;
            if block.is_deleted {
                stats.deleted_blocks += 1;
            } else if block.has_rep_layout {
                stats.rep_layout_blocks += 1;
            } else {
                stats.class_net_cache_blocks += 1;
            }
            if bits != 0 {
                let start = input.bit_pos();
                let Some(window) = self.decode(&mut input, bits, actor.guid) else {
                    bunch.report(
                        Failure {
                            reason: SkipReason::ParseFailure,
                            header: Some(block),
                            bits: Some(bits),
                            consumed: start,
                            remaining: input.len_bits() - start,
                            skipped: bits.into(),
                        },
                        stats,
                        packet,
                    );
                    input
                        .skip_bits(u64::from(bits))
                        .expect("validated block extent");
                    bunch.block_index += 1;
                    continue;
                };
                let count = match reply {
                    BlockDecision::FunctionCount(n) => n,
                    _ => 0,
                };
                let functions = (!block.has_rep_layout).then_some(count);
                field::dispatch(window, actor.guid, functions, stats, packet)?;
            }
            bunch.block_index += 1;
        }
        Ok(())
    }

    #[inline]
    fn decode(&mut self, input: &mut Cursor<'_>, bits: u32, actor: NetGuid) -> Option<Decoded<'_>> {
        let len = bits.div_ceil(8) as usize;
        if self.decoded.len() < len + LOOKAHEAD {
            self.decoded.resize(len + LOOKAHEAD, 0);
        }
        // Never lend the stale suffix, including through BitSpan::data().
        let bytes = &mut self.decoded[..len];
        let seed = seed_for(bits as usize, actor.0);
        self.transform
            .decode_from(input, bits as usize, seed, bytes)
            .ok()?;
        Some(Decoded {
            visible: BitSpan::with_bit_len(&self.decoded[..len], bits.into()).expect("window fits"),
            cursor: Cursor::with_bit_len(&self.decoded, bits.into()).expect("scratch fits"),
        })
    }
}

// Actor and stable object blocks consist only of flags, an optional
// object index, and the size. Peek once for the two common forms. On a
// miss the cursor is unchanged, so the full parser owns all diagnostics.
#[inline]
fn short_frame(input: &mut Cursor<'_>, actor: NetGuid) -> Option<(ContentBlockHeader, u32)> {
    let word = match header_word(input) {
        Some(word) => word,
        None => input
            .clone()
            .read_bits(input.remaining().min(43) as u32)
            .ok()?,
    };
    let mut block = ContentBlockHeader {
        is_actor: word & 2 != 0,
        has_rep_layout: word & 1 != 0,
        outer_net_guid: actor,
        ..ContentBlockHeader::default()
    };
    let mut prefix = 2;
    if !block.is_actor {
        let raw = (word >> 2) as u32;
        let width = (!raw & 0x10101).trailing_zeros() + 8;
        if width > 24 {
            return None;
        }
        let groups = ((raw >> 1) & 0x7f) | ((raw >> 2) & 0x3f80) | ((raw >> 3) & 0x1f_c000);
        let object = NetGuid(groups & (u32::MAX >> (32 - width / 8 * 7)));
        if object.is_default() || (word >> (prefix + width)) & 1 == 0 {
            return None;
        }
        block.object_net_guid = object;
        block.is_stably_named = true;
        prefix += width + 1;
    }
    let size = (word >> prefix) as u32;
    if size & 0x101 == 0x101 {
        return None;
    }
    let long = size & 1;
    let bits = ((size >> 1) & 127) | (((size >> 2) & 0x3f80) * long);
    let consumed = u64::from(prefix + 8 + long * 8);
    if consumed + u64::from(bits) > input.remaining() {
        return None;
    }
    input.skip_bits(consumed).ok()?;
    Some((block, bits))
}

#[inline]
fn frame<S: BlockSink + ?Sized>(
    input: &mut Cursor<'_>,
    actor: NetGuid,
    packet: &mut Packet<'_, S>,
) -> Result<(ContentBlockHeader, u32), Failure> {
    if let Some(bounds) = short_frame(input, actor) {
        return Ok(bounds);
    }
    full_frame(input, actor, packet)
}

#[inline(never)]
fn full_frame<S: BlockSink + ?Sized>(
    input: &mut Cursor<'_>,
    actor: NetGuid,
    packet: &mut Packet<'_, S>,
) -> Result<(ContentBlockHeader, u32), Failure> {
    let start = input.bit_pos();
    let skipped = input.remaining();
    let header = read_header(input, actor, packet).map_err(|_| Failure {
        reason: SkipReason::HeaderReadError,
        header: None,
        bits: None,
        consumed: start,
        remaining: input.remaining(),
        skipped,
    })?;
    if header.is_deleted {
        return Ok((header, 0));
    }
    let size_at = input.bit_pos();
    let bits = input.packed().map_err(|_| Failure {
        reason: SkipReason::ContentBitsReadError,
        header: Some(header),
        bits: None,
        consumed: size_at,
        remaining: input.remaining(),
        skipped,
    })?;
    if u64::from(bits) > input.remaining() {
        return Err(Failure {
            reason: SkipReason::ContentBitsOverrun {
                declared_content_bits: bits,
                available_bits: input.remaining(),
            },
            header: Some(header),
            bits: Some(bits),
            consumed: input.bit_pos(),
            remaining: input.remaining(),
            skipped,
        });
    }
    Ok((header, bits))
}

#[inline]
fn read_header<S: BlockSink + ?Sized>(
    input: &mut Cursor<'_>,
    actor: NetGuid,
    packet: &mut Packet<'_, S>,
) -> Result<ContentBlockHeader, SchemaError> {
    let mut header = ContentBlockHeader {
        has_rep_layout: input.read_bit()?,
        is_actor: input.read_bit()?,
        outer_net_guid: actor,
        ..ContentBlockHeader::default()
    };
    if !header.is_actor {
        header.object_net_guid = packet.object(input, false)?;
        header.is_stably_named = input.read_bit()?;
        if !header.is_stably_named {
            if input.read_bit()? {
                header.is_deleted = true;
                header.delete_flags = input.read_u8()?;
            } else {
                header.class_net_guid = packet.object(input, false)?;
                header.has_class_net_guid = true;
                if header.class_net_guid.is_valid() {
                    if !input.read_bit()? {
                        header.outer_net_guid = packet.object(input, false)?;
                    }
                } else {
                    header.is_deleted = true;
                }
            }
        }
    }
    Ok(header)
}

impl Bunch<'_> {
    #[cold]
    fn report<S: BlockSink + ?Sized>(
        &self,
        failure: Failure,
        stats: &mut NetStats,
        packet: &Packet<'_, S>,
    ) {
        match failure.reason {
            SkipReason::ContentBitsOverrun { .. } => stats.malformed_content_blocks += 1,
            SkipReason::ParseFailure => stats.transform_failures += 1,
            SkipReason::HeaderReadError | SkipReason::ContentBitsReadError => {
                stats.content_block_framing_failures += 1
            }
        }
        stats.skipped_bits += failure.skipped;
        stats.record_diagnostic(|| DiagnosticEvent {
            reason: failure.reason,
            packet_id: self.position.packet,
            bunch_index_in_packet: self.position.local,
            global_bunch_index: self.position.global,
            channel_bunch_index: self.position.channel,
            channel_index: self.header.channel_index,
            actor_net_guid: self.actor.guid.0,
            actor_path: packet.path(self.actor.guid).map(str::to_owned),
            archetype_net_guid: self.actor.archetype.0,
            class_path: packet.path(self.actor.archetype).map(str::to_owned),
            bunch_flags: self.header.into(),
            payload_bit_count: self.header.payload_bit_count,
            consumed_bits: failure.consumed,
            remaining_bits: failure.remaining,
            content_block_header: failure.header.as_ref().map(Into::into),
            content_bits: failure.bits,
            block_index_in_bunch: self.block_index,
            bits_skipped: failure.skipped,
        });
    }
}

#[cfg(test)]
mod tests;
