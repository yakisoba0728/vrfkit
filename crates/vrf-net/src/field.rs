#![forbid(unsafe_code)]

//! Property and RPC record framing. The same checked record walker drives
//! standalone inspection and the replication pipeline. A malformed record
//! never retracts earlier deliveries.

use crate::blocks::Decoded;
use crate::replication::Packet;
use crate::{
    BlockDecision, BlockEvent, BlockSink, NetStats, StreamFailure, StreamFailureCause as Cause,
    StreamKind,
};
use std::convert::Infallible;
use vrf_base::{BitSpan, Cursor, Fault};
use vrf_records::NetGuid;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FieldError {
    #[error("bit read error: {0}")]
    Bit(#[from] Fault),
    #[error("ClassNetCache block for an unresolved group: function count unknown")]
    UnresolvedFunctionCount,
}

/// Low-level inspection of a decoded field or RPC stream.
pub trait FieldSink {
    fn on_field(&mut self, handle: u32, bit_count: u32, reader: Cursor<'_>);
    fn on_rpc(&mut self, handle: u32, bit_count: u32, reader: Cursor<'_>);
}

/// Walk properties, consuming any trailing bytes after the terminator.
/// Returns (field count, unparsed bits), including a post-terminator tail.
pub fn parse_rep_layout<S: FieldSink + ?Sized>(
    input: &mut Cursor<'_>,
    sink: &mut S,
) -> Result<(u32, u64), FieldError> {
    let Ok((count, end)) = walk::<true, Infallible>(input.span(), input, 0, |handle, span| {
        sink.on_field(handle, span.bit_len() as u32, span.cursor());
        Ok(())
    });
    Ok((count, end.remainder(input)?))
}

/// Walk RPCs with a known function table size. The handle uses a minimum
/// capacity of two. Zero signifies an unknown table and is an error.
pub fn parse_class_net_cache<S: FieldSink + ?Sized>(
    input: &mut Cursor<'_>,
    function_count: u32,
    sink: &mut S,
) -> Result<(u32, u64), FieldError> {
    let Ok((count, end)) =
        walk::<false, Infallible>(input.span(), input, function_count, |handle, span| {
            sink.on_rpc(handle, span.bit_len() as u32, span.cursor());
            Ok(())
        });
    Ok((count, end.remainder(input)?))
}

enum End {
    Complete,
    Tail,
    Unresolved,
    Abandon {
        at: u64,
        handle: u32,
    },
    Read {
        at: u64,
        handle: Option<u32>,
        error: Fault,
    },
}

impl End {
    fn remainder(self, input: &mut Cursor<'_>) -> Result<u64, FieldError> {
        let bits = match self {
            Self::Complete => 0,
            Self::Tail => input.remaining(),
            Self::Abandon { at, .. } => input.len_bits() - at,
            Self::Read { error, .. } => return Err(error.into()),
            Self::Unresolved => return Err(FieldError::UnresolvedFunctionCount),
        };
        input.skip_remaining();
        Ok(bits)
    }
}

/// Return the prefix count even on malformed input. Only a consumer error
/// aborts the packet. An overrun charges from the start of the record,
/// whereas a packed integer read error charges the whole block.
#[inline]
fn walk<'a, const LAYOUT: bool, E>(
    window: BitSpan<'a>,
    input: &mut Cursor<'_>,
    functions: u32,
    mut record: impl FnMut(u32, BitSpan<'a>) -> Result<(), E>,
) -> Result<(u32, End), E> {
    if LAYOUT {
        if let Err(error) = input.read_bit() {
            return Ok((
                0,
                End::Read {
                    at: 0,
                    handle: None,
                    error,
                },
            ));
        }
    } else if functions == 0 {
        return Ok((0, End::Unresolved));
    }

    let mut count = 0;
    let end = loop {
        let at = input.bit_pos();
        let (handle, size) = if LAYOUT {
            // Only a zero handle terminates this grammar. EOF between
            // properties is a failed handle read, even after a full field.
            match input.read_packed_field_header() {
                Ok(Some(pair)) => pair,
                Ok(None) if input.at_end() => break End::Complete,
                Ok(None) => break End::Tail,
                Err(error) => {
                    // On the rare failed fused read, recover the handle
                    // when it was the length word that failed.
                    let handle = failed_handle(input.span(), at);
                    break End::Read { at, handle, error };
                }
            }
        } else if input.at_end() {
            break End::Complete;
        } else if let Some(pair) = short_rpc(input, functions) {
            pair
        } else {
            let handle = match input.read_uint(functions.max(2)) {
                Ok(n) => n,
                Err(error) => {
                    break End::Read {
                        at,
                        handle: None,
                        error,
                    };
                }
            };
            if handle >= functions || input.remaining() < 8 {
                break End::Abandon { at, handle };
            }
            match input.packed() {
                Ok(n) => (handle, n),
                Err(error) => {
                    break End::Read {
                        at,
                        handle: Some(handle),
                        error,
                    };
                }
            }
        };
        // Only window borrows are published. The header cursor may use a
        // larger backing buffer for private lookahead at the end of a block.
        let Ok(body) = window.slice(input.bit_pos(), size.into()) else {
            break End::Abandon { at, handle };
        };
        input.skip_bits(size.into()).expect("same logical window");
        record(handle, body)?;
        count += 1;
    };
    Ok((count, end))
}

// One unaligned load covers a SerializeInt handle (at most 32 bits) and
// two packed size groups. The backing slice can extend beyond the block.
// Commit only a complete logical header. A miss leaves the scalar parser
// in charge of one-entry tables, long sizes and partial-read diagnostics.
#[inline]
fn short_rpc(input: &mut Cursor<'_>, functions: u32) -> Option<(u32, u32)> {
    if functions < 2 {
        return None;
    }
    let span = input.remaining_span();
    let offset = (span.start_bit() >> 3) as usize;
    let bytes = span.data().get(offset..offset + 8)?;
    let word = u64::from_le_bytes(bytes.try_into().unwrap()) >> (span.start_bit() & 7);
    let width = functions.ilog2();
    let high = 1 << width;
    let low = word as u32 & (high - 1);
    let handle_bits = width + u32::from(low < functions - high);
    let raw = (word >> handle_bits) as u32;
    if raw & 0x101 == 0x101 {
        return None;
    }
    let extra = raw & 1;
    input
        .skip_bits(u64::from(handle_bits + 8 + extra * 8))
        .ok()?;
    let handle = word & ((1 << handle_bits) - 1);
    let size = ((raw >> 1) & 127) | (((raw >> 2) & 0x3f80) * extra);
    Some((handle as u32, size))
}

#[cold]
fn failed_handle(window: BitSpan<'_>, at: u64) -> Option<u32> {
    let mut probe = window.cursor();
    probe.skip_bits(at).ok()?;
    probe.packed().ok()?.checked_sub(1)
}

pub(crate) fn dispatch<S: BlockSink + ?Sized>(
    decoded: Decoded<'_>,
    actor: NetGuid,
    functions: Option<u32>,
    stats: &mut NetStats,
    packet: &mut Packet<'_, S>,
) -> Result<(), S::Error> {
    let mut input = decoded.cursor;
    let window = decoded.visible;
    let (kind, end) = match functions {
        None => {
            let (count, end) = walk::<true, _>(window, &mut input, 0, |handle, payload| {
                packet.emit(BlockEvent::Field { handle, payload }).map(drop)
            })?;
            stats.fields += u64::from(count);
            (StreamKind::RepLayout, end)
        }
        Some(functions) => {
            let (count, end) =
                walk::<false, _>(window, &mut input, functions, |handle, payload| {
                    packet.emit(BlockEvent::Rpc { handle, payload }).map(drop)
                })?;
            stats.rpcs += u64::from(count);
            (StreamKind::Rpc, end)
        }
    };
    let length = window.bit_len();
    let (cause, remaining, offset, handle) = match end {
        End::Complete => return Ok(()),
        End::Tail => {
            let remainder = window
                .slice(input.bit_pos(), input.remaining())
                .expect("tail fits");
            return tail(remainder, actor, stats, packet);
        }
        End::Read { at, handle, .. } => (Cause::ReadError, input.remaining(), at, handle),
        End::Abandon { at, handle } => (Cause::AbandonedTail, length - at, at, Some(handle)),
        End::Unresolved => (Cause::UnresolvedFunctionCount, length, 0, None),
    };
    let failure = StreamFailure {
        kind,
        actor_net_guid: actor,
        bit_count: length as u32,
        function_count: functions.unwrap_or(0),
        consumed_bits: length - remaining,
        remaining_bits: remaining,
        cause,
        record_handle: handle,
        record_offset: Some(offset),
        payload_preserved: cause == Cause::UnresolvedFunctionCount,
    };
    let charge = if cause == Cause::AbandonedTail {
        remaining
    } else {
        length
    };
    report(failure, window, charge, stats, packet)
}

fn tail<S: BlockSink + ?Sized>(
    payload: BitSpan<'_>,
    actor_net_guid: NetGuid,
    stats: &mut NetStats,
    packet: &mut Packet<'_, S>,
) -> Result<(), S::Error> {
    let decision = packet.emit(BlockEvent::RepLayoutTail {
        actor_net_guid,
        payload,
    })?;
    let (cause, payload_preserved) = match decision {
        BlockDecision::TailDecoded { rpc_count } => {
            stats.rpcs += u64::from(rpc_count);
            return Ok(());
        }
        BlockDecision::TailPreserved { cause } => (cause, true),
        BlockDecision::TailUnpreserved { cause } => (cause, false),
        _ => (Cause::UnverifiedRepLayoutTail, false),
    };
    let failure = StreamFailure {
        kind: StreamKind::Rpc,
        actor_net_guid,
        bit_count: payload.bit_len() as u32,
        function_count: 0,
        consumed_bits: 0,
        remaining_bits: payload.bit_len(),
        cause,
        record_handle: None,
        record_offset: None,
        payload_preserved,
    };
    report(failure, payload, payload.bit_len(), stats, packet)
}

fn report<S: BlockSink + ?Sized>(
    failure: StreamFailure,
    payload: BitSpan<'_>,
    charge: u64,
    stats: &mut NetStats,
    packet: &mut Packet<'_, S>,
) -> Result<(), S::Error> {
    packet.emit(BlockEvent::StreamFailure {
        failure: &failure,
        payload,
    })?;
    match failure.kind {
        StreamKind::RepLayout => stats.field_stream_failures += 1,
        StreamKind::Rpc => stats.rpc_stream_failures += 1,
    }
    stats.skipped_bits += charge;
    stats.unresolved_rpc_payloads_preserved += u64::from(failure.payload_preserved);
    Ok(())
}

#[test]
fn rpc_probe_checks_the_logical_window_before_committing() {
    use vrf_testkit::{BitWrite, pack};

    for functions in [2u32, 3, 31, 32, 57, 1 << 31, u32::MAX] {
        for handle in [0, 1, functions / 2, functions - 1] {
            for size in [0, 1, 127, 128, 16383, 16384, u32::MAX] {
                for align in 0..8 {
                    let mut bits = vec![true; align];
                    bits.serialized_int(handle, functions).int_packed(size);
                    let len = (bits.len() - align) as u64;
                    bits.resize(bits.len() + 64, true);
                    let data = pack(&bits);
                    for cut in 0..=len {
                        let mut input = BitSpan::new(&data, align as u64, cut).unwrap().cursor();
                        let expected = (cut == len && size < 16384).then_some((handle, size));
                        assert_eq!(short_rpc(&mut input, functions), expected);
                        assert_eq!(input.bit_pos(), if expected.is_some() { len } else { 0 });
                    }
                }
            }
        }
    }
}
