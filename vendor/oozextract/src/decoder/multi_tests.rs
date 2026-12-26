//! Independent small raw entropy blocks, interval headers and two-ended
//! bit writers. The declared bytes must suffice in isolation.

use super::pointer::{input, output, scratch};
use super::{BitReader, Core, PointerDest, Res};

fn raw(bytes: &mut Vec<u8>, data: &[u8]) {
    if data.len() < 4096 {
        bytes.extend((0x8000 | data.len() as u16).to_be_bytes());
    } else {
        assert!(data.len() < 1 << 18);
        bytes.extend(&(data.len() as u32).to_be_bytes()[1..]);
    }
    bytes.extend(data);
}

fn packed_bits(bits: &[bool]) -> Vec<u8> {
    bits.chunks(8)
        .map(|group| {
            group
                .iter()
                .enumerate()
                .fold(0, |b, (i, &v)| b | (u8::from(v) << (7 - i)))
        })
        .collect()
}

fn interleaved(lanes: &[&[u8]], steps: &[(u8, u32)], combined: bool) -> (Vec<u8>, usize, usize) {
    let mut src = vec![0x80 | lanes.len() as u8];
    for lane in lanes {
        raw(&mut src, lane);
    }
    let mut keys = Vec::new();
    let mut widths = Vec::new();
    let mut streams = [Vec::new(), Vec::new()];
    let mut parity = 0;
    for &(lane, len) in steps {
        let width = len.ilog2();
        assert!(width <= if combined { 15 } else { 16 });
        keys.push(if combined {
            lane | (width as u8) << 4
        } else {
            lane
        });
        if combined || lane != 0 {
            widths.push(width as u8);
            streams[parity].extend((0..width).rev().map(|i| (len >> i) & 1 != 0));
            parity ^= 1;
        }
    }
    let mut bits = packed_bits(&streams[0]);
    bits.extend(packed_bits(&streams[1]).into_iter().rev());
    let q = src.len();
    src.extend(((u16::from(combined) << 15) | bits.len() as u16).to_le_bytes());
    raw(&mut src, &keys);
    if !combined {
        raw(&mut src, &widths);
    }
    let body = src.len();
    src.extend(bits);
    (src, q, body)
}

fn decode<const N: usize>(bytes: &[u8], len: usize, out: &mut [u8]) -> Res<([usize; N], usize)> {
    let mut aux = vec![0x55; 256 + 3 * out.len()];
    let mut rows = [(output(0), 0); N];
    let size = out.len();
    let mut core = Core::new(bytes, out, &mut aux, &mut [], 0, size);
    let (used, written) = core.decode_multi_array(
        input(0)..input(len),
        output(0)..output(size),
        &mut rows,
        scratch(0),
    )?;
    let mut next = 0;
    let sizes = rows.map(|(ptr, n)| {
        assert_eq!(ptr, output(next));
        next += n;
        n
    });
    assert_eq!(next, written);
    Ok((sizes, used))
}

#[test]
fn the_last_interval_reads_its_actual_high_bit_without_following_bytes() {
    for combined in [false, true] {
        let (mut src, _, body) = interleaved(&[b"abc"], &[(1, 3), (0, 1)], combined);
        assert_eq!(&src[body..], &[0x80]);
        let n = src.len();
        for extra in 0..=5 {
            src.resize(n + extra, 0xff);
            let mut out = [0xcc; 5];
            assert_eq!(decode::<1>(&src, n, &mut out).unwrap(), ([3], n));
            assert_eq!(&out, b"abc\xcc\xcc");
        }
    }
}

#[test]
fn an_interval_cannot_borrow_a_missing_bit_from_a_following_block() {
    let (mut src, q, body) = interleaved(&[b"abc"], &[(1, 3), (0, 1)], false);
    src[q] = 0;
    src.extend([0; 3]);
    assert!(decode::<1>(&src, body, &mut [0; 3]).is_err());
}

#[test]
fn opposite_interval_streams_cannot_share_a_byte_or_skip_one() {
    let (mut src, q, body) = interleaved(&[b"abcdef"], &[(1, 3), (1, 3), (0, 1)], false);
    assert_eq!(&src[body..], &[0x80, 0x80]);
    src.extend([0x80; 4]);
    assert_eq!(decode::<1>(&src, body + 2, &mut [0; 6]).unwrap().0, [6]);
    for size in [1, 3] {
        src[q] = size;
        assert!(
            decode::<1>(&src, body + usize::from(size), &mut [0; 6]).is_err(),
            "size {size}"
        );
    }
}

#[test]
fn repeated_sources_destinations_and_both_index_layouts_survive_all_cuts() {
    let steps = [
        (1, 3),
        (2, 5),
        (0, 1),
        (0, 1),
        (2, 4),
        (1, 2),
        (1, 1),
        (0, 1),
    ];
    for combined in [false, true] {
        let (mut src, _, _) = interleaved(&[b"ABCDEF", b"abcdefghi"], &steps, combined);
        let size = src.len();
        src.extend([0xc7; 8]);
        let mut out = [0x44; 15];
        let (lengths, used) = decode::<3>(&src, size, &mut out).unwrap();
        assert_eq!((lengths, used), ([8, 0, 7], size));
        assert_eq!(&out, b"ABCabcdefghiDEF");
        for cut in 0..size {
            assert!(decode::<3>(&src, cut, &mut out).is_err(), "cut {cut}");
        }
        assert!(decode::<2>(&src, size, &mut out).is_err());
        assert!(decode::<4>(&src, size, &mut out).is_err());
        assert!(decode::<3>(&src, size, &mut out[..14]).is_err());
    }
}

#[test]
fn shifted_variable_widths_match_an_independent_writer() {
    for combined in [false, true] {
        for n in 1..=14 {
            let mut steps = Vec::new();
            let mut data = Vec::new();
            for index in 0..n {
                let count = 1 + ((index * 11 + 4) % 17);
                steps.push((1, count));
                data.extend(std::iter::repeat_n(b'A' + index as u8, count as usize));
            }
            steps.push((0, 1));
            let (src, _, _) = interleaved(&[&data], &steps, combined);
            let mut out = vec![0; data.len()];
            assert_eq!(
                decode::<1>(&src, src.len(), &mut out).unwrap(),
                ([data.len()], src.len())
            );
            assert_eq!(out, data);
        }
    }
}

#[test]
fn sixty_three_lanes_and_a_sixteen_bit_suffix_fit_the_split_format() {
    let data: Vec<u8> = (0..0x1a5d9).map(|n| n as u8).collect();
    let mut lanes = [&b"xy"[..]; 63];
    lanes[62] = &data;
    let mut steps = vec![(63, data.len() as u32)];
    steps.extend((1..63).map(|i| (i, 2)));
    steps.push((0, 1));
    let (mut src, q, _) = interleaved(&lanes, &steps, false);
    let mut out = vec![0; data.len() + 124];
    assert_eq!(
        decode::<1>(&src, src.len(), &mut out).unwrap(),
        ([out.len()], src.len())
    );
    assert_eq!(&out[..data.len()], data);
    assert_eq!(&out[data.len()..], b"xy".repeat(62));
    src[q + 4] = 64;
    assert!(decode::<1>(&src, src.len(), &mut out).is_err());
}

#[test]
fn straight_arrays_preserve_empty_entries_and_reject_a_short_destination() {
    let mut src = vec![0x80];
    for data in [&b"ABC"[..], &[], &b"Z"[..]] {
        raw(&mut src, data);
    }
    let mut out = [0; 4];
    assert_eq!(
        decode::<3>(&src, src.len(), &mut out).unwrap(),
        ([3, 0, 1], src.len())
    );
    assert_eq!(&out, b"ABCZ");
    assert!(decode::<3>(&src, src.len(), &mut out[..3]).is_err());
}

#[test]
fn malformed_indices_or_unspent_lanes_do_not_report_a_complete_decode() {
    let (mut src, q, body) = interleaved(&[b"abcdef"], &[(1, 3), (1, 3), (0, 1)], false);
    src.extend([0xff; 8]);
    for (i, v) in [(q + 4, 2), (q + 4, 0), (q + 6, 1), (q + 9, 17), (q + 10, 0)] {
        let mut bad = src.clone();
        bad[i] = v;
        assert!(
            decode::<1>(&bad, body + 2, &mut [0; 6]).is_err(),
            "index {i}"
        );
    }
}

fn compressed(kind: u32, size: usize, payload: &[u8]) -> Vec<u8> {
    let header = 0x800000
        | (kind << 20)
        | (((size - payload.len() - 1) as u32) << 10)
        | payload.len() as u32;
    let mut bytes = header.to_be_bytes()[1..].to_vec();
    bytes.extend(payload);
    bytes
}

#[test]
fn recursive_compressed_lanes_and_widths_use_separate_scratch() {
    for combined in [true, false] {
        let (raw, q, body) = interleaved(
            &[&[b'A'; 17], &[b'B'; 21]],
            &[(1, 17), (2, 21), (0, 1)],
            combined,
        );
        let mut lanes = vec![0x82];
        lanes.extend(compressed(3, 17, b"A"));
        lanes.extend(compressed(3, 21, b"B"));
        if combined {
            lanes.extend(&raw[q..]);
        } else {
            assert_eq!(&raw[body - 4..body], &[0x80, 2, 4, 4]);
            lanes.extend(&raw[q..body - 4]);
            lanes.extend(compressed(3, 2, &[4]));
            lanes.extend(&raw[body..]);
        }
        let mut src = compressed(5, 38, &lanes);
        let size = src.len();
        src.extend([0xfe; 8]);
        for cut in 0..=size {
            let mut out = [0xc7; 40];
            let mut tmp = [0xa5; 43];
            let mut core = Core::new(&src, &mut out, &mut tmp, &mut [], 0, 40);
            let mut len = 0;
            let used = core.decode_bytes(
                &mut output(1),
                input(0),
                input(cut),
                &mut len,
                38,
                true,
                scratch(0),
            );
            if cut == size {
                assert_eq!((used.unwrap(), len), (size, 38));
                assert_eq!(&out[1..18], &[b'A'; 17]);
                assert_eq!(&out[18..39], &[b'B'; 21]);
            } else {
                assert!(used.is_err(), "cut {cut}");
            }
            assert_eq!((out[0], out[39]), (0xc7, 0xc7));
        }
    }
}

#[test]
fn interval_lengths_cover_all_widths_and_bit_alignments_in_either_direction() {
    fn check<const BACK: bool>(mut bytes: Vec<u8>, skip: u8, width: u8, value: usize) {
        if BACK {
            bytes.reverse();
        }
        let end = bytes.len();
        bytes.extend([0x55; 4]);
        let core = Core::new(&bytes, &mut [], &mut [], &mut [], 0, 0);
        let mut bits =
            BitReader::<{ PointerDest::INPUT }, BACK>::new(&core, input(0), input(end)).unwrap();
        bits.read_bits_no_refill_zero(i32::from(skip));
        assert_eq!(bits.interval_length(&core, width).unwrap(), value);
        assert_eq!(bits.position(), input(if BACK { 0 } else { end }));
    }
    for width in 0..=16 {
        for skip in 0..8 {
            for value in [
                1 << width,
                (1 << width) | ((1 << width) - 1),
                (1 << width) | (0xa595 & ((1 << width) - 1)),
            ] {
                let mut bits = vec![true; skip as usize];
                bits.extend((0..width).rev().map(|bit| value >> bit & 1 != 0));
                check::<false>(packed_bits(&bits), skip, width, value);
                check::<true>(packed_bits(&bits), skip, width, value);
            }
        }
    }
}

#[test]
fn bit_windows_reject_invalid_ranges_before_lookahead() {
    let core = Core::new(&[0; 4], &mut [], &mut [], &mut [], 0, 0);
    for (start, end) in [(3, 2), (0, 5), (5, 5)] {
        assert!(BitReader::<{ PointerDest::INPUT }>::new(&core, input(start), input(end)).is_err());
        assert!(
            BitReader::<{ PointerDest::INPUT }, true>::new(&core, input(start), input(end))
                .is_err()
        );
    }
}
