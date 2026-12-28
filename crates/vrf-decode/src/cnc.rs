//! ClassNetCache framing for preserved blocks. Supply the declared slot
//! count, including sparse holes. A clean walk alone cannot identify a
//! missing declaration or distinguish calls from custom deltas.
//!
//! ```text
//! loop, to the end of the stream (no checksum bit, no handle-0 terminator):
//!   handle       = SerializedInt(max(function_count, 2))
//!   payload_bits = IntPacked
//!   payload      = payload_bits bits
//! ```
//!
//! Different counts can yield the same width. For example, every count
//! in `34..=65` reads handle 1 in six bits.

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

/// Require one entry with a minimally packed width that consumes the entire
/// remaining window. The returned reader starts at position zero in its body.
/// A parameterless entry has a zero-bit body and still carries a header.
#[must_use]
pub fn decode_single(
    mut reader: BitReader<'_>,
    function_count: u32,
) -> Option<(u32, BitReader<'_>)> {
    let handle = reader.read_serialized_int(function_count.max(2)).ok()?;
    if handle >= function_count {
        return None;
    }
    let bits = u64::from(reader.read_minimal_int_packed().ok()??);
    if bits != reader.bits_remaining() {
        return None;
    }
    Some((handle, reader.sub_reader(bits).ok()?))
}

/// Walk a complete ClassNetCache stream. Return `None` for an empty
/// stream, an invalid handle or a truncated entry.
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

    #[test]
    fn one_entry_requires_a_minimal_width_and_an_exact_end() {
        for (count, handle) in [
            (1, 0),
            (6, 2),
            (12, 3),
            (12, 5),
            (37, 1),
            (u32::MAX, u32::MAX - 1),
        ] {
            for offset in 0..8 {
                for width in [0, 1, 192, 513] {
                    let (bytes, end) = BitWriter::new()
                        .repeat(false, offset)
                        .serialized_int(handle, count.max(2))
                        .int_packed(width)
                        .repeat(true, width as usize)
                        .bit(true)
                        .finish();
                    let read = |n: u32| {
                        let mut r = BitReader::with_bit_len(&bytes, n.into()).unwrap();
                        r.skip_bits(offset as u64).unwrap();
                        decode_single(r, count)
                    };
                    assert!(read(end).is_none());
                    assert!(read(end - 2).is_none());
                    let (h, mut body) = read(end - 1).unwrap();
                    assert_eq!(
                        (h, body.position(), body.bits_remaining()),
                        (handle, 0, width.into())
                    );
                    assert!((0..width).all(|_| body.read_bit().unwrap()));
                    assert!(body.at_end());
                }
            }
        }
        let (bytes, n) = BitWriter::new().serialized_int(1, 2).bits(1, 16).finish();
        let r = BitReader::with_bit_len(&bytes, n.into()).unwrap();
        assert!(decode_single(r, 2).is_none());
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
        assert!(
            decode_single(
                BitReader::with_bit_len(&data, bit_count.into()).unwrap(),
                10
            )
            .is_none()
        );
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
