//! ClassNetCache framing for groups the replay never declares.
//!
//! Without the group, `function_count` -- the RPC stream's handle width -- is
//! unknown, and `vrf_net` keeps the payload as one
//! `__vrfkit_unresolved_class_net_cache_payload__` raw row. A caller that
//! knows the count for a bare instance name (e.g. `AbilitiesAndBuffsComponent`)
//! walks that payload here.
//!
//! ```text
//! loop, to the end of the stream (no checksum bit, no handle-0 terminator):
//!   handle       = SerializedInt(max(function_count, 2))
//!   payload_bits = IntPacked
//!   payload      = payload_bits bits
//! ```
//!
//! `SerializedInt(max)` spends `floor(log2(max))` bits plus one conditional
//! bit. Counts 34..=65 all read handle 1 in 6 bits; vrfkit's
//! `ABILITIES_AND_BUFFS_FC` is the minimum of that band. The framing also
//! carries custom-delta properties, so a `CncRpc` does not prove a function
//! call.

use smallvec::SmallVec;
use vrf_bitio::BitReader;

/// One decoded RPC from a ClassNetCache stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CncRpc {
    /// The function handle (0-indexed).
    pub handle: u32,
    /// Payload bit count.
    pub payload_bits: u32,
    /// Bit offset of the payload within the original buffer.
    pub payload_offset: u64,
}

/// Walk a ClassNetCache stream with a known `function_count` and return its
/// RPCs, as `parse_class_net_cache` in `vrf-net` walks it. `None`
/// when the walk is not clean -- a malformed read or no RPC -- never partial
/// results; the caller keeps the preservation row.
#[must_use]
pub fn decode_cnc_payload(
    payload: &[u8],
    bit_count: u32,
    function_count: u32,
) -> Option<Vec<CncRpc>> {
    let reader = BitReader::with_bit_len(payload, u64::from(bit_count)).ok()?;
    Some(decode_cnc_reader(reader, function_count)?.into_vec())
}

/// Walk the remaining bits of a ClassNetCache window, including unaligned
/// windows, with the same exact-end rule as [`decode_cnc_payload`]. Offsets
/// are relative to the starting cursor. Most streams hold one RPC, so their
/// descriptors stay inline. No payload bytes are copied.
#[must_use]
pub fn decode_cnc_reader(
    mut reader: BitReader<'_>,
    function_count: u32,
) -> Option<SmallVec<[CncRpc; 2]>> {
    let reader = reader.sub_reader(reader.bits_remaining()).ok()?;
    let mut rpcs = SmallVec::new();
    walk(reader, function_count, |rpc| rpcs.push(rpc))?;
    Some(rpcs)
}

fn walk(
    mut reader: BitReader<'_>,
    function_count: u32,
    mut on_rpc: impl FnMut(CncRpc),
) -> Option<()> {
    if reader.at_end() {
        return None;
    }
    // Every read fails rather than run past the window, so the loop leaves
    // only with the window consumed exactly (a sub-byte tail fails the next
    // read): what separates a decode from another format that merely parses.
    while !reader.at_end() {
        let handle = reader.read_serialized_int(function_count.max(2)).ok()?;
        // A single declared function still spends one wire bit.
        if handle >= function_count {
            return None;
        }
        let payload_bits = reader.read_int_packed().ok()?;
        let payload_offset = reader.position();
        reader.skip_bits(u64::from(payload_bits)).ok()?;
        on_rpc(CncRpc {
            handle,
            payload_bits,
            payload_offset,
        });
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use vrf_testkit::{BitWrite, BitWriter};

    /// A ClassNetCache stream with one RPC at handle 1, written with
    /// `function_count`'s handle width. The payload is 1-filled on purpose: in
    /// a zero-filled one every misaligned IntPacked reads 0, so wrong counts
    /// walk cleanly as many tiny RPCs; ones make them overrun instead.
    fn build_one_rpc_stream(function_count: u32, payload_bits: u32) -> (Vec<u8>, u32) {
        BitWriter::new()
            .serialized_int(1, function_count.max(2))
            .int_packed(payload_bits)
            .repeat(true, payload_bits as usize)
            .finish()
    }

    /// Every count in one handle-width band reads the same stream; the count
    /// below the band does not.
    #[test]
    fn counts_in_one_handle_band_read_the_same_stream() {
        let (data, bit_count) = build_one_rpc_stream(50, 64);
        let want = decode_cnc_payload(&data, bit_count, 50).expect("the written count");
        assert_eq!(want.len(), 1);
        assert_eq!((want[0].handle, want[0].payload_bits), (1, 64));
        for fc in [34, 65] {
            assert_eq!(decode_cnc_payload(&data, bit_count, fc), Some(want.clone()));
        }
        assert_ne!(decode_cnc_payload(&data, bit_count, 33), Some(want));
    }

    #[test]
    fn a_single_function_accepts_only_handle_zero() {
        let (data, bits) = build_one_rpc_stream(1, 8);
        assert_eq!(decode_cnc_payload(&data, bits, 1), None);
        let (zero, bits) = BitWriter::new().serialized_int(0, 2).int_packed(0).finish();
        assert_eq!(decode_cnc_payload(&zero, bits, 1).unwrap()[0].handle, 0);
        assert_eq!(decode_cnc_payload(&zero, bits, 0), None);
    }

    /// Multiple RPCs in one stream should all be recovered.
    #[test]
    fn multiple_rpcs() {
        let (data, bit_count) = BitWriter::new()
            // RPC 1: handle=3, payload=16 bits of 1s
            .serialized_int(3, 10)
            .int_packed(16)
            .repeat(true, 16)
            // RPC 2: handle=7, payload=8 bits of 1s
            .serialized_int(7, 10)
            .int_packed(8)
            .repeat(true, 8)
            .finish();
        let rpcs = decode_cnc_payload(&data, bit_count, 10).expect("a clean walk");
        assert_eq!(rpcs.len(), 2);
        assert_eq!(rpcs[0].handle, 3);
        assert_eq!(rpcs[0].payload_bits, 16);
        assert_eq!(rpcs[1].handle, 7);
        assert_eq!(rpcs[1].payload_bits, 8);
    }

    /// A zero-bit payload has no RPC.
    #[test]
    fn empty_payload_returns_none() {
        assert!(decode_cnc_payload(&[], 0, 34).is_none());
    }

    #[test]
    fn residual_bits_fail_the_walk() {
        let (data, bit_count) = build_one_rpc_stream(34, 99);
        assert!(decode_cnc_payload(&data, bit_count, 34).is_some());
        assert!(decode_cnc_payload(&data, bit_count - 1, 34).is_none());
        for residual in 1..=7 {
            assert!(decode_cnc_payload(&data, bit_count + residual, 34).is_none());
        }
    }

    #[test]
    fn reader_decode_matches_payload_across_offsets_and_cuts() {
        let fc = 34;
        let mut w = BitWriter::new();
        for (handle, payload_bits) in [(1, 0u32), (33, 7), (5, 16), (0, 3)] {
            w.serialized_int(handle, fc)
                .int_packed(payload_bits)
                .repeat(true, payload_bits as usize);
        }
        let (raw, n) = w.finish();
        for offset in 0..=7 {
            let mut padded = BitWriter::new();
            padded.repeat(false, offset).bytes(&raw);
            let (buf, _) = padded.finish();
            for cut in 0..=n {
                let mut reader =
                    BitReader::with_bit_len(&buf, offset as u64 + u64::from(cut)).unwrap();
                reader.skip_bits(offset as u64).unwrap();
                let actual = decode_cnc_reader(reader, fc);
                let expected = decode_cnc_payload(&raw, cut, fc);
                assert_eq!(
                    actual.as_deref(),
                    expected.as_deref(),
                    "offset {offset} cut {cut}"
                );
            }
        }
    }
}
