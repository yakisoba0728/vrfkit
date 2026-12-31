#![forbid(unsafe_code)]

use super::*;
use vrf_testkit::{BitBuf, BitWrite, pack};

#[test]
fn probe_reads_complete_actor_and_stable_headers_at_every_alignment() {
    for object in [
        None,
        Some(0),
        Some(2),
        Some(127),
        Some(128),
        Some(16383),
        Some(16384),
        Some(0x1f_ffff),
        Some(0x20_0000),
        Some(u32::MAX),
    ] {
        for length in [0, 1, 15, 127, 128, 16383, 16384] {
            let mut body = BitBuf::new();
            body.bit(true).bit(object.is_none());
            if let Some(id) = object {
                body.int_packed(id).bit(true);
            }
            body.int_packed(length);
            let prefix = body.len();
            body.resize(prefix + length as usize + 43, false);
            let span = body.len() as u64;
            for align in 0..8 {
                let mut bits = vec![true; align];
                bits.extend_from_slice(&body);
                let bytes = pack(&bits);
                let window = BitSpan::new(&bytes, align as u64, span).unwrap();
                let mut input = window.cursor();
                let result = short_frame(&mut input, NetGuid(3));
                if object.is_some_and(|id| id >= 1 << 21) || length >= 1 << 14 {
                    assert!(result.is_none());
                    assert_eq!(input.bit_pos(), 0);
                } else {
                    let (header, size) = result.unwrap();
                    assert_eq!(size, length);
                    assert_eq!(input.bit_pos(), prefix as u64);
                    assert!(header.has_rep_layout);
                    assert_eq!(header.outer_net_guid, NetGuid(3));
                    assert_eq!(header.is_actor, object.is_none());
                    assert_eq!(header.is_stably_named, object.is_some());
                    assert_eq!(header.object_net_guid, NetGuid(object.unwrap_or(0)));
                }
            }
        }
    }
}

#[test]
fn small_actor_probe_accepts_exact_windows_without_padding() {
    for len in 0..=32 {
        let mut bits = BitBuf::new();
        bits.bit(true).bit(true).int_packed(len);
        bits.resize(10 + len as usize, true);
        let bytes = pack(&bits);
        for cut in 0..=bits.len() {
            let mut input = Cursor::with_bit_len(&bytes, cut as u64).unwrap();
            let hit = short_frame(&mut input, NetGuid(3));
            assert_eq!(
                hit.map(|(_, size)| size),
                (cut == bits.len()).then_some(len)
            );
            assert_eq!(input.bit_pos(), if hit.is_some() { 10 } else { 0 });
        }
    }
}

#[test]
fn adjacent_bits_cannot_finish_a_short_header_or_supply_its_payload() {
    for object in [None, Some(18), Some(0x4000)] {
        for size in [0, 1, 127, 128] {
            let mut body = BitBuf::new();
            body.bit(true).bit(object.is_none());
            if let Some(id) = object {
                body.int_packed(id).bit(true);
            }
            body.int_packed(size);
            let header = body.len();
            body.resize(header + size as usize, false);
            for align in 0..8 {
                let mut bits = vec![false; align];
                bits.extend_from_slice(&body);
                bits.extend([true; 64]);
                let data = pack(&bits);
                for end in 0..=body.len() {
                    let span = BitSpan::new(&data, align as u64, end as u64).unwrap();
                    let mut cursor = span.cursor();
                    let hit = short_frame(&mut cursor, NetGuid(3));
                    assert_eq!(hit.map(|(_, n)| n), (end == body.len()).then_some(size));
                    assert_eq!(
                        cursor.bit_pos(),
                        if hit.is_some() { header as u64 } else { 0 }
                    );
                }
            }
        }
    }
}

#[test]
fn probe_misses_are_transactional_even_with_complete_flags() {
    let mut overrun = BitBuf::new();
    overrun.bit(true).bit(true).int_packed(64);
    overrun.extend_bits(&[true; 63]);
    let mut default = BitBuf::new();
    default
        .bit(false)
        .bit(false)
        .int_packed(1)
        .bit(true)
        .int_packed(0);
    default.extend_bits(&[false; 32]);
    let mut dynamic = BitBuf::new();
    dynamic
        .bit(false)
        .bit(false)
        .int_packed(22)
        .bit(false)
        .int_packed(0);
    dynamic.extend_bits(&[false; 32]);
    for bad in [overrun, default, dynamic] {
        let bytes = pack(&bad);
        for cut in 0..=bad.len() {
            let mut reader = Cursor::with_bit_len(&bytes, cut as u64).unwrap();
            assert!(short_frame(&mut reader, NetGuid(7)).is_none());
            assert_eq!(reader.bit_pos(), 0);
        }
    }
}

#[test]
fn decoded_scratch_reuses_one_allocation_without_exposing_suffix_bytes() {
    let mut reader = Blocks::new(Transform::require(vrf_testkit::Build::V1311.branch()).unwrap());
    let data = [0xff; 2048];
    let mut base = None;
    for size in [16383, 8000, 72, 65, 13, 1] {
        let mut source = Cursor::new(&data);
        let block = reader
            .decode(&mut source, size, NetGuid(3))
            .unwrap()
            .visible;
        assert_eq!(source.bit_pos(), u64::from(size));
        assert_eq!(block.bit_len(), u64::from(size));
        assert_eq!(block.data().len(), size.div_ceil(8) as usize);
        assert_eq!(
            block.data().as_ptr(),
            *base.get_or_insert(block.data().as_ptr())
        );
        assert_eq!(block.to_vec(), block.data());
    }
}
