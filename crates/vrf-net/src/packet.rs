//! Raw packet reading: sentinel-based bit sizing and bunch header extraction.
//!
//! Unreal pads a packet to a byte boundary and marks its true end with a
//! sentinel `1` bit (see `compute_bit_size`); a zero last byte has none and
//! the packet is malformed.

use vrf_bitio::{BitReader, MAX_ARCHIVE_FSTRING_BYTES, Result};

use crate::bunch::{PartialSequence, RawBunchHeader};
use crate::error::PartialSequenceKind;
use crate::types::{ChannelCloseReason, MAX_ACTIVE_CHANNELS, MAX_PACKET_SIZE_BITS};

use vrf_schema::FxHashMap;

use crate::channel_map::ChannelMap;

/// Result of reading one packet.
///
/// [`crate::ReplicationReader`] reads only `is_malformed`; the rest is for
/// direct callers of the public [`RawPacketReader::read_packet`].
#[derive(Debug, Clone)]
pub struct PacketReadResult {
    /// Number of bunches successfully parsed from this packet.
    pub bunch_count: u32,
    /// Whether the packet was malformed: no sentinel, a bunch header that
    /// does not read, or a payload overrun.
    pub is_malformed: bool,
    /// Errors found by the advisory partial tracker (see [`RawPacketReader`]);
    /// not [`crate::NetStats::partial_errors`], and never summed into it.
    pub partial_error_count: u32,
    /// Bunches refused because per-channel state could not be admitted or advanced.
    pub channel_limit_count: u32,
}

/// Stateful packet reader, one per replay stream: per-channel partial-bunch
/// tracking and reliable sequence numbers.
///
/// The reliable sequence is per channel, like Unreal's `ReliableSequence` (a
/// global counter diverges when channels interleave reliable bunches); it
/// reaches the pipeline's reassembly accumulator as `ch_sequence`.
///
/// The sequence is counted locally, so a reliable fragment lost in a malformed
/// packet's tail leaves no gap. Both reassembly trackers therefore refuse to
/// continue an assembly that was pending across a malformed packet.
///
/// The partial tracker is advisory: the pipeline reads with
/// `read_packet_untracked`, which never runs it, and its accumulator is the one
/// partial authority. The tracker stays because `read_packet` is public;
/// without it [`PacketReadResult::partial_error_count`] would be a permanent 0.
pub struct RawPacketReader {
    partial_bunches: FxHashMap<u32, PartialSequence>,
    in_reliable_sequence: ChannelMap<i32>,
    max_channels: usize,
}

impl RawPacketReader {
    /// Create a fresh reader with no channel state.
    #[must_use]
    pub fn new() -> Self {
        Self::with_max_channels(MAX_ACTIVE_CHANNELS)
    }

    pub(crate) fn with_max_channels(max_channels: usize) -> Self {
        Self {
            partial_bunches: FxHashMap::default(),
            in_reliable_sequence: ChannelMap::default(),
            max_channels,
        }
    }

    /// Parse all bunches from one packet's bytes, handing `callback` each
    /// parsed header and an owned sub-reader over exactly its payload bits.
    /// Edits to that header do not affect this reader's channel state.
    pub fn read_packet<F>(
        &mut self,
        packet_data: &[u8],
        packet_id: i32,
        callback: F,
    ) -> PacketReadResult
    where
        F: FnMut(&mut RawBunchHeader, BitReader<'_>),
    {
        let (result, _) = self.read_packet_impl::<true, F>(packet_data, packet_id, callback);
        if result.is_malformed {
            for sequence in self.partial_bunches.values_mut() {
                sequence.interrupt();
            }
        }
        result
    }

    /// [`Self::read_packet`] without the advisory partial tracker, so
    /// `has_partial_error`, `partial_error_kind`, `is_partial_completed` and
    /// `partial_error_count` stay unset: the pipeline's accumulator is the one
    /// reassembly authority. Everything else, the reliable sequence and the
    /// channel limits included, is the same.
    /// The second return value counts the unparsed packet tail on failure.
    pub(crate) fn read_packet_untracked<F>(
        &mut self,
        packet_data: &[u8],
        packet_id: i32,
        callback: F,
    ) -> (PacketReadResult, u64)
    where
        F: FnMut(&mut RawBunchHeader, BitReader<'_>),
    {
        self.read_packet_impl::<false, F>(packet_data, packet_id, callback)
    }

    fn read_packet_impl<const TRACK_PARTIALS: bool, F>(
        &mut self,
        packet_data: &[u8],
        packet_id: i32,
        mut callback: F,
    ) -> (PacketReadResult, u64)
    where
        F: FnMut(&mut RawBunchHeader, BitReader<'_>),
    {
        let mut result = PacketReadResult {
            bunch_count: 0,
            is_malformed: false,
            partial_error_count: 0,
            channel_limit_count: 0,
        };

        let Some(&last_byte) = packet_data.last() else {
            return (result, 0);
        };
        let Some(mut reader) = compute_bit_size(packet_data.len(), last_byte)
            .and_then(|bits| BitReader::with_bit_len(packet_data, bits).ok())
        else {
            result.is_malformed = true;
            return (result, (packet_data.len() as u64).saturating_mul(8));
        };

        while !reader.at_end() {
            // A failed record costs its header too, including any bytes
            // consumed before the failure. Earlier complete bunches survive.
            let residual = reader.bits_remaining();
            let mut header = RawBunchHeader {
                packet_id,
                ..Default::default()
            };
            let window = Self::parse_bunch_header(&mut reader, &mut header)
                .and_then(|()| reader.sub_reader(header.payload_bit_count as u64));
            let Ok(payload) = window else {
                result.is_malformed = true;
                return (result, residual);
            };

            // Commit state only for complete bunches, and only from wire
            // fields. The callback is free to modify its copy of the header.
            if header.b_reliable {
                self.advance_reliable_sequence(&mut header);
            }
            if header.has_channel_limit_error {
                result.channel_limit_count += 1;
            } else if TRACK_PARTIALS {
                self.track_partial_bunch(&mut header, &mut result.partial_error_count);
            }
            if header.b_close && !header.b_dormant {
                self.retire_channel(header.ch_index);
            }
            callback(&mut header, payload);
            result.bunch_count += 1;
        }

        (result, 0)
    }

    /// Parse a single bunch header from the bit stream.
    ///
    /// ```text
    /// Bit layout (VALORANT replay):
    /// +--------------------------------------------------------------+
    /// | bControl           : 1 bit                                   |
    /// | [if bControl]                                                |
    /// |   bOpen            : 1 bit                                   |
    /// |   bClose           : 1 bit                                   |
    /// |   [if bClose]                                                |
    /// |     CloseReason    : SerializedInt(15)                       |
    /// | bIsReplicationPaused : 1 bit                                 |
    /// | bReliable          : 1 bit                                   |
    /// | ChIndex            : IntPacked                               |
    /// | bHasPackageMapExports : 1 bit                                |
    /// | bHasMustBeMappedGUIDs : 1 bit                                |
    /// | bPartial           : 1 bit                                   |
    /// | <VALORANT>         : 1 bit (meaning unknown; discarded)      |
    /// | [if bPartial]                                                |
    /// |   bPartialInitial  : 1 bit                                   |
    /// |   bPartialFinal    : 1 bit                                   |
    /// | [if bReliable || bOpen]                                      |
    /// |   ChName           : FName (1 bit isHardcoded; IntPacked,    |
    /// |                      else FString + i32)                     |
    /// | PayloadBitCount    : SerializedInt(16384)                    |
    /// +--------------------------------------------------------------+
    /// ```
    ///
    /// Fills the caller's `header` (`packet_id` already set) rather than
    /// returning one: returned by value, its flag bytes were stored singly and
    /// re-read as one wide load, a store-forwarding stall that was ~1% of
    /// `validate`'s main-thread samples.
    fn parse_bunch_header(reader: &mut BitReader<'_>, header: &mut RawBunchHeader) -> Result<()> {
        if !Self::simple_header(reader, header) {
            Self::read_header_fields(reader, header)?;
        }
        header.payload_bit_offset = reader.position() as i64;
        Ok(())
    }

    /// Non-control, non-partial bunch with a one- or two-byte channel.
    /// Probe the longest supported header on a clone. Only advance past
    /// the actual header, even if the probe also saw payload bits.
    #[inline]
    fn simple_header(reader: &mut BitReader<'_>, header: &mut RawBunchHeader) -> bool {
        const _: () = assert!(MAX_PACKET_SIZE_BITS == 1 << 14);
        let Ok(word) = reader.clone().read_bits(46) else {
            return false;
        };
        if word & 1 != 0 {
            return false; // control
        }

        // Three leading flags, IntPacked channel, four more flags and
        // a 14-bit payload length. Each channel byte starts with "more".
        let low = (word >> 4) & 127;
        let (channel, rest, mut bits) = if word & 8 == 0 {
            (low, word >> 11, 29)
        } else if word & (1 << 11) == 0 {
            (low | ((word >> 12) & 127) << 7, word >> 19, 37)
        } else {
            return false;
        };
        if rest & 4 != 0 {
            return false; // partial
        }
        let reliable = word & 4 != 0;
        let mut count = rest >> 4;
        if reliable {
            // Before the length, require a hardcoded FName with a
            // one-byte index (hardcoded set, continuation clear).
            if count & 3 != 1 {
                return false;
            }
            bits += 9;
            count >>= 9;
        }
        if reader.skip_bits(bits).is_err() {
            return false;
        }
        header.b_is_replication_paused = word & 2 != 0;
        header.b_reliable = reliable;
        header.ch_index = channel as u32;
        header.b_has_package_map_exports = rest & 1 != 0;
        header.b_has_must_be_mapped_guids = rest & 2 != 0;
        header.payload_bit_count = (count & 0x3fff) as i32;
        true
    }

    fn read_header_fields(reader: &mut BitReader<'_>, header: &mut RawBunchHeader) -> Result<()> {
        let b_control = reader.read_bit()?;
        if b_control {
            let flags = reader.read_bits(2)?;
            header.b_open = flags & 1 != 0;
            header.b_close = flags & 2 != 0;
        }

        if header.b_close {
            let raw = reader.read_serialized_int(ChannelCloseReason::MAX)?;
            // SerializedInt(15) reads below 15, so it fits a byte.
            header.raw_close_reason = raw as u8;
            header.close_reason = ChannelCloseReason::from_raw(raw);
            header.b_dormant = header.close_reason == ChannelCloseReason::Dormancy;
        }

        let flags = reader.read_bits(2)?;
        header.b_is_replication_paused = flags & 1 != 0;
        header.b_reliable = flags & 2 != 0;
        header.ch_index = reader.read_int_packed()?;
        let flags = reader.read_bits(4)?;
        header.b_has_package_map_exports = flags & 1 != 0;
        header.b_has_must_be_mapped_guids = flags & 2 != 0;
        header.b_partial = flags & 4 != 0;

        if !header.b_reliable && header.b_partial {
            header.ch_sequence = header.packet_id;
        }

        // Always present after bPartial: its position is corpus-verified,
        // its meaning is not.
        let _valorant_bit = flags & 8;

        if header.b_partial {
            let flags = reader.read_bits(2)?;
            header.b_partial_initial = flags & 1 != 0;
            header.b_partial_final = flags & 2 != 0;
        }

        // Channel FName, present when reliable or opening: read to move past
        // it, not needed. `FNetBitReader::SerializeName`: a hardcoded name is
        // an `IntPacked` index; any other is an FString and an `i32` number.
        if header.b_reliable || header.b_open {
            if reader.read_bit()? {
                reader.read_int_packed()?;
            } else {
                reader.validate_fstring(MAX_ARCHIVE_FSTRING_BYTES)?;
                reader.read_i32()?;
            }
        }

        header.payload_bit_count = reader.read_serialized_int(MAX_PACKET_SIZE_BITS)? as i32;
        Ok(())
    }

    /// Number a reliable bunch within its channel: one past the channel's
    /// previous reliable bunch, 1 for the first. Overflow, and a new channel
    /// past the table's budget, refuse the bunch (`has_channel_limit_error`)
    /// rather than panic (debug), invent a wrapped sequence (release) or grow
    /// the table without bound; neither updates the table. Nothing reads the
    /// table between the header's first field and here, so one lookup serves
    /// both the read and the write.
    fn advance_reliable_sequence(&mut self, header: &mut RawBunchHeader) {
        if let Some(sequence) = self.in_reliable_sequence.get_mut(header.ch_index) {
            match sequence.checked_add(1) {
                Some(next) => {
                    *sequence = next;
                    header.ch_sequence = next;
                }
                None => {
                    header.ch_sequence = *sequence;
                    header.has_channel_limit_error = true;
                }
            }
        } else {
            header.ch_sequence = 1;
            if self.in_reliable_sequence.len() >= self.max_channels {
                header.has_channel_limit_error = true;
            } else {
                self.in_reliable_sequence.insert(header.ch_index, 1);
            }
        }
    }

    /// Track partial bunch state across fragments; advisory, see
    /// [`RawPacketReader`].
    fn track_partial_bunch(&mut self, header: &mut RawBunchHeader, partial_error_count: &mut u32) {
        if !header.b_partial {
            return;
        }

        if header.b_partial_initial {
            let overlapping = self.partial_bunches.contains_key(&header.ch_index);
            if overlapping {
                *partial_error_count += 1;
                header.has_partial_error = true;
                header.partial_error_kind = Some(PartialSequenceKind::OverlappingInitial);
            }

            // An initial that is also final is a whole bunch: nothing is left
            // in flight, so no state is admitted or kept for it.
            if header.b_partial_final {
                self.partial_bunches.remove(&header.ch_index);
                header.is_partial_completed = !header.has_partial_error;
                return;
            }

            if !overlapping && self.partial_bunches.len() >= self.max_channels {
                *partial_error_count += 1;
                header.has_partial_error = true;
                return;
            }

            self.partial_bunches
                .insert(header.ch_index, PartialSequence::initial(header));
            return;
        }

        let previous = self.partial_bunches.get_mut(&header.ch_index);
        if let Err(kind) = PartialSequence::advance(previous, header) {
            *partial_error_count += 1;
            header.has_partial_error = true;
            header.partial_error_kind = Some(kind);
            self.partial_bunches.remove(&header.ch_index);
        } else if header.b_partial_final {
            header.is_partial_completed = true;
            self.partial_bunches.remove(&header.ch_index);
        }
    }

    fn retire_channel(&mut self, ch_index: u32) {
        self.partial_bunches.remove(&ch_index);
        self.in_reliable_sequence.remove(ch_index);
    }
}

impl Default for RawPacketReader {
    fn default() -> Self {
        Self::new()
    }
}

/// The bits below the sentinel, the last byte's highest `1` bit: the byte's
/// leading zeros are padding. A zero last byte has no sentinel. Checked
/// arithmetic also protects callers outside the frame reader's packet limit.
fn compute_bit_size(byte_count: usize, last_byte: u8) -> Option<u64> {
    if last_byte == 0 {
        return None;
    }
    u64::try_from(byte_count)
        .ok()?
        .checked_mul(8)?
        .checked_sub(1 + u64::from(last_byte.leading_zeros()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bunch::RawBunchHeader;
    use crate::test_bits::{
        BitWrite, BitWriter, BunchSpec, build_bunch_packet, build_packet, packet_of,
        write_bunch_header,
    };

    /// Read `packet`, keeping every parsed header.
    fn read_headers(
        reader: &mut RawPacketReader,
        packet: &[u8],
        packet_id: i32,
    ) -> (PacketReadResult, Vec<RawBunchHeader>) {
        let mut headers = Vec::new();
        let result = reader.read_packet(packet, packet_id, |h, _| headers.push(h.clone()));
        (result, headers)
    }

    #[test]
    fn packet_bit_size_keeps_wide_lengths_and_exact_sentinel_positions() {
        for byte_count in [1, 2048, 268_435_456, 268_435_457] {
            for sentinel in 0..8 {
                let expected = ((byte_count as u64 - 1) * 8) + sentinel;
                assert_eq!(compute_bit_size(byte_count, 1 << sentinel), Some(expected));
            }
        }
    }

    /// An unreliable bunch on `ch_index` with no other flag set: no control
    /// bits and no channel name.
    fn unreliable(ch_index: u32) -> BunchSpec {
        BunchSpec {
            ch_index,
            unreliable: true,
            ..Default::default()
        }
    }

    /// A reliable bunch on `ch_index` with no other flag set.
    fn reliable(ch_index: u32) -> BunchSpec {
        BunchSpec {
            ch_index,
            ..Default::default()
        }
    }

    /// A reliable partial fragment on `ch_index`.
    fn fragment(ch_index: u32, initial: bool, last: bool) -> BunchSpec {
        BunchSpec {
            ch_index,
            b_partial: true,
            b_partial_initial: initial,
            b_partial_final: last,
            ..Default::default()
        }
    }

    #[test]
    fn last_byte_zero_returns_malformed() {
        let mut reader = RawPacketReader::new();
        let result = reader.read_packet(&[0x00, 0x00, 0x00], 0, |_, _| {});
        assert!(result.is_malformed);
        assert_eq!(result.bunch_count, 0);
    }

    #[test]
    fn empty_data_returns_zero_bunches() {
        let mut reader = RawPacketReader::new();
        let result = reader.read_packet(&[], 0, |_, _| {});
        assert_eq!(result.bunch_count, 0);
        assert!(!result.is_malformed);
    }

    #[test]
    fn single_bunch_parses_header_fields() {
        let packet = build_bunch_packet(&unreliable(7), &[]);

        let h = &read_headers(&mut RawPacketReader::new(), &packet, 2).1[0];
        assert_eq!(h.packet_id, 2);
        assert_eq!(h.ch_index, 7);
        assert!(!h.b_open);
        assert!(!h.b_close);
        assert!(!h.b_reliable);
        assert!(!h.b_partial);
        assert_eq!(h.payload_bit_count, 0);
    }

    #[test]
    fn control_bunch_with_close_parses_close_reason() {
        let close = BunchSpec {
            b_close: true,
            dormant: true,
            ..unreliable(3)
        };
        let packet = build_bunch_packet(&close, &[]);

        let h = &read_headers(&mut RawPacketReader::new(), &packet, 1).1[0];
        assert!(!h.b_open);
        assert!(h.b_close);
        assert!(h.b_dormant);
        assert_eq!(h.close_reason, ChannelCloseReason::Dormancy);
    }

    /// `close_reason` folds every value but 1 into Destroyed; the raw value
    /// is kept, and is 0 on a bunch that carries no close field.
    #[test]
    fn the_raw_close_reason_is_kept_beside_the_folded_one() {
        for raw in [0u32, 1, 2, 7, 14] {
            let close = BunchSpec {
                b_close: true,
                raw_close_reason: Some(raw),
                ..unreliable(3)
            };
            let packet = build_bunch_packet(&close, &[]);
            let h = &read_headers(&mut RawPacketReader::new(), &packet, 1).1[0];
            assert!(h.b_close, "{raw}");
            assert_eq!(u32::from(h.raw_close_reason), raw);
            assert_eq!(h.b_dormant, raw == 1, "{raw}");
            let folded = if raw == 1 {
                ChannelCloseReason::Dormancy
            } else {
                ChannelCloseReason::Destroyed
            };
            assert_eq!(h.close_reason, folded, "{raw}");
        }

        let open = BunchSpec {
            b_open: true,
            ..unreliable(3)
        };
        let packet = build_bunch_packet(&open, &[]);
        let h = &read_headers(&mut RawPacketReader::new(), &packet, 1).1[0];
        assert!(!h.b_close);
        assert_eq!(h.raw_close_reason, 0);
    }

    #[test]
    fn simple_bunch_header_flags_offsets_and_cursor() {
        const TRAILING: u64 = 0xabcd7;
        for (ch_index, name) in [(127, 127), (128, 0), (16_383, 127), (16_384, 0), (5, 128)] {
            for flags in 0..32u32 {
                let reliable = flags & 16 != 0;
                for offset in 0..8usize {
                    let mut bits = BitWriter::new();
                    bits.repeat(true, offset)
                        .bit(false)
                        .bit(flags & 1 != 0)
                        .bit(reliable)
                        .int_packed(ch_index)
                        .bit(flags & 2 != 0)
                        .bit(flags & 4 != 0)
                        .bit(false)
                        .bit(flags & 8 != 0);
                    if reliable {
                        bits.bit(true).int_packed(name);
                    }
                    bits.serialized_int(0x2a55, MAX_PACKET_SIZE_BITS);
                    let header_end = bits.len() as u64;
                    bits.bits(TRAILING, 20);
                    let bytes = crate::test_bits::pack(&bits);
                    let mut reader =
                        BitReader::with_bit_len(&bytes, bits.bit_len() as u64).unwrap();
                    reader.skip_bits(offset as u64).unwrap();
                    let mut header = RawBunchHeader {
                        packet_id: 9,
                        ..Default::default()
                    };
                    let mut probe = reader.clone();
                    let matched = RawPacketReader::simple_header(&mut probe, &mut header.clone());
                    assert_eq!(matched, ch_index < 16_384 && (!reliable || name < 128));
                    assert_eq!(
                        probe.position(),
                        if matched { header_end } else { offset as u64 }
                    );
                    RawPacketReader::parse_bunch_header(&mut reader, &mut header).unwrap();
                    assert_eq!((header.packet_id, header.ch_index), (9, ch_index));
                    assert_eq!(header.b_reliable, reliable);
                    assert_eq!(header.ch_sequence, 0, "payload not yet checked");
                    assert!(!header.b_open && !header.b_close);
                    assert!(!header.b_partial && !header.b_dormant);
                    assert_eq!(header.b_is_replication_paused, flags & 1 != 0);
                    assert_eq!(header.b_has_package_map_exports, flags & 2 != 0);
                    assert_eq!(header.b_has_must_be_mapped_guids, flags & 4 != 0);
                    assert_eq!(header.payload_bit_count, 0x2a55);
                    assert_eq!(header.payload_bit_offset, header_end as i64);
                    assert_eq!(reader.position(), header_end);
                    assert_eq!(reader.read_bits(20).unwrap(), TRAILING);
                    assert!(reader.at_end());
                }
            }
        }
    }

    #[test]
    fn multiple_bunches_parsed() {
        // A 17-bit first payload: the next header starts off a byte boundary.
        let packet = packet_of(&[(unreliable(0), &[false; 17]), (unreliable(1), &[])]);

        let mut reader = RawPacketReader::new();
        let mut indices = Vec::new();
        let result = reader.read_packet(&packet, 3, |h, _| indices.push(h.ch_index));
        assert_eq!(indices, vec![0, 1]);
        assert!(!result.is_malformed);
    }

    #[test]
    fn captured_partial_headers_assign_boundary_bits_in_wire_order() {
        // Header prefixes captured from 13.05 packets 790-792 (the initial is
        // byte-identical on 13.01), not made by the test writers.
        let fixtures = [
            (&[0x10, 0xa0, 0x90, 0x7b][..], true, false, 15_816),
            (&[0x10, 0x20, 0x90, 0x7b][..], false, false, 15_816),
            (&[0x10, 0x20, 0x67, 0x93][..], false, true, 2_483),
        ];

        for (packet_id, (bytes, initial, is_final, payload_bits)) in
            (790..).zip(fixtures.into_iter())
        {
            let mut bits = BitReader::with_bit_len(bytes, 31).unwrap();
            let mut header = RawBunchHeader {
                packet_id,
                ..Default::default()
            };
            RawPacketReader::parse_bunch_header(&mut bits, &mut header).unwrap();
            assert!(header.b_partial);
            assert_eq!(header.b_partial_initial, initial);
            assert_eq!(header.b_partial_final, is_final);
            assert_eq!(header.payload_bit_count, payload_bits);
            assert_eq!(header.payload_bit_offset, 31);
        }
    }

    #[test]
    fn partial_initial_then_final_completes() {
        let packet = packet_of(&[
            (fragment(2, true, false), &[false; 8]),
            (fragment(2, false, true), &[false; 4]),
        ]);

        let mut reader = RawPacketReader::new();
        let (result, headers) = read_headers(&mut reader, &packet, 0);

        assert_eq!(headers.len(), 2);
        assert_eq!(result.partial_error_count, 0);
        assert!(headers[0].b_partial_initial);
        assert!(!headers[0].has_partial_error);
        assert!(headers[1].b_partial_final);
        assert!(headers[1].is_partial_completed);
        assert_eq!(
            reader.partial_bunches.len(),
            0,
            "completed packet-level partial state must be retired"
        );
    }

    /// A partial that is both initial and final is a whole bunch and leaves no
    /// tracker state, so the next one on the channel is not an overlap.
    #[test]
    fn an_initial_final_partial_leaves_no_tracker_state() {
        let whole = || (fragment(2, true, true), &[false; 8][..]);
        let packet = packet_of(&[whole(), whole()]);

        let mut reader = RawPacketReader::new();
        let (result, headers) = read_headers(&mut reader, &packet, 0);

        assert_eq!(headers.len(), 2);
        assert_eq!(result.partial_error_count, 0);
        assert!(!headers[1].has_partial_error, "not an overlapping initial");
        assert!(headers[0].is_partial_completed && headers[1].is_partial_completed);
        assert!(reader.partial_bunches.is_empty());
    }

    /// An initial on a channel whose assembly is still in flight overlaps it,
    /// whether or not it is also final: one error, flagged on the new initial,
    /// which replaces the tracked assembly or, as a whole bunch, leaves none.
    #[test]
    fn an_initial_over_one_in_flight_is_an_overlapping_initial() {
        for last in [false, true] {
            let packet = packet_of(&[
                (fragment(2, true, false), &[false; 8]),
                (fragment(2, true, last), &[false; 8]),
            ]);

            let mut reader = RawPacketReader::new();
            let (result, headers) = read_headers(&mut reader, &packet, 0);

            assert_eq!(headers.len(), 2);
            assert_eq!(result.partial_error_count, 1, "last: {last}");
            assert!(!headers[0].has_partial_error);
            assert!(headers[1].has_partial_error, "last: {last}");
            assert_eq!(
                headers[1].partial_error_kind,
                Some(PartialSequenceKind::OverlappingInitial)
            );
            assert!(!headers[1].is_partial_completed, "last: {last}");
            assert_eq!(reader.partial_bunches.len(), usize::from(!last));
        }
    }

    #[test]
    fn a_continuation_across_a_malformed_packet_is_mismatched() {
        let mut reader = RawPacketReader::new();
        let opening = build_bunch_packet(&fragment(2, true, false), &[false; 8]);
        let last = build_bunch_packet(&fragment(2, false, true), &[false; 8]);
        read_headers(&mut reader, &opening, 0);
        assert!(reader.read_packet(&[0], 1, |_, _| {}).is_malformed);

        let (result, headers) = read_headers(&mut reader, &last, 2);
        assert_eq!(result.partial_error_count, 1);
        assert_eq!(
            headers[0].partial_error_kind,
            Some(PartialSequenceKind::MismatchedContinuation)
        );
    }

    #[test]
    fn continuation_without_initial_reports_error() {
        let packet = build_bunch_packet(&fragment(5, false, true), &[]);

        let (result, headers) = read_headers(&mut RawPacketReader::new(), &packet, 2);
        assert_eq!(result.partial_error_count, 1);
        assert!(headers[0].has_partial_error);
        assert_eq!(
            headers[0].partial_error_kind,
            Some(PartialSequenceKind::MissingInitial)
        );
    }

    #[test]
    fn reliability_mismatch_reports_error() {
        let unreliable_final = BunchSpec {
            unreliable: true,
            ..fragment(2, false, true)
        };
        let packet = packet_of(&[(fragment(2, true, false), &[]), (unreliable_final, &[])]);

        let (result, headers) = read_headers(&mut RawPacketReader::new(), &packet, 2);
        assert_eq!(result.partial_error_count, 1);
        assert!(headers[1].has_partial_error);
        assert_eq!(
            headers[1].partial_error_kind,
            Some(PartialSequenceKind::MismatchedContinuation)
        );
    }

    /// The advisory tracker's continuation rule does not overflow either: an
    /// unreliable partial's sequence is its packet id.
    #[test]
    fn a_continuation_at_the_largest_packet_id_does_not_overflow() {
        let half = |initial, last| {
            let spec = BunchSpec {
                unreliable: true,
                ..fragment(2, initial, last)
            };
            (spec, &[false; 8][..])
        };
        let packet = packet_of(&[half(true, false), half(false, true)]);
        let result = RawPacketReader::new().read_packet(&packet, i32::MAX, |_, _| {});
        assert_eq!((result.bunch_count, result.partial_error_count), (2, 0));
    }

    #[test]
    fn reliable_sequence_advances_per_channel_not_globally() {
        // Two channels interleaving reliable bunches each number their own 1
        // then 2; a global counter would hand out 1..4 and fail continuations.
        let packet = packet_of(&[2, 5, 2, 5].map(|ch| (reliable(ch), &[][..])));

        let mut reader = RawPacketReader::new();
        let mut seen = Vec::new();
        reader.read_packet(&packet, 0, |h, _| seen.push((h.ch_index, h.ch_sequence)));

        assert_eq!(seen, vec![(2, 1), (5, 1), (2, 2), (5, 2)]);
    }

    #[test]
    fn reliable_sequence_state_refuses_new_channel_keys_past_its_budget() {
        let mut reader = RawPacketReader::with_max_channels(1);
        let packet = packet_of(&[(reliable(2), &[]), (reliable(5), &[])]);
        let (result, headers) = read_headers(&mut reader, &packet, 0);

        assert_eq!(reader.in_reliable_sequence.len(), 1);
        assert_eq!(result.channel_limit_count, 1);
        assert!(!headers[0].has_channel_limit_error);
        assert!(headers[1].has_channel_limit_error);
    }

    #[test]
    fn reliable_sequence_overflow_fails_closed_without_panicking() {
        let mut reader = RawPacketReader::new();
        reader.in_reliable_sequence.insert(2, i32::MAX);
        let packet = build_bunch_packet(&reliable(2), &[]);
        let (result, headers) = read_headers(&mut reader, &packet, 0);

        assert_eq!(result.channel_limit_count, 1);
        assert!(headers[0].has_channel_limit_error);
        assert_eq!(reader.in_reliable_sequence.get(2), Some(&i32::MAX));
    }

    #[test]
    fn destroying_then_reusing_a_reliable_channel_restarts_its_state() {
        let mut reader = RawPacketReader::new();
        let mut seen = Vec::new();
        reader.read_packet(&build_bunch_packet(&reliable(2), &[]), 0, |header, _| {
            seen.push(header.ch_sequence)
        });

        let destroy = BunchSpec {
            b_close: true,
            ..reliable(2)
        };
        reader.read_packet(&build_bunch_packet(&destroy, &[]), 1, |header, _| {
            seen.push(header.ch_sequence)
        });

        reader.read_packet(&build_bunch_packet(&reliable(2), &[]), 2, |header, _| {
            seen.push(header.ch_sequence)
        });
        assert_eq!(seen, [1, 2, 1]);
    }

    /// A dormant close keeps the channel's state: its reliable sequence runs
    /// on, and an unreliable partial in flight across it still completes.
    #[test]
    fn a_dormant_close_keeps_the_channels_sequence_and_partial_state() {
        let dormant_close = BunchSpec {
            b_close: true,
            dormant: true,
            ..reliable(2)
        };
        let unreliable_fragment = |initial, last| BunchSpec {
            unreliable: true,
            ..fragment(2, initial, last)
        };

        let packet = packet_of(&[
            (unreliable_fragment(true, false), &[false; 8]),
            (reliable(2), &[]),
            (dormant_close, &[]),
        ]);
        let mut reader = RawPacketReader::new();
        let mut seen = Vec::new();
        let first = reader.read_packet(&packet, 0, |header, _| seen.push(header.ch_sequence));

        let packet = build_bunch_packet(&unreliable_fragment(false, true), &[false; 8]);
        let (second, headers) = read_headers(&mut reader, &packet, 1);
        reader.read_packet(&build_bunch_packet(&reliable(2), &[]), 2, |header, _| {
            seen.push(header.ch_sequence)
        });

        assert_eq!(
            (first.partial_error_count, second.partial_error_count),
            (0, 0)
        );
        assert!(headers[0].is_partial_completed, "the partial survives");
        assert_eq!(seen, [0, 1, 2, 3], "the reliable sequence does not restart");
    }

    /// `FNetBitReader::SerializeName`: a name that is not hardcoded is an
    /// FString and an `i32`, not an `IntPacked` index. Reading it as one used
    /// to land the payload size inside the string.
    #[test]
    fn a_spelled_out_channel_name_is_read_as_a_string_and_a_number() {
        let payload = [true, false, true];
        for spelled in [None, Some("Actor"), Some("")] {
            let spec = BunchSpec {
                spelled_name: spelled,
                ..reliable(9)
            };
            let mut reader = RawPacketReader::new();
            let mut seen = Vec::new();
            let result = reader.read_packet(&build_bunch_packet(&spec, &payload), 0, |h, p| {
                seen.push((h.ch_index, h.payload_bit_count, p.bits_remaining()));
            });
            assert!(!result.is_malformed, "{spelled:?}");
            assert_eq!(seen, [(9, 3, 3)], "{spelled:?}");
        }
    }

    fn channel_string(length: i32, bytes: &[u8]) -> BitWriter {
        let mut bits = BitWriter::new();
        bits.bit(false).bit(false).bit(true); // control, paused, reliable
        bits.int_packed(9).bits(0, 4).bit(false); // flags, inline name
        bits.i32(length).bytes(bytes);
        bits
    }

    #[test]
    fn inline_channel_names_require_valid_encoding_before_the_payload() {
        for (length, name, valid) in [
            (3, &b"\xc3\xa9\0"[..], true),
            (3, b"\xc3\x28\0", false),
            (-3, b"A\0\xac\x20\0\0", true),
            (-2, b"\x3d\xd8\0\0", false),
        ] {
            let mut bits = channel_string(length, name);
            bits.i32(0).serialized_int(3, MAX_PACKET_SIZE_BITS);
            let offset = i64::from(bits.bit_len());
            bits.bits(5, 3);
            let mut seen = None;
            let result = RawPacketReader::new().read_packet(&build_packet(&bits), 0, |h, mut p| {
                seen = Some((h.payload_bit_offset, p.read_bits(3).unwrap()));
            });
            assert_eq!(result.is_malformed, !valid);
            assert_eq!(seen, valid.then_some((offset, 5)));
        }
    }

    /// A spelled-out name that does not read fails the bunch header, so the
    /// packet is malformed instead of the remainder being misread.
    #[test]
    fn an_unreadable_spelled_out_channel_name_fails_the_bunch_header() {
        // A string claiming 2 MiB (past the 1 MiB bound), and one cut short.
        for claim in [2 * 1024 * 1024, 40] {
            let packet = build_packet(&channel_string(claim, b"ab"));

            let mut reader = RawPacketReader::new();
            let mut called = false;
            let result = reader.read_packet(&packet, 0, |_, _| called = true);
            assert!(result.is_malformed, "claim {claim}");
            assert!(!called);
        }
    }

    /// The pipeline's reader skips the advisory tracker and nothing else.
    #[test]
    fn the_untracked_read_matches_the_tracked_one_but_for_the_partial_verdicts() {
        let packet = packet_of(&[
            (reliable(2), &[false; 3]),
            (fragment(2, true, false), &[false; 8]),
            (fragment(2, true, false), &[false; 8]),
            (reliable(5), &[]),
            (fragment(2, false, true), &[false; 4]),
        ]);
        let record = |h: &RawBunchHeader| {
            (
                h.ch_index,
                h.ch_sequence,
                h.b_partial,
                h.payload_bit_count,
                h.payload_bit_offset,
                h.has_channel_limit_error,
            )
        };

        let (mut tracked, mut untracked) = (RawPacketReader::new(), RawPacketReader::new());
        let (mut a, mut b) = (Vec::new(), Vec::new());
        let ra = tracked.read_packet(&packet, 4, |h, _| a.push((record(h), h.has_partial_error)));
        let (rb, residual) = untracked
            .read_packet_untracked(&packet, 4, |h, _| b.push((record(h), h.has_partial_error)));
        assert_eq!(residual, 0);
        assert_eq!(a.len(), 5);
        assert_eq!(
            a.iter().map(|x| x.0).collect::<Vec<_>>(),
            b.iter().map(|x| x.0).collect::<Vec<_>>()
        );
        assert_eq!(
            (ra.bunch_count, ra.is_malformed),
            (rb.bunch_count, rb.is_malformed)
        );
        assert!(
            ra.partial_error_count > 0 && a.iter().any(|x| x.1),
            "the tracker saw the overlap"
        );
        assert_eq!(rb.partial_error_count, 0);
        assert!(b.iter().all(|x| !x.1));
        assert!(untracked.partial_bunches.is_empty());
    }

    #[test]
    fn payload_overrun_returns_malformed() {
        let mut bits = Vec::new();
        write_bunch_header(&mut bits, &unreliable(0), 17); // claims 17 bits, carries none
        let packet = build_packet(&bits);

        let mut reader = RawPacketReader::new();
        let mut count = 0;
        let result = reader.read_packet(&packet, 0, |_, _| count += 1);
        assert!(result.is_malformed);
        assert_eq!(count, 0);
    }

    #[test]
    fn an_overrun_never_reserves_or_advances_a_reliable_channel() {
        let mut reader = RawPacketReader::with_max_channels(1);
        for (packet_id, ch_index) in [(0, 7), (1, 9), (2, 9)] {
            let mut bits = Vec::new();
            write_bunch_header(&mut bits, &reliable(ch_index), 1);
            let (result, headers) = read_headers(&mut reader, &build_packet(&bits), packet_id);
            assert!(result.is_malformed && headers.is_empty());
            assert_eq!(result.channel_limit_count, 0);
            let complete = build_bunch_packet(&reliable(9), &[]);
            let (result, headers) = read_headers(&mut reader, &complete, packet_id);
            assert_eq!(result.channel_limit_count, 0);
            assert_eq!(headers[0].ch_sequence, packet_id + 1);
        }
    }

    #[test]
    fn channel_retirement_uses_wire_flags_even_if_a_callback_edits_its_header() {
        let mut reader = RawPacketReader::new();
        let close = BunchSpec {
            b_close: true,
            ..reliable(2)
        };
        let packet = packet_of(&[
            (reliable(5), &[]),
            (reliable(2), &[]),
            (close, &[]),
            (reliable(2), &[]),
            (reliable(5), &[]),
        ]);
        let mut seen = Vec::new();
        reader.read_packet(&packet, 0, |header, _| {
            seen.push(header.ch_sequence);
            header.ch_index = 5;
            header.b_dormant = true;
        });
        assert_eq!(seen, [1, 1, 2, 1, 2]);
    }
}
