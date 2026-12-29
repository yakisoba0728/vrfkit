#![forbid(unsafe_code)]

use super::{Short, archive_bytes, replay_data, structure, words};
use std::io::{self, Read};
use vrf_container::{
    ContainerError as Error, ContainerReadError, MAX_CHUNK_SIZE, MAX_ENCODED_CHUNK_SIZE,
    decompress_checkpoint_into, decompress_checkpoint_with_trailing, decompress_replay_data_into,
    decompress_replay_data_with_trailing, parse_replay_data_meta, read_checkpoint_into,
    read_replay_data_into,
};

#[test]
fn prologue_rejects_invalid_memory_but_leaves_encoded_extent_for_decode() {
    let bytes = replay_data(5, 3, &[4, 5, 6]);
    for end in 0..16 {
        assert_eq!(
            parse_replay_data_meta(&bytes[..end]),
            Err(Error::Truncated {
                context: "replay data meta",
                needed: 16,
                available: end,
            })
        );
    }
    let m = parse_replay_data_meta(&bytes).unwrap();
    assert_eq!(
        (
            m.time1,
            m.time2,
            m.size_in_bytes,
            m.memory_size_in_bytes,
            m.trailing_bytes
        ),
        (12, 34, 5, 3, 0)
    );
    for bad in [u32::MAX, MAX_CHUNK_SIZE as u32 + 1, i32::MAX as u32] {
        assert_eq!(
            parse_replay_data_meta(&replay_data(0, bad, &[])),
            Err(Error::InvalidMemorySize { size: bad as i32 })
        );
        assert_eq!(
            decompress_checkpoint_with_trailing(&archive_bytes(bad, &[]), true, false),
            Err(Error::InvalidMemorySize { size: bad as i32 })
        );
    }
    assert_eq!(
        parse_replay_data_meta(&replay_data(u32::MAX, 0, &[1, 2]))
            .unwrap()
            .trailing_bytes,
        0
    );
}

#[test]
fn all_replay_data_boundaries_match_slice_errors_and_drain_the_body() {
    let mut archived = archive_bytes(3, &[0x4c, 6, 3, 4, 5, 77, 88]);
    let n = archived.len() as u32;
    archived.extend([65, 66]);
    let cases = [
        (replay_data(n, 3, &archived), true, false),
        (replay_data(n - 1, 3, &archived), true, false),
        (replay_data(n + 1, 3, &archived), true, false),
        (replay_data(n, 4, &archived), true, false),
        (replay_data(0, u32::MAX, &[]), true, false),
        (replay_data(8, 0, &[0; 8]), true, false),
        (replay_data(3, 3, &[1, 2, 3, 4]), false, false),
        (replay_data(3, 2, &[1, 2, 3]), false, false),
        (replay_data(999, 999, &[]), false, false),
        (replay_data(u32::MAX, 0, &[]), true, false),
        (replay_data(0, 0, &[]), false, true),
    ];
    for (payload, compressed, encrypted) in cases {
        for end in 0..=payload.len() {
            let expected =
                decompress_replay_data_with_trailing(&payload[..end], compressed, encrypted);
            let mut out = vec![0xde; 100];
            let a = decompress_replay_data_into(&payload[..end], compressed, encrypted, &mut out);
            if a.is_err() {
                assert!(out.is_empty());
            }
            assert_eq!(a.map(|tail| (out, tail)), expected);
            let mut source = Short(&payload, 1);
            let mut out = vec![0xab; 100];
            let b = read_replay_data_into(&mut source, end, compressed, encrypted, &mut out);
            if b.is_err() {
                assert!(out.is_empty());
            }
            assert_eq!(b.map_err(structure).map(|tail| (out, tail)), expected);
            assert_eq!(source.0, &payload[end..]);
        }
    }
}

#[test]
fn checkpoint_archives_have_independent_framing_and_io() {
    let archive = archive_bytes(3, &[0x4c, 6, 7, 8, 9, 10]);
    for compressed in [false, true] {
        for encrypted in [false, true] {
            for end in 0..=archive.len() {
                let mut input = Short(&archive, 3);
                let mut out = vec![9; 10];
                let result = read_checkpoint_into(&mut input, end, compressed, encrypted, &mut out);
                assert_eq!(input.0, &archive[end..]);
                if result.is_err() {
                    assert!(out.is_empty());
                }
                assert_eq!(
                    result.map_err(structure).map(|n| (out, n)),
                    decompress_checkpoint_with_trailing(&archive[..end], compressed, encrypted)
                );
            }
        }
    }
}

#[test]
fn malformed_lengths_fail_before_codec_entry() {
    let archive = archive_bytes(7, &[1, 2, 3, 4]);
    for (size, memory, error) in [
        (7, 7, Error::OodleHeaderTooSmall { size: 7 }),
        (
            12,
            6,
            Error::OodleDecompressedSizeMismatch {
                archive_size: 7,
                memory_size: 6,
            },
        ),
        (
            11,
            7,
            Error::OodleCompressedSizeMismatch {
                archive_size: 4,
                expected: 3,
            },
        ),
        (
            13,
            7,
            Error::OodleCompressedSizeMismatch {
                archive_size: 4,
                expected: 5,
            },
        ),
    ] {
        let data = replay_data(size, memory, &archive);
        assert_eq!(
            decompress_replay_data_with_trailing(&data, true, false),
            Err(error)
        );
    }
    let bad = replay_data(12, 7, &archive[..10]);
    assert_eq!(
        decompress_replay_data_with_trailing(&bad, true, false),
        Err(Error::Truncated {
            context: "oodle compressed data",
            needed: 4,
            available: 2,
        })
    );
    let invalid = replay_data(7, 7, &[1, 2, 3]);
    assert_eq!(
        decompress_replay_data_with_trailing(&invalid, false, false),
        Err(Error::Truncated {
            context: "uncompressed replay data",
            needed: 7,
            available: 3,
        })
    );
}

#[test]
fn plain_output_is_reused_and_never_keeps_oversized_storage() {
    let mut out = Vec::with_capacity(2048);
    let p = out.as_ptr();
    let data = replay_data(3, 3, b"abcde");
    assert_eq!(
        decompress_replay_data_into(&data, false, false, &mut out),
        Ok(2)
    );
    assert_eq!(out, b"abc");
    assert_eq!(out.as_ptr(), p);
    assert_eq!(
        decompress_checkpoint_into(b"x", false, false, &mut out),
        Ok(0)
    );
    assert_eq!(out, b"x");
    assert_eq!(out.as_ptr(), p);
    assert_eq!(
        decompress_checkpoint_into(b"x", false, true, &mut out),
        Err(Error::EncryptedNotSupported)
    );
    assert!(out.is_empty());
    let mut huge = Vec::with_capacity((16 << 20) + 1);
    decompress_replay_data_into(&data, false, false, &mut huge).unwrap();
    assert_eq!(huge, b"abc");
    assert!(huge.capacity() <= 16 << 20);
}

#[test]
fn physical_short_reads_win_even_in_trailers_or_on_structural_failure() {
    let data = replay_data(3, 3, b"abcde");
    for end in 0..data.len() {
        for compressed in [true, false] {
            let mut out = vec![1; 9];
            let result =
                read_replay_data_into(&data[..end], data.len(), compressed, false, &mut out);
            assert!(
                matches!(result,Err(ContainerReadError::Io(e)) if e.kind()==io::ErrorKind::UnexpectedEof)
            );
            assert!(out.is_empty());
        }
    }
    let mut src = data.as_slice();
    let mut out = vec![42];
    let too_large = MAX_ENCODED_CHUNK_SIZE as usize + 1;
    let result = read_replay_data_into(&mut src, too_large, true, true, &mut out);
    assert_eq!(
        structure(result.unwrap_err()),
        Error::InvalidChunkSize {
            size: too_large as i32
        }
    );
    assert_eq!(src, data);
    assert!(out.is_empty());
}

struct Fail;

impl Read for Fail {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        Err(io::Error::other("test source"))
    }
}

#[test]
fn a_source_error_inside_codec_input_or_the_trailer_is_not_erased() {
    let mut arc = archive_bytes(4, &[0xcc, 10, 7, 8, 9, 0]);
    let len = arc.len();
    arc.extend(b"end");
    let data = replay_data(len as u32, 4, &arc);
    for at in 0..data.len() {
        let mut out = vec![9; 11];
        let source = data[..at].chain(Fail);
        let got = read_replay_data_into(source, data.len(), true, false, &mut out);
        assert!(matches!(got,Err(ContainerReadError::Io(e)) if e.to_string()=="test source"));
        assert!(out.is_empty());
    }
}

#[cfg(feature = "oodle")]
#[test]
fn mermaid_only_counts_bytes_outside_the_declared_stream() {
    use vrf_container::{InflateContext, inflate, inflate_reader};
    let context = InflateContext::replay_data(true, false);
    let mut arc = archive_bytes(3, &[0x4c, 10, 7, 8, 9]);
    let n = arc.len();
    arc.extend(std::iter::repeat_n(0xcc, 20000));
    let mut replay = replay_data(n as u32, 3, &arc);
    let mut out = vec![1; 1024];
    let ptr = out.as_ptr();
    let counts = inflate(&replay, context, &mut out).unwrap();
    assert_eq!(
        (
            counts.consumed_bytes,
            counts.trailing_bytes,
            counts.decoded_bytes
        ),
        (16 + n, 20000, 3)
    );
    assert_eq!(out, [7, 8, 9]);
    assert_eq!(out.as_ptr(), ptr);
    let mut input = Short(&replay, 4096);
    assert_eq!(
        inflate_reader(&mut input, replay.len(), context, &mut out).unwrap(),
        counts
    );
    assert!(input.0.is_empty());
    assert_eq!(out.as_ptr(), ptr);
    // The last byte is physically present but just outside the codec input.
    replay[8..12].copy_from_slice(&((n - 1) as u32).to_le_bytes());
    replay[20..24].copy_from_slice(&4i32.to_le_bytes());
    assert!(inflate(&replay, context, &mut out).is_err());
    assert!(out.is_empty());
    assert!(inflate_reader(replay.as_slice(), replay.len(), context, &mut out).is_err());
    assert!(out.is_empty());
}

#[cfg(feature = "oodle")]
#[test]
fn non_mermaid_unread_input_is_counted_independent_of_read_ahead() {
    for extra in [0, 1, 20000] {
        let mut raw = vec![0x4c, 6, 10, 20, 30];
        raw.extend(std::iter::repeat_n(0xaa, extra));
        let arc = archive_bytes(3, &raw);
        assert_eq!(
            decompress_checkpoint_with_trailing(&arc, true, false),
            Ok((vec![10, 20, 30], extra))
        );
        let mut data = replay_data(arc.len() as u32, 3, &arc);
        data.extend([99, 88]);
        let mut out = Vec::new();
        let unread =
            read_replay_data_into(Short(&data, 7), data.len(), true, false, &mut out).unwrap();
        assert_eq!(out, [10, 20, 30]);
        assert_eq!(unread, extra + 2);
    }
    let empty = archive_bytes(0, &[0x4c, 6, 8, 9]);
    assert_eq!(
        decompress_checkpoint_with_trailing(&empty, true, false),
        Ok((vec![], 4))
    );
}

#[cfg(feature = "oodle")]
#[test]
fn bogus_huge_output_is_rejected_before_allocation() {
    for input in [vec![0x0c, 10], vec![0; 2048]] {
        let data = archive_bytes(MAX_CHUNK_SIZE as u32, &input);
        let mut out = Vec::new();
        let err = decompress_checkpoint_into(&data, true, false, &mut out).unwrap_err();
        assert!(matches!(err, Error::OodleDecompression(_)));
        assert_eq!(out.capacity(), 0);
    }
}

#[cfg(not(feature = "oodle"))]
#[test]
fn valid_compressed_envelopes_are_refused_without_a_decoder() {
    let arc = archive_bytes(1, &[0xcc, 10, 0]);
    let data = replay_data(arc.len() as u32, 1, &arc);
    let mut out = vec![42];
    assert_eq!(
        decompress_replay_data_into(&data, true, false, &mut out),
        Err(Error::OodleUnsupported { needed: 1 })
    );
    assert!(out.is_empty());
    assert_eq!(
        decompress_checkpoint_into(&arc, true, false, &mut out),
        Err(Error::OodleUnsupported { needed: 1 })
    );
    assert!(out.is_empty());
}

#[test]
fn negative_archive_size_fields_are_diagnosed_as_written() {
    let sizes = words(&[0, u32::MAX]);
    assert_eq!(
        decompress_checkpoint_with_trailing(&sizes, true, false),
        Err(Error::OodleCompressedSizeMismatch {
            archive_size: -1,
            expected: 0
        })
    );
}
