#![forbid(unsafe_code)]

use super::{Short, archive_bytes, replay_data, structure};
use vrf_container::{ContainerError as Error, InflateContext, inflate, inflate_reader};

const BLOCK: usize = 256 * 1024;
const FILL: [u8; 6] = [0x8c, 10, 7, 255, 255, 42];

/// Assert the same outcome through both envelopes, on slices and readers.
/// A sentinel after the declared body detects read-ahead across chunks.
#[track_caller]
fn check(input: &[u8], size: usize, expected: Result<&[u8], &str>) {
    let archive = archive_bytes(size as u32, input);
    let replay = replay_data(archive.len() as u32, size as u32, &archive);
    for (mut body, context) in [
        (archive, InflateContext::checkpoint(true, false)),
        (replay, InflateContext::replay_data(true, false)),
    ] {
        let mut out = vec![77; 1024];
        let len = body.len();
        let from_slice = inflate(&body, context, &mut out);
        match expected {
            Ok(plain) => {
                let counts = from_slice.as_ref().unwrap();
                assert_eq!(
                    (
                        counts.consumed_bytes,
                        counts.trailing_bytes,
                        counts.decoded_bytes
                    ),
                    (len, 0, size)
                );
                assert_eq!(out.len(), plain.len());
                assert!(plain == out);
            }
            Err(reason) => {
                let err = from_slice.as_ref().unwrap_err();
                assert!(
                    matches!(err,Error::OodleDecompression(message) if message.contains(reason)),
                    "{err}"
                );
                assert!(out.is_empty());
            }
        }
        body.extend_from_slice(b"later");
        for step in [if len > 512 { 4096 } else { 1 }, usize::MAX] {
            let mut src = Short(&body, step);
            let mut streamed = vec![0xee; size.clamp(1, 4096)];
            let got = inflate_reader(&mut src, len, context, &mut streamed).map_err(structure);
            assert_eq!(got, from_slice);
            assert_eq!(src.0, b"later");
            assert!(streamed == out);
        }
    }
}

fn quantum(raw: &[u8], reset: bool) -> Vec<u8> {
    let mut bytes = vec![if reset { 0x8c } else { 0x0c }, 10];
    bytes.extend_from_slice(&((raw.len() - 1) as u32).to_be_bytes()[1..]);
    bytes.extend_from_slice(raw);
    bytes
}

/// One vendor entropy stream per 128 KiB output segment. A type-three
/// long header encodes an 18-bit decoded count minus one and one input byte.
fn compressed(size: usize, value: u8, reset: bool) -> Vec<u8> {
    let mut coded = Vec::new();
    for offset in (0..size).step_by(BLOCK / 2) {
        let count = (size - offset).min(BLOCK / 2) as u32 - 1;
        coded.push(0x30 | (count >> 14) as u8);
        coded.extend(((count << 18) | 1).to_be_bytes());
        coded.push(value);
    }
    quantum(&coded, reset)
}

#[test]
fn zero_length_requires_an_empty_mermaid_stream() {
    check(&[], 0, Ok(&[]));
    for data in [&[0x8c][..], &[0x4c, 10], &FILL] {
        check(data, 0, Err(""));
    }
    check(&[], 1, Err("cannot hold"));
}

#[test]
fn stored_equal_and_fill_are_bounded_including_the_final_partial_block() {
    check(&[0xcc, 10, 1, 2, 3], 3, Ok(&[1, 2, 3]));
    check(&quantum(&[12, 34, 56], false), 3, Ok(&[12, 34, 56]));
    check(&FILL, 1, Ok(&[42]));
    check(&FILL, 97, Ok(&[42; 97]));
    let mut data = vec![0x4c, 10];
    data.resize(BLOCK + 2, 31);
    let mut expected = vec![31; BLOCK];
    data.extend(FILL);
    expected.extend(std::iter::repeat_n(42, BLOCK));
    data.extend(quantum(b"end", false));
    expected.extend_from_slice(b"end");
    check(&data, expected.len(), Ok(&expected));
    data.push(0);
    check(&data, expected.len(), Err("trailing"));
}

#[test]
fn every_incomplete_prefix_is_rejected_on_both_paths() {
    for (payload, size) in [
        (vec![0x4c, 10, 9, 8, 7, 6], 4),
        (quantum(&[1, 2, 3, 4], true), 4),
        (FILL.to_vec(), 128),
        (compressed(1234, 5, true), 1234),
    ] {
        for end in 0..payload.len() {
            check(&payload[..end], size, Err(""));
        }
    }
}

#[test]
fn reserved_flags_checksum_invalid_fill_and_destination_overflow() {
    for h in [[0x00, 10], [0x1c, 10], [0xbc, 10], [0x4c, 1], [0xcc, 0xff]] {
        check(&h, 1, Err("invalid block header"));
    }
    for flags in [0x0c, 0x4c, 0x8c, 0xcc] {
        check(&[flags, 0x8a, 7, 255, 255, 1], 1, Err("checksum"));
    }
    for first in [3, 11, 15, 255] {
        check(&[0x8c, 10, first, 255, 255, 1], 20, Err("fill"));
    }
    check(&[0x8c, 10, 7, 255, 255], 3, Err("fill"));
    check(&quantum(&[1, 2, 3], true), 2, Err("destination"));
    check(&[0x4c, 10, 1, 2, 3], 2, Err("trailing"));
    check(&[0x4c, 10, 1, 2, 3], 4, Err("stored"));
    let mut data = compressed(100, 1, true);
    data.push(0);
    check(&data, 100, Err("trailing"));
    check(&compressed(100, 1, true), 99, Err(""));
    check(&compressed(100, 1, true), 101, Err(""));
    check(&[0x0c, 10, 0, 0, 7, 0x88, 0, 5, 0, 0, 0, 0, 0], 64, Err(""));
}

#[test]
fn compressed_quanta_can_reference_a_previous_block() {
    let mut bytes = compressed(BLOCK, 23, true);
    // A mode-one Mermaid match copies 96 bytes from eight bytes back.
    // No first-segment seed is present, so this depends on the first block.
    let history = quantum(
        &[
            0x88, 0, 13, // 13-byte mode-one command stream
            0x80, 0, // empty literals
            0x80, 1, 1, // one long near match
            1, 0, 8, 0, // one distance of eight
            0, 0, 0, // no far matches
            5, // length 91 + 5
        ],
        false,
    );
    check(&history, 96, Err(""));
    bytes.extend(history);
    check(&bytes, BLOCK + 96, Ok(&vec![23; BLOCK + 96]));
}

#[test]
fn compression_after_fill_or_stored_needs_a_fresh_dictionary() {
    let mut stored = vec![0xcc, 10];
    stored.resize(BLOCK + 2, 42);
    for previous in [stored, FILL.to_vec()] {
        let mut expected = vec![42; BLOCK];
        expected.extend([12; 87]);
        let bad = [previous.as_slice(), &compressed(87, 12, false)].concat();
        check(&bad, expected.len(), Err("dictionary"));
        let good = [previous.as_slice(), &compressed(87, 12, true)].concat();
        check(&good, expected.len(), Ok(&expected));
    }
    check(&compressed(80, 94, false), 80, Ok(&[94; 80]));
}

#[test]
fn a_decoder_change_does_not_restore_discarded_mermaid_history() {
    let mut expected = vec![42; BLOCK];
    expected.extend_from_slice(b"hello");
    for decoder in [6, 12] {
        let mut coded = quantum(b"\x80\x00\x05hello", false);
        coded[1] = decoder;
        let mut prefix = FILL;
        let mixed = [prefix.as_slice(), &coded].concat();
        check(&mixed, expected.len(), Err("dictionary"));
        coded[0] |= 0x80;
        let reset = [prefix.as_slice(), &coded].concat();
        check(&reset, expected.len(), Ok(&expected));
        prefix[1] = decoder;
        // No Mermaid block in this stream. The vendor owns all history.
        coded[0] &= 0x7f;
        let vendor = [prefix.as_slice(), &coded].concat();
        check(&vendor, expected.len(), Ok(&expected));
        let resume = [prefix.as_slice(), &compressed(96, 42, false)].concat();
        check(&resume, BLOCK + 96, Err("dictionary"));
        let reset = [prefix.as_slice(), &compressed(96, 42, true)].concat();
        check(&reset, BLOCK + 96, Ok(&vec![42; BLOCK + 96]));
    }
}

#[test]
fn mixed_streams_use_exact_ranges_across_multiple_resets() {
    let mut stream = compressed(BLOCK, 3, true);
    let mut expected = vec![3; BLOCK];
    stream.extend(FILL);
    expected.extend(std::iter::repeat_n(42, BLOCK));
    stream.extend(compressed(BLOCK, 11, true));
    expected.extend(std::iter::repeat_n(11, BLOCK));
    stream.extend([0x4c, 10]);
    stream.extend(std::iter::repeat_n(81, BLOCK));
    expected.extend(std::iter::repeat_n(81, BLOCK));
    stream.extend(compressed(240, 19, true));
    expected.extend([19; 240]);
    check(&stream, expected.len(), Ok(&expected));
}

#[test]
fn malformed_later_blocks_win_over_an_earlier_codec_failure() {
    // A one-byte inner body cannot decode. Later framing must fail first.
    let bad_codec = quantum(&[42], true);
    for (later, reason) in [
        (&[0x4c][..], "block header"),
        (&[0x0d, 10], "invalid block"),
        (&[0x8c, 10, 0, 1], "quantum header"),
        (&[0x8c, 10, 0, 0, 4], "compressed"),
        (&[0x8c, 10, 7, 255, 255], "fill"),
        (&[0x8c, 0x8a], "checksum"),
        (&[0x8c, 0x86, 0, 0, 0, 0], "checksum"),
        (&[0x8c, 0x8b, 0, 0, 0], "checksum"),
        (&[0x4c, 10, 1, 2, 3], "stored"),
    ] {
        let stream = [bad_codec.as_slice(), later].concat();
        check(&stream, BLOCK + 16, Err(reason));
    }
    let mut stream = FILL.to_vec();
    stream.extend(compressed(64, 1, false));
    check(&stream, BLOCK + 64, Err("dictionary"));
}

#[test]
fn a_stored_prefix_does_not_commit_the_declared_maximum_on_bad_framing() {
    let mut input = vec![0xcc, 10];
    input.resize(BLOCK + 2, 7);
    // Output is the full allowed extent, but the second header is invalid.
    input.extend([0, 0]);
    let size = vrf_container::MAX_CHUNK_SIZE as u32;
    let archive = archive_bytes(size, &input);
    let replay = replay_data(archive.len() as u32, size, &archive);
    for (body, context) in [
        (archive, InflateContext::checkpoint(true, false)),
        (replay, InflateContext::replay_data(true, false)),
    ] {
        let mut out = Vec::new();
        let err = inflate(&body, context, &mut out).unwrap_err();
        assert!(
            matches!(&err, Error::OodleDecompression(reason) if reason.contains("block header"))
        );
        assert_eq!(out.capacity(), 0);
        let got = inflate_reader(body.as_slice(), body.len(), context, &mut out).unwrap_err();
        assert_eq!(structure(got), err);
        assert!(out.is_empty());
        assert!(out.capacity() <= BLOCK * 2);
    }
}

#[test]
fn other_decoders_keep_their_quantum_rules() {
    // A Kraken or Leviathan quantum may be larger than the output.
    for decoder in [6, 12] {
        let mut bytes = quantum(&[0x80, 0, 5, b'h', b'e', b'l', b'l', b'o'], false);
        bytes[1] = decoder;
        check(&bytes, 5, Ok(b"hello"));
    }
    for decoder in [5, 11] {
        let stream = [0x0c, decoder, 0x7f, 255, 13, 0x3f, 255, 0x80, 0];
        check(&stream, 0x4010, Ok(&vec![13; 0x4010]));
        let mut data = vec![0x0c, decoder];
        for i in 0..16 {
            data.extend([0x7f, 255, i]);
        }
        data.extend(FILL);
        let mut expected: Vec<u8> = (0..16)
            .flat_map(|n| std::iter::repeat_n(n, 0x4000))
            .collect();
        expected.push(42);
        check(&data, BLOCK + 1, Ok(&expected));
        data.push(1);
        check(&data, BLOCK + 1, Err("trailing"));
    }
}

#[test]
fn small_vendor_quanta_keep_their_own_stored_and_distance_framing() {
    for method in [5, 11] {
        let raw = [0x8c, method, 0xbf, 255, 1, 2, 3, 4];
        check(&raw, 4, Ok(&[1, 2, 3, 4]));
        check(&raw[..7], 4, Err("stored"));

        // A 15-bit distance with one extension digit selects byte 16383
        // of the three preceding 16 KiB fill quanta.
        let mut stream = vec![0x8c, method];
        let mut expected = Vec::new();
        for i in 1..=3 {
            stream.extend([0x7f, 255, i]);
            expected.extend(std::iter::repeat_n(i, 1 << 14));
        }
        stream.extend([0x3f, 255, 0, 0, 0x80]);
        expected.extend([1, 2, 2, 2]);
        check(&stream, expected.len(), Ok(&expected));
        for missing in 1..=3 {
            check(
                &stream[..stream.len() - missing],
                expected.len(),
                Err("distance"),
            );
        }
        stream.pop();
        stream.extend([1; 12]);
        check(&stream, expected.len(), Err("distance overflow"));
    }
}
