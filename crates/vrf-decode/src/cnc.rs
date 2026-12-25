//! ClassNetCache payload brute-forcer for groups the replay never declares.
//!
//! Without the group, `function_count` -- the RPC stream's handle width -- is
//! unknown, and `vrf_net` keeps the payload as one
//! `__vrfkit_unresolved_class_net_cache_payload__` raw row. For a known bare
//! instance name (e.g. `AbilitiesAndBuffsComponent`) this searches 2..=256
//! for walks that consume the buffer exactly.
//!
//! ```text
//! loop, to the end of the stream (no checksum bit, no handle-0 terminator):
//!   handle       = SerializedInt(max(function_count, 2))
//!   payload_bits = IntPacked
//!   payload      = payload_bits bits
//! ```
//!
//! `SerializedInt(max)` spends `floor(log2(max))` bits plus one conditional
//! bit. Counts 34..=65 all read handle 1 in 6 bits. The search returns the
//! minimum clean count, such as vrfkit's `ABILITIES_AND_BUFFS_FC` for this
//! band. The framing also carries custom-delta
//! properties, so a `CncRpc` does not prove a function call.

use smallvec::SmallVec;
use vrf_bitio::BitReader;

/// Maximum `function_count` to try; real groups declare at most a few dozen.
const MAX_FC: u32 = 256;

/// Largest payload, in bits, [`brute_force_function_count`] walks (2 MiB). It
/// can try up to 255 distinct framings, each taking time proportional to
/// the payload size. A real ClassNetCache payload is a few KiB at most.
pub const MAX_BRUTE_FORCE_BITS: u32 = 16 * 1024 * 1024;

/// One decoded RPC from a brute-forced ClassNetCache stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CncRpc {
    /// The function handle (0-indexed).
    pub handle: u32,
    /// Payload bit count.
    pub payload_bits: u32,
    /// Bit offset of the payload within the original buffer.
    pub payload_offset: u64,
}

/// The result of brute-forcing a ClassNetCache payload.
#[derive(Debug, Clone)]
pub struct BruteForceResult {
    /// The minimum `function_count` that produces a clean walk.
    pub function_count: u32,
    /// The RPCs decoded with that function_count.
    pub rpcs: Vec<CncRpc>,
    /// The first larger count that walks the same bits cleanly into different
    /// RPCs. `None` means no competing interpretation in the search range.
    pub ambiguous_with: Option<u32>,
}

/// The minimum `function_count` in 2..=256 whose walk consumes the whole
/// buffer (the preservation row's bytes and bit length) with at least one
/// RPC, or `None`. Gate it on a known group path. A payload over
/// [`MAX_BRUTE_FORCE_BITS`] is `None` without a walk: the caller keeps its
/// preservation row, as for any payload no count explains.
#[must_use]
pub fn brute_force_function_count(payload: &[u8], bit_count: u32) -> Option<BruteForceResult> {
    if bit_count > MAX_BRUTE_FORCE_BITS {
        return None;
    }
    let reader = BitReader::with_bit_len(payload, u64::from(bit_count)).ok()?;
    let mut chosen: Option<BruteForceResult> = None;
    let mut fc = 2;
    while fc <= MAX_FC {
        // A handle h read in w bits keeps that value and width through count
        // h + 2^w inclusive. Only the next count can ask for another bit.
        // Intersect those ranges even on failed walks. Larger counts cannot
        // repair a short read unless an earlier handle changes width first.
        let mut through = MAX_FC;
        let clean = walk(
            reader.clone(),
            fc,
            |h, w| through = through.min(h + (1 << w)),
            |_| {},
        );
        if clean.is_some() {
            if let Some(first) = &mut chosen {
                // At the first changed handle, the width grows by 1..=7 bits.
                // A packed length uses whole bytes, so the payload offset
                // must differ even if both decoded values are unchanged.
                first.ambiguous_with = Some(fc);
                break;
            }
            // Allocate only for the winning interpretation.
            chosen = Some(BruteForceResult {
                function_count: fc,
                rpcs: decode_cnc_payload(payload, bit_count, fc)?,
                ambiguous_with: None,
            });
        }
        fc = through + 1;
    }
    chosen
}

/// Walk a ClassNetCache stream with a known `function_count` (from
/// [`brute_force_function_count`] on a sample, or a constant for a known group)
/// and return its RPCs, as `parse_class_net_cache` in `vrf-net` walks it. `None`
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
    walk(
        reader,
        function_count.max(2),
        |_, _| {},
        |rpc| rpcs.push(rpc),
    )?;
    Some(rpcs)
}

fn walk(
    mut reader: BitReader<'_>,
    handle_max: u32,
    mut on_handle: impl FnMut(u32, u64),
    mut on_rpc: impl FnMut(CncRpc),
) -> Option<()> {
    if reader.at_end() {
        return None;
    }
    // Every read fails rather than run past the window, so the loop leaves
    // only with the window consumed exactly (a sub-byte tail fails the next
    // read): what separates a decode from another format that merely parses.
    while !reader.at_end() {
        let start = reader.position();
        let handle = reader.read_serialized_int(handle_max).ok()?;
        on_handle(handle, reader.position() - start);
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

/// Legacy bit slices of an `AbilitiesAndBuffsComponent` ClassNetCache body.
/// This accepts arbitrary bit patterns. For a verified handle-1 body use
/// [`crate::fastarray`] for numeric windows or [`crate::gameplay_effects`] for
/// the complete measured item schema.
#[derive(Debug, Clone)]
pub struct AbilitiesActivation {
    /// The leading flag bit, `1` on every observed payload.
    pub flag: bool,
    /// The little-endian `u32` words immediately after the flag bit.
    pub words: Vec<u32>,
    /// Trailing bits that did not form a full word, packed LSB-first.
    pub trailing: u32,
    /// Number of valid bits in `trailing` (always `0..32`).
    pub trailing_bit_count: u32,
}

impl AbilitiesActivation {
    /// First two raw words. In a verified handle-1 FastArray these hold the
    /// signed array and base replication keys. This method checks only length.
    #[must_use]
    pub fn key_pair(&self) -> Option<(u32, u32)> {
        Some((*self.words.first()?, *self.words.get(1)?))
    }
}

/// Decompose an `AbilitiesAndBuffsComponent` ClassNetCache RPC payload into
/// [`AbilitiesActivation`]. `None` for an empty payload or a `bit_count`
/// longer than the buffer.
#[must_use]
pub fn decode_abilities_and_buffs_inner(
    payload: &[u8],
    bit_count: u32,
) -> Option<AbilitiesActivation> {
    let mut reader = BitReader::with_bit_len(payload, u64::from(bit_count)).ok()?;
    let flag = reader.read_bit().ok()?;
    let mut words = Vec::new();
    while reader.bits_remaining() >= 32 {
        words.push(reader.read_u32().ok()?);
    }
    let trailing_bit_count = reader.bits_remaining() as u32;
    let trailing = reader.read_bits(trailing_bit_count).ok()? as u32;
    Some(AbilitiesActivation {
        flag,
        words,
        trailing,
        trailing_bit_count,
    })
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

    /// A single RPC at handle 1 resolves to the minimum count of the handle
    /// width it was written with, and the unambiguous one-filled fixtures keep
    /// `ambiguous_with` clear.
    #[test]
    fn single_rpc_finds_minimum_fc() {
        // fc=34: ilog2 is 5 bits, and 1+32=33 < 34 forces the extra bit, so
        // 6 bits (fc=33 gives 5). fc=50 is in the same band.
        for (written_with, payload_bits) in [(34, 100), (50, 64)] {
            let (data, bit_count) = build_one_rpc_stream(written_with, payload_bits);
            let result = brute_force_function_count(&data, bit_count).expect("a valid fc");
            assert_eq!(result.function_count, 34, "written with {written_with}");
            assert_eq!(result.rpcs.len(), 1);
            assert_eq!(result.rpcs[0].handle, 1);
            assert_eq!(result.rpcs[0].payload_bits, payload_bits);
            assert_eq!(result.ambiguous_with, None, "{result:?}");
        }
    }

    /// A stream written with a larger fc, in a wider handle band, resolves to
    /// that band's minimum.
    #[test]
    fn single_rpc_with_larger_fc() {
        // fc=128 reads handle 1 in 7 bits. The 7-bit band starts at 66: ilog2
        // is 6, and 1+64=65 < 66 forces the extra bit (fc=65 stops at 6 bits).
        let (data, bit_count) = build_one_rpc_stream(128, 50);
        let result = brute_force_function_count(&data, bit_count);
        assert!(result.is_some());
        let result = result.unwrap();
        assert_eq!(result.function_count, 66);
        assert_eq!(result.rpcs[0].handle, 1);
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
        let result = brute_force_function_count(&data, bit_count);
        assert!(result.is_some());
        let result = result.unwrap();
        assert_eq!(result.rpcs.len(), 2);
        assert_eq!(result.rpcs[0].handle, 3);
        assert_eq!(result.rpcs[0].payload_bits, 16);
        assert_eq!(result.rpcs[1].handle, 7);
        assert_eq!(result.rpcs[1].payload_bits, 8);
    }

    /// The payload cap refuses a stream that would otherwise resolve, at the
    /// exact boundary: the same one-RPC shape resolves at the cap and is
    /// `None` one bit over it.
    #[test]
    fn a_payload_over_the_cap_is_not_walked() {
        let framing_bits = 8 + 32; // one 8-bit handle band plus a 32-bit IntPacked at most
        let at_cap = MAX_BRUTE_FORCE_BITS - framing_bits;
        let (data, bit_count) = build_one_rpc_stream(34, at_cap);
        assert!(bit_count <= MAX_BRUTE_FORCE_BITS, "{bit_count}");
        assert!(brute_force_function_count(&data, bit_count).is_some());

        let (data, bit_count) = build_one_rpc_stream(34, MAX_BRUTE_FORCE_BITS);
        assert!(bit_count > MAX_BRUTE_FORCE_BITS);
        assert!(brute_force_function_count(&data, bit_count).is_none());
        // `bit_count` alone decides: no walk of the (oversized) buffer happens.
        assert!(brute_force_function_count(&[], u32::MAX).is_none());
    }

    /// A zero-bit payload returns None (no RPCs).
    #[test]
    fn empty_payload_returns_none() {
        let data = vec![];
        let result = brute_force_function_count(&data, 0);
        assert!(result.is_none());
    }

    /// An `AbilitiesAndBuffsComponent` RPC payload: flag, LE u32 words, then a
    /// trailing residual.
    fn build_activation_stream(
        flag: bool,
        words: &[u32],
        trailing_bits: u32,
        trailing: u32,
    ) -> (Vec<u8>, u32) {
        let mut bits = BitWriter::new();
        bits.bits(u64::from(flag), 1);
        for &w in words {
            bits.bits(u64::from(w), 32);
        }
        bits.bits(u64::from(trailing), trailing_bits).finish()
    }

    /// The 161-bit shape (flag + 5 words, no trailing), the simplest and most
    /// common `AbilitiesAndBuffsComponent` RPC across thousands of payloads.
    #[test]
    fn abilities_inner_flag_then_u32_stream() {
        let words = [5u32, 3, 1, 0, 2];
        let (data, bit_count) = build_activation_stream(true, &words, 0, 0);
        let decoded = decode_abilities_and_buffs_inner(&data, bit_count).unwrap();
        assert!(decoded.flag);
        assert_eq!(decoded.words, words);
        assert_eq!(decoded.trailing_bit_count, 0);
        assert_eq!(decoded.key_pair(), Some((5, 3)));
    }

    /// A sub-32-bit trailing residual after the last whole word is captured.
    #[test]
    fn abilities_inner_captures_trailing_residual() {
        // flag(1) + 1 word + 16 trailing bits = 49 bits.
        let (data, bit_count) = build_activation_stream(true, &[7], 16, 0xABCD);
        let decoded = decode_abilities_and_buffs_inner(&data, bit_count).unwrap();
        assert!(decoded.flag);
        assert_eq!(decoded.words, vec![7]);
        assert_eq!(decoded.trailing_bit_count, 16);
        assert_eq!(decoded.trailing & 0xFFFF, 0xABCD);
    }

    /// An empty payload has no flag bit and yields `None`.
    #[test]
    fn abilities_inner_empty_is_none() {
        assert!(decode_abilities_and_buffs_inner(&[], 0).is_none());
    }

    /// A flag bit alone (no words, no trailing) decodes cleanly.
    #[test]
    fn abilities_inner_flag_only() {
        let (data, bit_count) = build_activation_stream(true, &[], 0, 0);
        let decoded = decode_abilities_and_buffs_inner(&data, bit_count).unwrap();
        assert!(decoded.flag);
        assert!(decoded.words.is_empty());
        assert_eq!(decoded.trailing_bit_count, 0);
        assert_eq!(decoded.key_pair(), None);
    }

    /// A single-word payload has a flag but no key pair.
    #[test]
    fn abilities_inner_single_word_has_no_key_pair() {
        let (data, bit_count) = build_activation_stream(true, &[42], 0, 0);
        let decoded = decode_abilities_and_buffs_inner(&data, bit_count).unwrap();
        assert_eq!(decoded.words, vec![42]);
        assert_eq!(decoded.key_pair(), None);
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

    /// A payload that walks cleanly under counts in different bands must be
    /// reported as ambiguous: 90 zero bits are 10 RPCs of 9 bits under fc=2
    /// (1-bit handle, zero payload) and 9 RPCs of 10 bits under fc=3.
    #[test]
    fn an_ambiguous_payload_reports_the_competing_function_count() {
        let data = vec![0u8; 12]; // 96 bits of storage, 90 declared
        let result = brute_force_function_count(&data, 90).expect("fc=2 walks cleanly");

        assert_eq!(result.function_count, 2);
        assert_eq!(result.rpcs.len(), 10, "fc=2 reads ten 9-bit RPCs");
        assert_eq!(
            result.ambiguous_with,
            Some(3),
            "fc=3 parses the same bits into nine RPCs and must be reported",
        );
    }

    #[test]
    fn count_ranges_match_exhaustive_search() {
        fn check(raw: &[u8], bits: u32) {
            let mut walks = (2..=MAX_FC)
                .filter_map(|fc| decode_cnc_payload(raw, bits, fc).map(|rpcs| (fc, rpcs)));
            let oracle = walks.next().map(|(fc, rpcs)| {
                let other = walks.find(|(_, rows)| *rows != rpcs).map(|(n, _)| n);
                (fc, rpcs, other)
            });
            let actual = brute_force_function_count(raw, bits)
                .map(|r| (r.function_count, r.rpcs, r.ambiguous_with));
            assert_eq!(actual, oracle, "bits {bits}");
        }

        for fc in [3, 10, 34, 65, 100, 129, 256] {
            let mut w = BitWriter::new();
            for h in [1, fc - 1, fc / 2, 0] {
                w.serialized_int(h, fc).int_packed(7).bits(63, 7);
            }
            let (raw, n) = w.finish();
            for cut in 0..=n {
                check(&raw, cut);
            }
        }
        // Includes identical walks at 3 and 4, then a competitor at 9.
        for n in 1..=120 {
            check(&[0; 15], n);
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
