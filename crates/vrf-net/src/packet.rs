#![forbid(unsafe_code)]

//! One sentinel-terminated packet contains a sequence of bounded bunches.
//! Sequence numbers advance only after the complete payload fits.

use crate::PartialPayloadReason;
use crate::slots::Slots;
use std::convert::Infallible;
use vrf_base::{
    BitSpan, Cursor, Fault, MAX_ACTIVE_PARTIAL_BUNCHES, MAX_ARCHIVE_FSTRING_BYTES,
    MAX_PACKET_SIZE_BITS,
};
use vrf_records::FxHashMap;

// A physical word has at least 57 usable bits at any alignment. It may
// extend beyond the logical window. Callers must check the full header
// extent before advancing or publishing anything derived from it.
#[inline]
pub(crate) fn header_word(input: &Cursor<'_>) -> Option<u64> {
    let span = input.remaining_span();
    let offset = (span.start_bit() >> 3) as usize;
    let bytes = span.data().get(offset..offset + 8)?;
    Some(u64::from_le_bytes(bytes.try_into().unwrap()) >> (span.start_bit() & 7))
}

/// The raw close code is retained, including codes treated as destruction.
/// Only code 1 makes the channel dormant.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BunchHeader {
    pub packet_id: i32,
    pub channel_index: u32,
    pub channel_sequence: i32,
    pub open: bool,
    pub close: bool,
    pub close_reason: u8,
    pub dormant: bool,
    pub replication_paused: bool,
    pub reliable: bool,
    pub has_package_map_exports: bool,
    pub has_must_be_mapped_guids: bool,
    pub partial: bool,
    pub partial_initial: bool,
    pub partial_final: bool,
    pub payload_bit_offset: i64,
    pub payload_bit_count: i32,
    pub channel_limit_error: bool,
    /// Sequence-only verdict when using [RawPacketReader].
    pub partial_error: Option<PartialPayloadReason>,
    pub partial_completed: bool,
}

impl BunchHeader {
    #[inline]
    fn read(&mut self, input: &mut Cursor<'_>) -> Result<(), Fault> {
        if !self.simple(input) {
            self.general(input)?;
        }
        self.payload_bit_offset = input.bit_pos() as i64;
        Ok(())
    }

    // A data bunch with a one- or two-byte index and an optional one-byte
    // hardcoded name takes at most 46 bits. Commit after checking its shape.
    #[inline]
    fn simple(&mut self, input: &mut Cursor<'_>) -> bool {
        const _: () = assert!(MAX_PACKET_SIZE_BITS == 1 << 14);
        let Some(word) = header_word(input) else {
            return false;
        };
        let packed = (word >> 3) as u32;
        if word & 1 != 0 || packed & 0x101 == 0x101 {
            return false;
        }
        let long = packed & 1;
        let shift = 11 + long * 8;
        let flags = (word >> shift) as u32;
        let reliable = (word >> 2) as u32 & 1;
        // No partial flag. A reliable bunch also needs the hardcoded name
        // flag and a packed name with no continuation.
        if (flags ^ 0x10) & (4 | (reliable * 0x30)) != 0 {
            return false;
        }
        let name_width = reliable * 9;
        let len = shift + 4 + name_width + 14;
        if input.skip_bits(len.into()).is_err() {
            return false;
        }
        self.channel_index = ((packed >> 1) & 127) | (((packed >> 2) & 0x3f80) * long);
        self.replication_paused = word & 2 != 0;
        self.reliable = reliable != 0;
        self.has_package_map_exports = flags & 1 != 0;
        self.has_must_be_mapped_guids = flags & 2 != 0;
        self.payload_bit_count = ((flags >> (4 + name_width)) & 0x3fff) as i32;
        true
    }

    #[cold]
    fn general(&mut self, input: &mut Cursor<'_>) -> Result<(), Fault> {
        if input.read_bit()? {
            self.open = input.read_bit()?;
            self.close = input.read_bit()?;
            if self.close {
                self.close_reason = input.read_uint(15)? as u8;
                self.dormant = self.close_reason == 1;
            }
        }
        self.replication_paused = input.read_bit()?;
        self.reliable = input.read_bit()?;
        self.channel_index = input.packed()?;
        self.has_package_map_exports = input.read_bit()?;
        self.has_must_be_mapped_guids = input.read_bit()?;
        self.partial = input.read_bit()?;
        input.skip_bits(1)?; // VALORANT extension precedes the partial flags.
        if self.partial {
            self.partial_initial = input.read_bit()?;
            self.partial_final = input.read_bit()?;
            if !self.reliable {
                self.channel_sequence = self.packet_id;
            }
        }
        if self.open || self.reliable {
            if input.read_bit()? {
                input.packed()?;
            } else {
                input.validate_fstring(MAX_ARCHIVE_FSTRING_BYTES)?;
                input.read_i32()?;
            }
        }
        self.payload_bit_count = input.read_uint(MAX_PACKET_SIZE_BITS)? as i32;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PacketReadResult {
    pub bunch_count: u32,
    pub is_malformed: bool,
    pub malformed_bits: u64,
    pub partial_error_count: u32,
    pub channel_limit_count: u32,
}

/// The sequence of the last accepted fragment. A malformed intervening
/// packet invalidates the number but keeps the assembly for later evidence.
#[derive(Clone, Copy)]
pub(crate) struct Sequence {
    last: Option<i32>,
    reliable: bool,
}

impl Sequence {
    pub(crate) fn start(h: &BunchHeader) -> Self {
        Self {
            last: Some(h.channel_sequence),
            reliable: h.reliable,
        }
    }

    pub(crate) fn interrupt(&mut self) {
        self.last = None;
    }

    pub(crate) fn follows(self, next: &BunchHeader) -> bool {
        let Some(previous) = self.last else {
            return false;
        };
        self.reliable == next.reliable
            && (previous.checked_add(1) == Some(next.channel_sequence)
                || (!self.reliable && previous == next.channel_sequence))
    }
}

/// Lightweight bunch inspection. Partial verdicts here describe sequence
/// alone. The replication pipeline instead checks its actual assemblies.
#[derive(Default)]
pub struct RawPacketReader {
    pub(crate) reliable: Slots<i32>,
    tracking: FxHashMap<u32, Sequence>,
}

impl RawPacketReader {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Borrow a checked payload directly from the packet on each visit.
    /// The frame layer enforces the 2 KiB transport limit. This lower
    /// layer also admits standalone name and header conformance inputs.
    pub fn read_packet<'a>(
        &mut self,
        data: &'a [u8],
        packet_id: i32,
        mut visit: impl FnMut(&BunchHeader, BitSpan<'a>),
    ) -> PacketReadResult {
        let Ok(report) = self.scan::<true, Infallible>(data, packet_id, |_, h, span| {
            visit(h, span);
            Ok(())
        });
        if report.is_malformed {
            self.tracking.values_mut().for_each(Sequence::interrupt);
        }
        report
    }

    pub(crate) fn scan<'a, const ADVISORY: bool, E>(
        &mut self,
        data: &'a [u8],
        packet_id: i32,
        mut accept: impl FnMut(u32, &BunchHeader, BitSpan<'a>) -> Result<(), E>,
    ) -> Result<PacketReadResult, E> {
        let mut report = PacketReadResult::default();
        let Some(&end) = data.last() else {
            return Ok(report);
        };
        if end == 0 || (data.len() as u64) > u64::MAX / 8 {
            report.is_malformed = true;
            report.malformed_bits = (data.len() as u64).saturating_mul(8);
            return Ok(report);
        }
        // The highest set bit is the sentinel. All bits below it are data.
        let bits = (data.len() as u64 - 1) * 8 + u64::from(end.ilog2());
        // A single short data bunch needs no per-channel state. Exclude
        // control, reliable, channel continuation and partial bits. The
        // declared length must account for everything up to the sentinel.
        if let Some(bytes) = data.first_chunk() {
            let word = u32::from_le_bytes(*bytes);
            let size = (word >> 15) & 0x3fff;
            if word & 0x200d == 0 && bits == u64::from(29 + size) {
                let header = BunchHeader {
                    packet_id,
                    channel_index: (word >> 4) & 127,
                    replication_paused: word & 2 != 0,
                    has_package_map_exports: word & (1 << 11) != 0,
                    has_must_be_mapped_guids: word & (1 << 12) != 0,
                    payload_bit_offset: 29,
                    payload_bit_count: size as i32,
                    ..BunchHeader::default()
                };
                let payload = BitSpan::new(data, 29, u64::from(size)).expect("complete bunch");
                accept(0, &header, payload)?;
                report.bunch_count = 1;
                return Ok(report);
            }
        }
        let mut input = Cursor::with_bit_len(data, bits).expect("sentinel is in the last byte");
        while !input.at_end() {
            let left = input.remaining();
            // Fill and borrow one header in place, including its flag bytes.
            let mut header = BunchHeader {
                packet_id,
                ..BunchHeader::default()
            };
            let next = header
                .read(&mut input)
                .and_then(|()| input.take(header.payload_bit_count as u64));
            let Ok(span) = next else {
                report.is_malformed = true;
                report.malformed_bits = left;
                break;
            };
            if header.reliable {
                self.sequence(&mut header);
            }
            if header.channel_limit_error {
                report.channel_limit_count += 1;
            } else if ADVISORY && header.partial {
                self.track(&mut header);
                report.partial_error_count += u32::from(header.partial_error.is_some());
            }
            if header.close && !header.dormant {
                self.reliable.remove(header.channel_index);
                if ADVISORY {
                    self.tracking.remove(&header.channel_index);
                }
            }
            accept(report.bunch_count, &header, span)?;
            report.bunch_count += 1;
        }
        Ok(report)
    }

    #[inline]
    fn sequence(&mut self, h: &mut BunchHeader) {
        match self.reliable.admit(h.channel_index) {
            Some(last) => {
                h.channel_limit_error = *last == i32::MAX;
                *last = last.saturating_add(1);
                h.channel_sequence = *last;
            }
            None => {
                h.channel_sequence = 1;
                h.channel_limit_error = true;
            }
        }
    }

    fn track(&mut self, h: &mut BunchHeader) {
        use PartialPayloadReason::*;
        let key = h.channel_index;
        let old = self.tracking.remove(&key);
        let reason = match (h.partial_initial, old) {
            (true, Some(_)) => Some(OverlappingInitial),
            (true, None)
                if !h.partial_final && self.tracking.len() >= MAX_ACTIVE_PARTIAL_BUNCHES =>
            {
                Some(ActiveStateLimit)
            }
            (false, None) => Some(MissingInitial),
            (false, Some(sequence)) if !sequence.follows(h) => Some(MismatchedContinuation),
            _ => None,
        };
        h.partial_error = reason;
        h.partial_completed = h.partial_final && reason.is_none();
        if !h.partial_final && matches!(reason, None | Some(OverlappingInitial)) {
            self.tracking.insert(key, Sequence::start(h));
        }
    }
}

#[cfg(test)]
mod tests;
