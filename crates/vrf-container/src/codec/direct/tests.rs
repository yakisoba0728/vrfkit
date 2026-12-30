#![forbid(unsafe_code)]

use super::{EXTENDED, HALF, SEGMENT, check, far_list, far_offset, quantum};

fn raw(out: &mut Vec<u8>, bytes: &[u8], short: bool) {
    if short {
        assert!(bytes.len() < 4096);
        out.extend((0x8000 | bytes.len() as u16).to_be_bytes());
    } else {
        out.extend_from_slice(&(bytes.len() as u32).to_be_bytes()[1..]);
    }
    out.extend_from_slice(bytes);
}

fn mode_one(body: &[u8]) -> Vec<u8> {
    let mut block = (0x88_0000 | body.len() as u32).to_be_bytes()[1..].to_vec();
    block.extend_from_slice(body);
    block
}

fn long_match(out: &mut Vec<u8>, len: usize) {
    let extra = len - 91;
    let byte = 252 + (extra & 3);
    out.push(byte as u8);
    out.extend(((extra - byte) as u16 / 4).to_le_bytes());
}

// An independent decode includes the block and quantum headers. Use an
// already occupied output on the direct path to expose stale history.
fn compare(input: &[u8], size: usize) {
    let mut wire = vec![0x8c, 10];
    wire.extend_from_slice(&((input.len() - 1) as u32).to_be_bytes()[1..]);
    wire.extend_from_slice(input);
    let mut expected = vec![0; size];
    assert_eq!(
        oozextract::Extractor::new()
            .read_from_slice(&wire, &mut expected)
            .unwrap(),
        size
    );
    let mut got = vec![0xd7; size];
    assert!(check(input, size, 0));
    assert!(quantum(input, &mut got, 0).is_some());
    assert!(got == expected);
}

#[test]
fn every_short_command_and_overlapping_distance_matches_the_extractor() {
    let mut codes = vec![0, 1]; // 64 literals, then a 91-byte match
    codes.extend(24..=255);
    let literal_count = 64 + (24..=255).map(|n| n & 7).sum::<usize>() + 32;
    let matches = 91 + (24..=255).map(|n| (n >> 3) & 15).sum::<usize>();
    let literals: Vec<_> = (0..literal_count).map(|n| n as u8).collect();
    for distance in 1u16..=24 {
        let mut body = b"abcdefgh".to_vec();
        raw(&mut body, &literals, distance & 1 != 0);
        raw(&mut body, &codes, distance & 2 != 0);
        let near = 1 + 128 - 24;
        body.extend((near as u16).to_le_bytes());
        for _ in 0..near {
            body.extend(distance.to_le_bytes());
        }
        body.extend([0; 5]); // no far distances, zero extra lengths
        compare(&mode_one(&body), 8 + literal_count + matches);
    }
}

#[test]
fn both_segments_share_distance_and_lengths_but_have_separate_far_lists() {
    let mut body = b"abcdefgh".to_vec();
    raw(&mut body, b"tail", true);
    raw(&mut body, &[3, 1, 248, 2, 23], false);
    body.extend(2u16.to_le_bytes()); // first two commands in segment one
    body.extend([1, 0, 7, 0]); // a short overlap, reused by command 248
    body.extend([255; 3]); // both far counts use the extended form
    body.extend([1, 0, 2, 0]);
    body.extend([0, 0, 0, 24, 0, 0, 0, 0, 1]);
    long_match(&mut body, SEGMENT - 16);
    body.push(12);
    compare(&mode_one(&body), SEGMENT + 15 + 29 + 12 + 28 + 4);
}

#[test]
fn stored_second_half_and_exact_end_are_both_required() {
    let mut body = b"abcdefgh".to_vec();
    raw(&mut body, b"", true);
    raw(&mut body, &[1, 1], true);
    body.extend([1, 0, 2, 0, 8, 0, 8, 0, 0, 0, 0]);
    long_match(&mut body, SEGMENT - 8);
    long_match(&mut body, SEGMENT);
    let mut input = mode_one(&body);
    input.extend([0x80, 0, 3, 1, 2, 3]);
    compare(&input, HALF + 3);
    let mut output = vec![0; HALF + 3];
    for n in 0..input.len() {
        assert_eq!(quantum(&input[..n], &mut output, 0), None);
    }
    input.push(0);
    assert_eq!(quantum(&input, &mut output, 0), None);
}

#[test]
fn extended_distances_stop_before_the_length_stream() {
    let data = [12, 0, 0, 4, 0, 0xc0, 3, 17];
    let mut src = data.as_slice();
    let mut far = far_list(&mut src, 2, EXTENDED * 3).unwrap();
    assert_eq!(src, [17]);
    assert_eq!(far_offset(&mut far), Some(12));
    assert_eq!(far_offset(&mut far), Some(EXTENDED + 4 + (3 << 22)));
    assert!(far.is_empty());
    assert!(far_list(&mut &data[..6], 2, EXTENDED).is_none());
}

#[test]
fn incomplete_or_unspent_streams_do_not_report_a_direct_decode() {
    let mut body = b"abcdefgh".to_vec();
    raw(&mut body, b"", true);
    raw(&mut body, &[1], true);
    let distance = body.len() + 2;
    body.extend([1, 0, 8, 0, 0, 0, 0, 5]);
    let mut out = vec![13; 104];
    compare(&mode_one(&body), out.len());
    for invalid in [0, 9, 255] {
        body[distance] = invalid;
        assert_eq!(quantum(&mode_one(&body), &mut out, 0), None);
    }
    body[distance] = 8;
    body.push(0);
    assert_eq!(quantum(&mode_one(&body), &mut out, 0), None);
    body.truncate(body.len() - 2);
    assert_eq!(quantum(&mode_one(&body), &mut out, 0), None);
}

fn first_quantum() -> Vec<u8> {
    let mut input = Vec::new();
    for seed in [8, 0] {
        let mut body = b"abcdefgh"[..seed].to_vec();
        raw(&mut body, b"", true);
        raw(&mut body, &[1, 1], true);
        body.extend([1, 0, 2, 0, 8, 0, 8, 0, 0, 0, 0]);
        long_match(&mut body, SEGMENT - seed);
        long_match(&mut body, SEGMENT);
        input.extend(mode_one(&body));
    }
    input
}

#[test]
fn checking_the_stream_agrees_with_materializing_every_mutation() {
    let mut input = first_quantum();
    let mut output = vec![0x51; 2 * HALF];
    for i in 0..input.len() {
        for bit in 0..8 {
            input[i] ^= 1 << bit;
            let valid = check(&input, output.len(), 0);
            assert_eq!(valid, quantum(&input, &mut output, 0).is_some());
            input[i] ^= 1 << bit;
        }
        assert!(!check(&input[..i], output.len(), 0));
    }
}

#[test]
fn forward_snapshot_and_stored_tail_share_a_prefilled_allocation() {
    use crate::{InflateContext, MermaidPolicy, inflate_reader_with_policy};

    let first = first_quantum();
    let mut out = vec![0xed; 2 * HALF + 1024];
    let allocation = out.as_ptr();
    // A coded run alone, then each way to declare a terminal stored block.
    for header in [&[][..], &[0x4c, 10], &[0x0c, 10, 0, 0, 4]] {
        let tail = if header.is_empty() { &[][..] } else { b"final" };
        let size = 2 * HALF + tail.len();
        let mut wire = vec![0x8c, 10];
        wire.extend_from_slice(&((first.len() - 1) as u32).to_be_bytes()[1..]);
        wire.extend_from_slice(&first);
        wire.extend_from_slice(header);
        wire.extend_from_slice(tail);
        let mut body = (size as u32).to_le_bytes().to_vec();
        body.extend((wire.len() as u32).to_le_bytes());
        body.extend(wire);
        body.push(0xab);
        for policy in [MermaidPolicy::CheckedHistory, MermaidPolicy::StrictReset] {
            let mut input = body.as_slice();
            out.fill(0xed);
            let info = inflate_reader_with_policy(
                &mut input,
                body.len() - 1,
                InflateContext::checkpoint(true, false),
                policy,
                &mut out,
            )
            .unwrap();
            assert_eq!(out.as_ptr(), allocation);
            assert_eq!(info.decoded_bytes, size);
            assert_eq!(info.trailing_bytes, 0);
            assert!(out[..2 * HALF].chunks_exact(8).all(|x| x == b"abcdefgh"));
            assert_eq!(&out[2 * HALF..], tail);
            assert_eq!(input, [0xab]);
        }
    }
}

#[test]
fn later_quantum_is_independent_of_staging_and_prior_output() {
    use crate::{InflateContext, inflate, inflate_reader, inflate_seek};
    use std::io::Cursor;

    // A short distance samples initialized history and then clean bytes.
    // Split offsets force a restart in the general decoder after a complete
    // first quantum. A zero distance must fail even after that restart.
    for (split, distance) in [(false, 3u8), (true, 3), (false, 0)] {
        let mut last = Vec::new();
        raw(&mut last, b"", true);
        raw(&mut last, &[1], true);
        if split {
            last.extend([255, 255]);
            raw(&mut last, &[0], true);
            raw(&mut last, &[distance], true);
        } else {
            last.extend([1, 0, distance, 0]);
        }
        last.extend([0, 0, 0, 5]);
        let mut wire = Vec::new();
        for (flag, bytes) in [(0x8c, first_quantum()), (0x0c, mode_one(&last))] {
            wire.extend([flag, 10]);
            wire.extend_from_slice(&((bytes.len() - 1) as u32).to_be_bytes()[1..]);
            wire.extend(bytes);
        }
        let size = 2 * HALF + 96;
        let mut expected = vec![0; size];
        let reference = oozextract::Extractor::new().read_from_slice(&wire, &mut expected);
        assert_eq!(reference.is_ok(), distance != 0);
        let mut archive = (size as u32).to_le_bytes().to_vec();
        archive.extend((wire.len() as u32).to_le_bytes());
        archive.extend(wire);
        let ctx = InflateContext::checkpoint(true, false);
        let mut out = vec![0xda; size + 128];
        for input in 0..3 {
            out.resize(size + 128, 0xda);
            out.fill(0xda);
            let mut source = Cursor::new(&archive);
            let ok = match input {
                0 => inflate(&archive, ctx, &mut out).is_ok(),
                1 => inflate_reader(&mut source, archive.len(), ctx, &mut out).is_ok(),
                _ => inflate_seek(&mut source, archive.len(), ctx, &mut out).is_ok(),
            };
            assert_eq!(ok, reference.is_ok());
            if ok {
                assert!(out == expected);
            } else {
                assert!(out.is_empty());
            }
            if input != 0 {
                assert_eq!(source.position(), archive.len() as u64);
            }
        }
    }
}
