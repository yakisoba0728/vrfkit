#![forbid(unsafe_code)]

//! PR 28. The outer lengths are valid unless the test explicitly varies
//! them. A malformed inner header must reach block preflight.

use std::io::Cursor;
use vrf_container::{
    ContainerError as Error, ContainerReadError, InflateContext, MAX_CHUNK_SIZE,
    MermaidPolicy::{self, CheckedHistory, StrictReset},
    inflate, inflate_reader_with_policy, inflate_seek_with_policy, inflate_with_policy,
};
use vrf_testkit::{
    container::replay_data,
    mermaid::{BLOCK, Mermaid, archive},
};

const MAIN: InflateContext = InflateContext::replay_data(true, false);
const SAVED: InflateContext = InflateContext::checkpoint(true, false);

fn structural(error: ContainerReadError) -> Error {
    match error {
        ContainerReadError::Container(inner) => inner,
        ContainerReadError::Io(_) => panic!("complete input reported an I/O failure"),
    }
}

#[track_caller]
fn verify(stream: &Mermaid, size: usize, policy: MermaidPolicy, expected: Result<&[u8], &str>) {
    let inner = stream.archive(size);
    let main = replay_data(&inner, size);
    for (context, mut body) in [(MAIN, main), (SAVED, inner)] {
        let extent = body.len();
        body.extend_from_slice(b"next");
        let mut out = vec![0xaf; 17];
        let first = inflate_with_policy(&body[..extent], context, policy, &mut out);
        match expected {
            Ok(plain) => {
                let counts = first.as_ref().unwrap();
                assert_eq!(counts.decoded_bytes, size);
                assert_eq!(counts.consumed_bytes, extent);
                assert_eq!(counts.trailing_bytes, 0);
                assert!(out == plain, "wrong output for {context:?}, {policy:?}");
            }
            Err(reason) => {
                let failure = first.as_ref().unwrap_err();
                assert!(matches!(
                    failure,
                    Error::OodleDecompression(_) | Error::OodleOutputSizeMismatch { .. }
                ));
                let message = failure.to_string();
                assert!(!message.contains("panicked"), "codec unwound");
                assert!(
                    message.contains(reason),
                    "expected {reason:?}, got {message}"
                );
                assert!(out.is_empty());
            }
        }
        let mut other = vec![0x3c; 19];
        let mut source = body.as_slice();
        let forward = inflate_reader_with_policy(&mut source, extent, context, policy, &mut other);
        assert_eq!(forward.map_err(structural), first);
        assert_eq!(source, b"next");
        assert!(other == out);

        other.push(0xa5);
        let mut source = Cursor::new(body);
        let indexed = inflate_seek_with_policy(&mut source, extent, context, policy, &mut other);
        assert_eq!(indexed.map_err(structural), first);
        assert_eq!(source.position(), extent as u64);
        assert!(other == out);
    }
}

#[track_caller]
fn both(stream: &Mermaid, size: usize, expected: Result<&[u8], &str>) {
    for policy in [StrictReset, CheckedHistory] {
        verify(stream, size, policy, expected);
    }
}

#[test]
fn all_two_byte_headers_fail_without_a_body() {
    // Include every combination of flag, decoder and checksum bits. Valid
    // headers still need a stored byte or a quantum. No body can be borrowed
    // from the previous decode, and no vendor payload is involved.
    let mut checkpoint = archive(1, &[0; 2]);
    let mut main = replay_data(&checkpoint, 1);
    let mut out = Vec::with_capacity(1);
    for word in 0..=u16::MAX {
        for (bytes, context) in [(&mut checkpoint, SAVED), (&mut main, MAIN)] {
            let start = bytes.len() - 2;
            bytes[start..].copy_from_slice(&word.to_le_bytes());
            out.push(1);
            assert!(
                matches!(
                    inflate(bytes, context, &mut out),
                    Err(Error::OodleDecompression(_))
                ),
                "header={word:#06x}"
            );
            assert!(out.is_empty());
        }
    }
    for flags in [0x0c, 0x4c, 0x8c, 0xcc] {
        let mut stream = Mermaid::new();
        stream.custom([flags, 0x8a], 0x07_ffff, &[7]);
        both(&stream, 1, Err("checksum"));
    }
}

#[test]
fn all_quantum_lengths_and_reserved_fill_selectors_are_bounded() {
    // Walk the complete 18-bit length space at the smallest destination.
    // Zero denotes one stored byte. The last code is the fill escape.
    both(Mermaid::new().quantum(&[1], true), 1, Ok(&[1]));
    let mut bytes = archive(1, &[0x8c, 10, 0, 0, 0, 1]);
    let mut out = vec![7; 2];
    for word in 1..(BLOCK as u32 - 1) {
        bytes[10..13].copy_from_slice(&word.to_be_bytes()[1..]);
        let error = inflate(&bytes, SAVED, &mut out).unwrap_err();
        assert!(
            matches!(error, Error::OodleDecompression(ref message)
            if message.contains("destination")),
            "word={word}"
        );
        assert!(out.is_empty());
    }
    for selector in 0..64 {
        let word = (selector << 18) | 0x03_ffff;
        let mut stream = Mermaid::new();
        stream.custom([0x8c, 10], word, &[0x6a]);
        if selector == 1 {
            both(&stream, 11, Ok(&[0x6a; 11]));
        } else {
            both(&stream, 11, Err("fill"));
        }
    }
}

#[test]
fn every_prefix_and_extra_inner_byte_in_each_storage_form_is_rejected() {
    both(&Mermaid::new(), 0, Ok(&[]));
    for reset in [false, true] {
        let plain = [0x47; 19];
        let mut forms = [
            Mermaid::new(),
            Mermaid::new(),
            Mermaid::new(),
            Mermaid::new(),
        ];
        forms[0].stored(&plain, reset);
        forms[1].quantum(&plain, reset);
        forms[2].fill(plain[0], reset);
        forms[3].rle(plain.len(), plain[0], reset);
        for (mut stream, reason) in
            forms
                .into_iter()
                .zip(["stored", "stored", "fill", "compressed"])
        {
            both(&stream, plain.len(), Ok(&plain));
            both(&stream, 0, Err("trailing"));
            for cut in 0..stream.bytes.len() {
                let why = match cut {
                    0 | 1 => "cannot hold",
                    2..=4 if stream.bytes[0] & 0x40 == 0 => "quantum header",
                    _ => reason,
                };
                both(
                    Mermaid::new().raw(&stream.bytes[..cut]),
                    plain.len(),
                    Err(why),
                );
            }
            stream.raw(&[0]);
            both(&stream, plain.len(), Err("trailing"));
        }
    }
}

#[test]
fn incorrect_sizes_do_not_grow_output_to_an_unchecked_claim() {
    for size in [BLOCK, BLOCK + 1, MAX_CHUNK_SIZE as usize] {
        let inner = Mermaid::new().raw(&[0x4c, 10]).archive(size);
        let main = replay_data(&inner, size);
        for (body, context) in [(main, MAIN), (inner, SAVED)] {
            let mut output = vec![0x1d; 23];
            let cap = output.capacity();
            assert!(inflate(&body, context, &mut output).is_err());
            assert!(output.is_empty());
            assert_eq!(output.capacity(), cap);
        }
    }
    let mut stored = Mermaid::new();
    stored.stored(&[3; 9], true);
    both(&stored, 8, Err("trailing"));
    both(&stored, 10, Err("stored"));
    both(Mermaid::new().quantum(&[3; 9], true), 8, Err("destination"));
    let mut compressed = Mermaid::new();
    compressed.rle(100, 3, true);
    for off_by_one in [99, 101] {
        both(&compressed, off_by_one, Err(""));
    }
}

#[test]
fn mixed_runs_retain_exact_dictionary_bytes_and_obey_policy_on_resume() {
    let block: Vec<u8> = (0..BLOCK).map(|i| (i % 251) as u8).collect();
    for stored in [false, true] {
        for seed_reset in [false, true] {
            let mut seed = Mermaid::new();
            let mut plain = vec![17; BLOCK];
            seed.rle(BLOCK, 17, true);
            if stored {
                seed.stored(&block, seed_reset);
                plain.extend(&block);
            } else {
                seed.fill(0xc7, seed_reset);
                plain.resize(2 * BLOCK, 0xc7);
            }
            let mut resumed = seed.clone();
            resumed.rle(31, 0x29, true);
            let mut explicit = plain.clone();
            explicit.extend([0x29; 31]);
            both(&resumed, explicit.len(), Ok(&explicit));

            seed.copy_previous(96, 8);
            for _ in 0..12 {
                plain.extend_from_within(plain.len() - 8..);
            }
            verify(&seed, plain.len(), StrictReset, Err("dictionary"));
            verify(&seed, plain.len(), CheckedHistory, Ok(&plain));
        }
    }
}

#[test]
fn compressed_history_only_lives_within_one_archive() {
    let mut stream = Mermaid::new();
    stream.rle(BLOCK, 0x47, true).copy_previous(96, 8);
    both(&stream, BLOCK + 96, Ok(&vec![0x47; BLOCK + 96]));
    let mut out = vec![0x47; BLOCK + 96];
    let unseeded = Mermaid::new().copy_previous(96, 8).archive(96);
    let error = inflate(&unseeded, SAVED, &mut out).unwrap_err();
    assert!(!error.to_string().contains("panicked"));
    assert!(out.is_empty());
}

#[test]
fn last_partial_block_obeys_its_own_extent_in_all_storage_modes() {
    let mut stream = Mermaid::new();
    stream.fill(1, true).stored(&vec![2; BLOCK], false);
    let mut expected = vec![1; BLOCK];
    expected.resize(2 * BLOCK, 2);
    expected.extend([3; 13]);
    let mut last = Mermaid::new();
    for (tail, reason) in [
        (
            Mermaid::new().stored(&[3; 13], false).bytes.clone(),
            "stored",
        ),
        (
            Mermaid::new().quantum(&[3; 13], true).bytes.clone(),
            "stored",
        ),
        (Mermaid::new().fill(3, false).bytes.clone(), "fill"),
        (Mermaid::new().rle(13, 3, true).bytes.clone(), "compressed"),
    ] {
        last.bytes.clone_from(&stream.bytes);
        last.raw(&tail);
        both(&last, expected.len(), Ok(&expected));
        last.bytes.pop();
        both(&last, expected.len(), Err(reason));
    }
}

#[test]
fn later_framing_is_checked_before_a_coded_run_can_start() {
    // A valid first quantum envelope with too little data to decode.
    // Every error must identify the later framing fault instead.
    let mut prefix = Mermaid::new();
    prefix.quantum(&[0], true);
    for (suffix, reason) in [
        (&[0x8c][..], "block header"),
        (&[0x0d, 10], "invalid block"),
        (&[0x8c, 0x8a], "checksum"),
        (&[0x8c, 10, 0, 0], "quantum header"),
        (&[0x8c, 10, 0, 0, 17], "destination"),
        (&[0x8c, 10, 0, 0, 3, 1], "compressed"),
        (&[0x8c, 10, 7, 255, 255], "fill"),
        (&[0x4c, 10, 1], "stored"),
    ] {
        both(prefix.clone().raw(suffix), BLOCK + 17, Err(reason));
    }
}

#[test]
fn outer_padding_is_counted_and_never_becomes_a_codec_quantum() {
    let archive = Mermaid::new().fill(8, false).archive(41);
    let mut bytes = replay_data(&archive, 41);
    bytes.extend([0x8c, 10, 7, 255, 255, 0]);
    let mut out = Vec::new();
    let counts = inflate(&bytes, MAIN, &mut out).unwrap();
    assert_eq!(counts.decoded_bytes, 41);
    assert_eq!(counts.consumed_bytes, 16 + archive.len());
    assert_eq!(counts.trailing_bytes, 6);
    assert_eq!(out, [8; 41]);
    let mut reader = bytes.as_slice();
    let streamed =
        inflate_reader_with_policy(&mut reader, bytes.len(), MAIN, StrictReset, &mut out);
    assert_eq!(streamed.unwrap(), counts);
    assert!(reader.is_empty());

    // Kraken and Leviathan literal quanta can be larger than their output.
    for method in [6, 12] {
        let mut vendor = Mermaid::new();
        vendor.custom([0x8c, method], 5, &[0x80, 0, 3, 9, 8, 7]);
        both(&vendor, 3, Ok(&[9, 8, 7]));
        vendor.bytes[1] = 10;
        both(&vendor, 3, Err("destination"));
    }
}

#[test]
fn complete_bodies_cannot_mask_an_invalid_flag_or_method() {
    // The four bytes after the block header form either a legal fill
    // quantum or four exact stored bytes, depending on the storage bit.
    for flags in 0..=u8::MAX {
        let mut stream = Mermaid::new();
        stream.custom([flags, 10], 0x07_ffff, &[9]);
        match flags {
            0x0c | 0x8c => both(&stream, 4, Ok(&[9; 4])),
            0x4c | 0xcc => both(&stream, 4, Ok(&[7, 255, 255, 9])),
            _ => both(&stream, 4, Err("invalid block")),
        }
    }
    for method in 0..=u8::MAX {
        if !matches!(method & 0x7f, 5 | 6 | 10 | 11 | 12) {
            both(
                Mermaid::new().raw(&[0xcc, method, 7]),
                1,
                Err("invalid block"),
            );
        }
    }
}

#[test]
fn history_match_length_escape_and_last_segment_edge_reproduce_exact_bytes() {
    let seed: Vec<u8> = (0..BLOCK).map(|i| (i % 251) as u8).collect();
    let mut scratch = Vec::new();
    // A one-byte excess becomes a flag and a little-endian word at 343.
    // Test all four low-bit residues and the largest representable segment.
    for (len, distance) in [
        (91, 8),
        (342, 251),
        (343, 999),
        (344, 32),
        (345, 32),
        (346, 32),
        (65535, u16::MAX),
        (65536, u16::MAX),
    ] {
        let archive = Mermaid::new()
            .stored(&seed, true)
            .copy_previous(len, distance)
            .archive(BLOCK + len);
        let error = inflate_with_policy(&archive, SAVED, StrictReset, &mut scratch).unwrap_err();
        assert!(matches!(error, Error::OodleDecompression(s) if s.contains("dictionary")));
        assert!(scratch.is_empty());
        let counts = inflate_with_policy(&archive, SAVED, CheckedHistory, &mut scratch).unwrap();
        assert_eq!(
            (counts.decoded_bytes, counts.trailing_bytes),
            (BLOCK + len, 0)
        );
        let period = usize::from(distance);
        let history = &seed[BLOCK - period..];
        assert!(scratch[..BLOCK] == seed);
        assert!(
            scratch[BLOCK..].iter().eq(history.iter().cycle().take(len)),
            "len={len}"
        );
    }
}

#[test]
fn truncating_a_resumed_history_match_cannot_borrow_from_the_next_body() {
    let mut seed = Mermaid::new();
    seed.fill(0x6c, true);
    let mut copy = Mermaid::new();
    copy.copy_previous(343, 8);
    let size = BLOCK + 343;
    for cut in 0..copy.bytes.len() {
        let reason = match cut {
            0 | 1 => "block header",
            2..=4 => "quantum header",
            _ => "compressed",
        };
        both(seed.clone().raw(&copy.bytes[..cut]), size, Err(reason));
    }
    // Once the entire resumed quantum is available only the strict policy
    // refuses it. An explicit restart must work on the same scratch storage.
    let complete = seed.clone().raw(&copy.bytes).archive(size);
    let reset = seed.rle(343, 0x91, true).archive(size);
    let mut out = vec![0xff; size];
    for policy in [CheckedHistory, StrictReset] {
        let result = inflate_with_policy(&complete, SAVED, policy, &mut out);
        if policy == StrictReset {
            assert!(
                matches!(result, Err(Error::OodleDecompression(s)) if s.contains("dictionary"))
            );
            assert!(out.is_empty());
        } else {
            assert_eq!(result.unwrap().decoded_bytes, size);
            assert_eq!(out.len(), size);
            assert!(out.iter().all(|&b| b == 0x6c));
        }
        assert_eq!(
            inflate_with_policy(&reset, SAVED, policy, &mut out)
                .unwrap()
                .decoded_bytes,
            size
        );
        assert!(out[..BLOCK].iter().all(|&b| b == 0x6c));
        assert!(out[BLOCK..].iter().all(|&b| b == 0x91));
    }
}

#[test]
fn shortest_entropy_remainders_do_not_change_the_decoded_extent() {
    let half = BLOCK / 2;
    let mut out = vec![];
    for len in [
        7,
        half - 1,
        half,
        half + 1,
        half + 2,
        half + 6,
        half + 7,
        BLOCK,
    ] {
        let body = Mermaid::new().rle(len, 0x5d, true).archive(len);
        for policy in [CheckedHistory, StrictReset] {
            let info = inflate_with_policy(&body, SAVED, policy, &mut out).unwrap();
            assert_eq!((info.consumed_bytes, info.decoded_bytes), (body.len(), len));
            assert_eq!(out.len(), len);
            assert!(out.iter().all(|&b| b == 0x5d));
        }
    }
}
