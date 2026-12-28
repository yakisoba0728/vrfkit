//! Unreal Engine packets, bunches, content blocks and field streams.
//!
//! Each successfully framed property or RPC reaches [`field::FieldSink`]
//! with its handle and a bounded bit reader. To retain whole blocks whose
//! function table could not be resolved, implement
//! [`ReplicationSink::on_unresolved_class_net_cache_payload`].
//!
//! The caller supplies export-group resolution, typed field decoding and
//! GUID storage through [`net_guid::GuidPathSink`].
//!
//! A malformed bunch is discarded and counted; it does not abort the replay.
//! [`NetStats::framing_residuals`] keeps malformed packet tails, unsupported
//! RepLayout exports and trailing package-map data separate from block losses.

#![forbid(unsafe_code)]

pub mod bunch;
mod channel_map;
pub mod content;
pub mod error;
pub mod field;
pub mod net_guid;
pub mod packet;
pub mod pipeline;
pub mod stats;
pub mod types;

pub use error::NetError;
pub use pipeline::{PLAYER_CONTROLLER_LEAF, ReplicationReader, ReplicationSink};
pub use stats::NetStats;

/// Bunch builders shared by this crate's unit tests, over `vrf_testkit`'s
/// LSB-first bit writer.
#[cfg(test)]
mod test_bits {
    use crate::types::{ChannelCloseReason, MAX_PACKET_SIZE_BITS};
    pub use vrf_testkit::{BitWrite, BitWriter, pack};

    /// Pack `bits` as one packet: the data, then the sentinel bit.
    pub fn build_packet(bits: &[bool]) -> Vec<u8> {
        let mut with_sentinel = bits.to_vec();
        with_sentinel.push(true);
        pack(&with_sentinel)
    }

    /// The header flags one synthetic bunch varies. The default is a
    /// reliable bunch on channel 0 with every other flag clear.
    #[derive(Default)]
    pub struct BunchSpec {
        pub ch_index: u32,
        pub b_open: bool,
        pub b_close: bool,
        /// Close reason Dormancy rather than Destroyed; used only with `b_close`.
        pub dormant: bool,
        /// The close reason's wire value, overriding `dormant`.
        pub raw_close_reason: Option<u32>,
        pub unreliable: bool,
        pub b_has_package_map_exports: bool,
        pub b_has_must_be_mapped_guids: bool,
        pub b_partial: bool,
        pub b_partial_initial: bool,
        pub b_partial_final: bool,
        /// Write the channel FName as this string and number 0 (a name that is
        /// not hardcoded) instead of hardcoded index 1.
        pub spelled_name: Option<&'static str>,
    }

    pub fn reliable(ch_index: u32) -> BunchSpec {
        BunchSpec {
            ch_index,
            ..Default::default()
        }
    }

    pub fn opening(ch_index: u32) -> BunchSpec {
        BunchSpec {
            b_open: true,
            ..reliable(ch_index)
        }
    }

    pub fn closing(ch_index: u32, dormant: bool) -> BunchSpec {
        BunchSpec {
            b_close: true,
            dormant,
            ..reliable(ch_index)
        }
    }

    pub fn fragment(ch_index: u32, initial: bool, last: bool) -> BunchSpec {
        BunchSpec {
            b_partial: true,
            b_partial_initial: initial,
            b_partial_final: last,
            ..reliable(ch_index)
        }
    }

    /// Append one bunch header declaring `payload_bit_count` bits, in
    /// `parse_bunch_header` order. The channel FName, hardcoded index 1, is
    /// written when the bunch is reliable or opens its channel.
    pub fn write_bunch_header(bits: &mut BitWriter, spec: &BunchSpec, payload_bit_count: u32) {
        let b_control = spec.b_open || spec.b_close;
        bits.bit(b_control);
        if b_control {
            bits.bit(spec.b_open).bit(spec.b_close);
        }
        if spec.b_close {
            let raw = spec.raw_close_reason.unwrap_or(u32::from(spec.dormant));
            bits.serialized_int(raw, ChannelCloseReason::MAX);
        }
        // bIsReplicationPaused, bReliable, ChIndex, the two GUID-list flags,
        // bPartial, the VALORANT bit.
        bits.bit(false)
            .bit(!spec.unreliable)
            .int_packed(spec.ch_index)
            .bit(spec.b_has_package_map_exports)
            .bit(spec.b_has_must_be_mapped_guids)
            .bit(spec.b_partial)
            .bit(false);
        if spec.b_partial {
            bits.bit(spec.b_partial_initial).bit(spec.b_partial_final);
        }
        if !spec.unreliable || spec.b_open {
            match spec.spelled_name {
                None => {
                    bits.bit(true).int_packed(1);
                }
                Some(name) => {
                    let mut raw = Vec::new();
                    vrf_testkit::add_fstring(&mut raw, name);
                    bits.bit(false).bytes(&raw).i32(0);
                }
            }
        }
        bits.serialized_int(payload_bit_count, MAX_PACKET_SIZE_BITS);
    }

    /// Append one bunch: its header, then `payload`.
    pub fn write_bunch(bits: &mut BitWriter, spec: &BunchSpec, payload: &[bool]) {
        write_bunch_header(bits, spec, payload.len() as u32);
        bits.extend_from_slice(payload);
    }

    /// The bunches, in order, in one packet.
    pub fn packet_of(bunches: &[(BunchSpec, &[bool])]) -> Vec<u8> {
        let mut bits = BitWriter::new();
        for (spec, payload) in bunches {
            write_bunch(&mut bits, spec, payload);
        }
        build_packet(&bits)
    }

    /// One bunch, one packet.
    pub fn build_bunch_packet(spec: &BunchSpec, payload: &[bool]) -> Vec<u8> {
        let mut bits = BitWriter::new();
        write_bunch(&mut bits, spec, payload);
        build_packet(&bits)
    }
}
