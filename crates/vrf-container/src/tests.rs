use super::*;
use vrf_testkit::*;

/// `$result` is an `Err` matching `$pattern`; a failure prints what it was.
macro_rules! assert_err {
    ($result:expr, $pattern:pat $(if $guard:expr)?) => {
        match $result {
            Err($pattern) $(if $guard)? => {}
            other => panic!("expected {}, got {other:?}", stringify!($pattern)),
        }
    };
}

#[test]
fn info_empty_input_rejected() {
    let result = info::parse_replay_info(&[]);
    assert_err!(result, ContainerError::Truncated { .. });
}

#[test]
fn info_bad_magic_rejected() {
    let data = replay_info(&Info {
        magic: 0xDEAD_BEEF,
        ..Default::default()
    });
    let result = info::parse_replay_info(&data);
    assert_err!(
        result,
        ContainerError::FileMagicMismatch {
            actual: 0xDEAD_BEEF
        }
    );
}

#[test]
fn info_bad_file_version_rejected() {
    let mut data = Vec::new();
    add_u32(&mut data, 0x43F4_EFDD);
    add_u32(&mut data, 6); // wrong version
    data.extend_from_slice(&[0u8; 100]);
    let result = info::parse_replay_info(&data);
    assert_err!(result, ContainerError::UnsupportedFileVersion { actual: 6 });
}

#[test]
fn info_missing_custom_version_rejected() {
    let data = replay_info(&Info {
        custom_versions: Vec::new(),
        ..Default::default()
    });
    let result = info::parse_replay_info(&data);
    assert_err!(result, ContainerError::MissingLocalReplayVersion);
}

#[test]
fn info_newer_or_older_custom_version_rejected() {
    for version in [8, 6] {
        let data = replay_info(&Info {
            custom_versions: vec![(LOCAL_REPLAY, version)],
            ..Default::default()
        });
        let result = info::parse_replay_info(&data);
        assert_err!(
            result,
            ContainerError::UnsupportedLocalReplayVersion { actual } if actual == version
        );
    }
}

/// An unknown custom-version GUID, whose version must not be validated, leaves
/// the replay readable; the reason is on the custom-version loop in `info.rs`.
#[test]
fn info_accepts_unknown_custom_version_guids() {
    let data = replay_info(&Info {
        custom_versions: vec![
            ([0x1111_1111, 0x2222_2222, 0x3333_3333, 0x4444_4444], 999),
            (LOCAL_REPLAY, 7),
        ],
        ..Default::default()
    });
    let (info, _offset) = info::parse_replay_info(&data).unwrap();
    assert_eq!(info.length_in_ms, 60000);
    assert_eq!(info.friendly_name, "Match");
}

#[test]
fn info_valid_parses_summary() {
    let data = replay_info(&Info {
        friendly_name: "Match  ",
        network_version: 7,
        timestamp: 0x0123_4567_89AB_CDEF,
        ..Default::default()
    });
    let (info, _offset) = info::parse_replay_info(&data).unwrap();
    assert_eq!(info.length_in_ms, 60000);
    assert_eq!(info.network_version, 7);
    assert_eq!(info.changelist, 1234);
    assert_eq!(info.friendly_name, "Match"); // trimmed
    assert!(!info.is_live);
    assert_eq!(info.timestamp, 0x0123_4567_89AB_CDEF);
    assert!(!info.compressed);
    assert!(!info.encrypted);
    assert!(info.encryption_key.is_empty());
}

#[test]
fn info_completed_encrypted_without_key_rejected() {
    let data = replay_info(&Info {
        encrypted: true,
        ..Default::default()
    });
    let result = info::parse_replay_info(&data);
    assert_err!(result, ContainerError::EncryptedWithoutKey);
}

#[test]
fn info_truncated_input_rejected() {
    let data = 0x43F4_EFDDu32.to_le_bytes();
    let result = info::parse_replay_info(&data);
    assert_err!(
        result,
        ContainerError::Truncated {
            context: "file version",
            needed: 4,
            available: 0
        }
    );

    // A 4-byte key cut after two bytes, which must not read as [9, 8, 0, 0].
    let mut data = replay_info(&Info::default());
    let key_len = data.len() - 4;
    data[key_len] = 4;
    data.extend([9, 8]);
    assert_err!(info::parse_replay_info(&data), ContainerError::BitIo(_));
}

#[test]
fn header_valid_parses_all_fields() {
    let payload = header_payload();
    let header = header::parse_replay_header(&payload).unwrap();

    assert_eq!(header.network_version, 19);
    assert_eq!(header.network_checksum, 0x1122_3344);
    assert_eq!(header.engine_network_protocol_version, 32);
    assert_eq!(header.game_network_protocol_version, 0x5566_7788);
    assert_eq!(
        header.guid,
        [0x0011_2233, 0x4455_6677, 0x8899_AABB, 0xCCDD_EEFF]
    );
    assert_eq!(header.replay_version.major, 12);
    assert_eq!(header.replay_version.minor, 10);
    assert_eq!(header.replay_version.patch, 1);
    assert_eq!(header.replay_version.changelist, 123456);
    assert_eq!(header.replay_version.branch, "++Ares-Core+release-12.10");
    assert_eq!(header.ue4_version, 1001);
    assert_eq!(header.ue5_version, 1002);
    assert_eq!(header.package_version_license, 1003);
    assert_eq!(
        header.level_names_and_times,
        vec![("Ascent".to_string(), 42)]
    );
    assert_eq!(header.flags, 0b1010);
    assert_eq!(
        header.game_specific_data,
        vec!["valorant".to_string(), "competitive".to_string()]
    );
    assert_eq!(header.min_record_hz, 15.0);
    assert_eq!(header.max_record_hz, 30.0);
    assert!((header.frame_limit_in_ms - 33.3).abs() < 0.01);
    assert_eq!(header.checkpoint_limit_in_ms, 250.0);
    assert_eq!(header.platform, "Windows");
    assert_eq!(header.build_config, 7);
    assert_eq!(header.build_target_type, 3);
    // Ends exactly where the layout does, so no residual is reported.
    assert_eq!(header.trailing_bytes, 0);
}

#[test]
fn header_trailing_bytes_are_reported_not_discarded() {
    let mut payload = header_payload();
    payload.extend_from_slice(&[0xAA; 5]);
    let header = header::parse_replay_header(&payload).unwrap();
    assert_eq!(header.trailing_bytes, 5);
}

#[test]
fn header_legacy_builds_have_no_valorant_skip_field() {
    for build in [
        "11.06", "11.07", "11.08", "11.09", "11.10", "11.11", "12.00", "12.01", "12.02", "12.03",
        "12.04", "12.05",
    ] {
        let branch = format!("++Ares-Core+release-{build}");
        let payload = header_payload_for_branch(&branch, 3, &[]);
        let parsed = header::parse_replay_header(&payload);
        assert!(parsed.is_ok(), "{build}: {parsed:?}");
        let header = parsed.unwrap();
        assert_eq!(header.replay_version.branch, branch);
        assert_eq!(header.ue4_version, 1001);
        assert_eq!(header.trailing_bytes, 0);
    }
}

#[test]
fn header_skip_field_starts_at_12_06() {
    for build in ["12.06", "12.07", "12.08", "12.09", "12.10", "13.06"] {
        let branch = format!("++Ares-Core+release-{build}");
        // The middle shape is the one measured on 12.11.
        for skip in [
            &[0, 0, 0, 0][..],
            &[2, 0, 0, 0, 57, 0][..],
            &[3, 0, 0, 0, 49, 56, 0][..],
        ] {
            let payload = header_payload_for_branch(&branch, 3, skip);
            let header = header::parse_replay_header(&payload).unwrap();
            assert_eq!(header.ue4_version, 1001, "{build}");
            assert_eq!(header.platform, "Windows", "{build}");
            assert_eq!(header.trailing_bytes, 0, "{build}");
        }
        let missing = header_payload_for_branch(&branch, 3, &[]);
        assert!(header::parse_replay_header(&missing).is_err(), "{build}");
    }
}

#[test]
fn header_keeps_the_valorant_extension_as_bytes_and_as_text_when_it_is_one_string() {
    let branch = "++Ares-Core+release-12.10";
    // (wire bytes after the u32 count, raw kept, text)
    let cases: [(&[u8], &[u8], Option<&str>); 6] = [
        // The measured shape: "19" and its terminating NUL.
        (&[3, 0, 0, 0, b'1', b'9', 0], b"19\0", Some("19")),
        (&[1, 0, 0, 0, 0], &[0], Some("")),
        // Declared empty: kept as zero bytes, not a string.
        (&[0, 0, 0, 0], &[], None),
        // No terminator, an interior NUL, and invalid UTF-8 stay bytes.
        (&[2, 0, 0, 0, b'1', b'9'], b"19", None),
        (&[3, 0, 0, 0, b'1', 0, 0], &[b'1', 0, 0], None),
        (&[2, 0, 0, 0, 0xFF, 0], &[0xFF, 0], None),
    ];
    for (skip, raw, text) in cases {
        let payload = header_payload_for_branch(branch, 3, skip);
        let header = header::parse_replay_header(&payload).unwrap();
        assert_eq!(
            header.valorant_header_extension_raw.as_deref(),
            Some(raw),
            "{skip:?}"
        );
        assert_eq!(
            header.valorant_header_extension.as_deref(),
            text,
            "{skip:?}"
        );
    }
}

#[test]
fn header_legacy_layout_has_no_extension_to_keep() {
    let payload = header_payload_for_branch("++Ares-Core+release-12.05", 3, &[]);
    let header = header::parse_replay_header(&payload).unwrap();
    assert_eq!(header.valorant_header_extension_raw, None);
    assert_eq!(header.valorant_header_extension, None);
}

#[test]
fn header_keeps_every_custom_version_entry_in_wire_order() {
    let mut payload = header_payload_for_branch("++Ares-Core+release-12.10", 2, &[0, 0, 0, 0]);
    // Entries start after magic(4), version(4) and count(4).
    payload[12..16].copy_from_slice(&0xAABB_CCDDu32.to_le_bytes());
    payload[16..20].copy_from_slice(&2u32.to_le_bytes());
    payload[20..24].copy_from_slice(&3u32.to_le_bytes());
    payload[24..28].copy_from_slice(&4u32.to_le_bytes());
    payload[28..32].copy_from_slice(&(-7i32).to_le_bytes());
    payload[32 + 16..32 + 20].copy_from_slice(&32i32.to_le_bytes());
    let header = header::parse_replay_header(&payload).unwrap();
    assert_eq!(
        header.custom_versions,
        vec![([0xAABB_CCDD, 2, 3, 4], -7), ([0; 4], 32)]
    );
}

#[test]
fn header_requires_both_supported_network_versions() {
    let mut payload = header_payload();
    payload[4..8].copy_from_slice(&20u32.to_le_bytes());
    assert_err!(
        header::parse_replay_header(&payload),
        ContainerError::UnexpectedNetworkVersion { actual: 20 }
    );
    let mut payload = header_payload();
    payload[16..20].copy_from_slice(&33u32.to_le_bytes());
    assert_err!(
        header::parse_replay_header(&payload),
        ContainerError::UnexpectedEngineNetProtoVersion { actual: 33 }
    );
}

#[test]
fn header_bad_network_magic_rejected() {
    let mut payload = header_payload();
    payload[0..4].copy_from_slice(&0xDEAD_BEEFu32.to_le_bytes());
    let result = header::parse_replay_header(&payload);
    assert_err!(
        result,
        ContainerError::NetworkMagicMismatch {
            actual: 0xDEAD_BEEF
        }
    );
}

#[test]
fn header_negative_custom_version_count_rejected() {
    let mut payload = header_payload();
    payload[8..12].copy_from_slice(&(-1i32).to_le_bytes());
    let result = header::parse_replay_header(&payload);
    assert_err!(result, ContainerError::CountOverflow { .. });
}

#[test]
fn header_truncated_rejected() {
    let result = header::parse_replay_header(&[0x3D, 0xA1, 0xF5, 0x2C]);
    assert_err!(
        result,
        ContainerError::Truncated {
            context: "network version",
            needed: 4,
            available: 0
        }
    );
}

#[test]
fn chunk_iter_multiple_chunks() {
    let mut data = Vec::new();
    data.extend_from_slice(&chunk(0, &[0x11])); // Header
    data.extend_from_slice(&chunk(1, &[0x22, 0x33])); // ReplayData
    data.extend_from_slice(&chunk(3, &[])); // Event (empty)

    let mut iter = ChunkIterator::new(&data, 0);

    let c0 = iter.next_chunk().unwrap().unwrap();
    assert_eq!(c0.chunk_type, ChunkType::Header);
    assert_eq!(c0.size_in_bytes, 1);
    assert_eq!(c0.data_offset, 8);

    let c1 = iter.next_chunk().unwrap().unwrap();
    assert_eq!(c1.chunk_type, ChunkType::ReplayData);
    assert_eq!(c1.size_in_bytes, 2);
    assert_eq!(c1.data_offset, 17);

    let c2 = iter.next_chunk().unwrap().unwrap();
    assert_eq!(c2.chunk_type, ChunkType::Event);
    assert_eq!(c2.size_in_bytes, 0);
    assert_eq!(c2.data_offset, 27);

    assert!(iter.next_chunk().unwrap().is_none());
}

#[test]
fn stream_headers_check_the_extent_and_stop_before_the_payload() {
    let bytes = chunk(17, &[42, 43]);
    for remaining in 0..=bytes.len() {
        // Extra physical bytes must not let a short logical extent through.
        let mut input = bytes.as_slice();
        let result = read_chunk_header(&mut input, remaining as u64);
        let expected = ChunkIterator::new(&bytes[..remaining], 0).next_chunk();
        match (result, expected) {
            (Ok(a), Ok(b)) => assert_eq!(a, b.map(|c| (c.chunk_type, c.size_in_bytes as usize))),
            (Err(ContainerReadError::Container(a)), Err(b)) => {
                assert_eq!(a.to_string(), b.to_string());
            }
            pair => panic!("remaining {remaining}: {pair:?}"),
        }
        assert_eq!(input, &bytes[if remaining < 8 { 0 } else { 8 }..]);
    }
    // Payload extents can exceed usize on 32-bit readers. Real I/O errors
    // must stay distinguishable from a short declared extent.
    assert_eq!(
        read_chunk_header(&mut &bytes[..], u64::MAX).unwrap(),
        Some((ChunkType::Unknown(17), 2))
    );
    assert_err!(
        read_chunk_header(&mut &bytes[..7], 8),
        ContainerReadError::Io(e) if e.kind() == std::io::ErrorKind::UnexpectedEof
    );
}

#[test]
fn chunk_iter_truncated_header_rejected() {
    let data = [0u8; 6];
    let mut iter = ChunkIterator::new(&data, 0);
    assert_err!(
        iter.next_chunk(),
        ContainerError::Truncated {
            context: "chunk header",
            ..
        }
    );
}

#[test]
fn chunk_iter_truncated_payload_rejected() {
    let mut data = Vec::new();
    add_u32(&mut data, 1); // type
    add_i32(&mut data, 100); // size
    data.extend_from_slice(&[0u8; 2]);
    let mut iter = ChunkIterator::new(&data, 0);
    assert_err!(
        iter.next_chunk(),
        ContainerError::Truncated {
            context: "chunk payload",
            ..
        }
    );
}

#[test]
fn chunk_iter_negative_size_rejected() {
    let mut data = Vec::new();
    add_u32(&mut data, 0);
    add_i32(&mut data, -1);
    let mut iter = ChunkIterator::new(&data, 0);
    assert_err!(
        iter.next_chunk(),
        ContainerError::InvalidChunkSize { size: -1 }
    );
}

#[test]
fn preamble_valid_file() {
    let mut data = replay_preamble();
    let after_header = data.len();
    data.extend_from_slice(&chunk(1, &[0xDE; 16]));

    let preamble = parse_preamble(&data).unwrap();
    assert_eq!(preamble.info.length_in_ms, 60000);
    assert_eq!(
        preamble.header.replay_version.branch,
        "++Ares-Core+release-12.10"
    );
    assert_eq!(preamble.remaining_offset, after_header);
}

#[test]
fn preamble_data_before_header_rejected() {
    let mut data = replay_info(&Info::default());
    data.extend_from_slice(&chunk(1, &[0xDE; 16]));

    let result = parse_preamble(&data);
    assert_err!(result, ContainerError::DataBeforeHeader);
}

#[test]
fn preamble_other_chunks_before_the_header_are_rejected() {
    for chunk_type in [
        ChunkType::Checkpoint,
        ChunkType::Event,
        ChunkType::Unknown(0xFFFF_FFFF),
    ] {
        let mut data = replay_info(&Info::default());
        data.extend_from_slice(&chunk(chunk_type.to_raw(), &[0xAB]));
        data.extend_from_slice(&chunk(ChunkType::Header.to_raw(), &header_payload()));

        assert_err!(
            parse_preamble(&data),
            ContainerError::ChunkBeforeHeader { chunk_type: actual } if actual == chunk_type
        );
    }
}

#[test]
fn fstring_length_and_encoding_errors_keep_their_typed_source() {
    let valid = replay_info(&Info::default());
    let name_offset = valid
        .windows(b"Match\0".len())
        .position(|window| window == b"Match\0")
        .expect("friendly name fixture");

    let mut oversized = valid.clone();
    oversized[name_offset - 4..name_offset].copy_from_slice(&i32::MAX.to_le_bytes());
    assert_err!(
        info::parse_replay_info(&oversized),
        ContainerError::FString {
            context: "friendly name",
            source: vrf_bitio::BitError::InvalidLength { length: value, .. },
        } if value == i64::from(i32::MAX)
    );

    let mut invalid_utf8 = valid;
    invalid_utf8[name_offset] = 0xFF;
    assert_err!(
        info::parse_replay_info(&invalid_utf8),
        ContainerError::FString {
            context: "friendly name",
            source: vrf_bitio::BitError::InvalidString { .. },
        }
    );
}

/// A ReplayData payload: Time1 and Time2 zero, SizeInBytes, MemorySizeInBytes,
/// then `body`.
fn replay_data(size: i32, memory: i32, body: &[u8]) -> Vec<u8> {
    let mut payload = vec![0; 8];
    add_i32(&mut payload, size);
    add_i32(&mut payload, memory);
    payload.extend_from_slice(body);
    payload
}

/// A compressed ReplayData chunk whose archive declares 64 bytes of output
/// (decompressed_size 64, compressed_size 4) and carries four bytes that are
/// not a codec stream.
fn compressed_replay_data_needing_64_bytes() -> Vec<u8> {
    replay_data(12, 64, &[64, 0, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0])
}

#[test]
fn compressed_size_must_match_the_enclosing_archive_before_decode() {
    let archive = archive_with_unread_input(&[3, 5, 8], 4);
    let size = archive.len() as i32;
    for delta in [-1, 1] {
        let input = replay_data(size + delta, 3, &archive);
        assert!(matches!(
            decompress_replay_data(&input, true, false),
            Err(ContainerError::OodleCompressedSizeMismatch { archive_size, expected })
            if (archive_size, expected) == (size - 8, size + delta - 8)
        ));
    }
}

#[test]
fn replay_data_reader_matches_the_slice_at_every_chunk_boundary() {
    let mut archive = archive_with_unread_input(&[3, 5, 8], 4);
    let size = archive.len() as i32;
    archive.extend_from_slice(&[1, 2, 3]);
    let empty = archive_with_unread_input(&[], 5);
    for (payload, compressed, encrypted) in [
        (replay_data(empty.len() as i32, 0, &empty), true, false),
        (replay_data(3, 3, &[1, 2, 3, 4]), false, false),
        (replay_data(1, 3, &[1, 2, 3]), false, false),
        (replay_data(size, 3, &archive), true, false),
        (replay_data(size - 1, 3, &archive), true, false),
        (replay_data(size, 4, &archive), true, false),
        (replay_data(-1, 3, &archive), true, false),
        (replay_data(0, -1, &[]), true, false),
        (replay_data(0, 0, &[]), false, true),
        (compressed_replay_data_needing_64_bytes(), true, false),
    ] {
        for cut in 0..=payload.len() {
            let mut input = payload.as_slice();
            let actual = read_replay_data(&mut input, cut, compressed, encrypted);
            assert_eq!(input, &payload[cut..]);
            let mut input = payload.as_slice();
            let mut out = vec![0xaa; 9];
            let reused = read_replay_data_into(&mut input, cut, compressed, encrypted, &mut out);
            assert_eq!(input, &payload[cut..]);
            if reused.is_err() {
                assert!(out.is_empty());
            }
            let reused = reused.map(|unread| (out, unread));
            assert_eq!(
                format!("{actual:?}"),
                format!("{reused:?}"),
                "boundary {cut}"
            );
            let expected =
                decompress_replay_data_with_trailing(&payload[..cut], compressed, encrypted);
            let mut plain = vec![0xaa; 9];
            let reused_plain =
                decompress_replay_data_into(&payload[..cut], compressed, encrypted, &mut plain);
            if reused_plain.is_err() {
                assert!(plain.is_empty());
            }
            let reused_plain = reused_plain.map(|unread| (plain, unread));
            assert_eq!(
                format!("{expected:?}"),
                format!("{reused_plain:?}"),
                "boundary {cut}"
            );
            match (actual, expected) {
                (Ok(a), Ok(b)) => assert_eq!(a, b),
                (Err(ContainerReadError::Container(a)), Err(b)) => {
                    assert_eq!(format!("{a:?}"), format!("{b:?}"));
                }
                results => panic!("boundary {cut}: {results:?}"),
            }
        }
    }
}

#[test]
fn replay_data_into_reuses_capacity_and_clears_on_a_short_body_or_tail() {
    let payload = replay_data(3, 3, &[7, 8, 9, 10]);
    let mut out = Vec::with_capacity(1024);
    let ptr = out.as_ptr();
    for missing in [1, 2] {
        let unread =
            read_replay_data_into(&payload[..], payload.len(), false, false, &mut out).unwrap();
        assert_eq!(unread, 1);
        assert_eq!(out, [7, 8, 9]);
        assert_eq!(out.as_ptr(), ptr);
        let short = &payload[..payload.len() - missing];
        let result = read_replay_data_into(short, payload.len(), false, false, &mut out);
        assert_err!(result, ContainerReadError::Io(e)
            if e.kind() == std::io::ErrorKind::UnexpectedEof);
        assert!(out.is_empty());
    }
}

#[cfg(feature = "oodle")]
#[test]
fn replay_data_into_reuses_the_compressed_output_across_chunks() {
    let mut out = vec![0xff; 1024];
    let ptr = out.as_ptr();
    for bytes in [&[3, 5, 8][..], &[1, 2, 3, 4, 5], &[7]] {
        let archive = archive_with_unread_input(bytes, 2);
        let payload = replay_data(archive.len() as i32, bytes.len() as i32, &archive);
        let unread =
            read_replay_data_into(&payload[..], payload.len(), true, false, &mut out).unwrap();
        assert_eq!(unread, 2);
        assert_eq!(out, bytes);
        assert_eq!(out.as_ptr(), ptr);
    }
}

#[test]
fn replay_data_reader_checks_the_extent_before_and_after_the_codec() {
    let too_big = MAX_ENCODED_CHUNK_SIZE as usize + 1;
    let mut input = &[42][..];
    assert_err!(
        read_replay_data(&mut input, too_big, true, false),
        ContainerReadError::Container(ContainerError::InvalidChunkSize { .. })
    );
    assert_eq!(input, [42]);

    // The source ends within the payload, including in a trailer that the
    // decoder does not need. A structural error cannot hide a short read.
    let payload = replay_data(2, 2, &[5, 6, 7, 8]);
    for compressed in [true, false] {
        for provided in 0..payload.len() {
            let result = read_replay_data(&payload[..provided], payload.len(), compressed, false);
            assert_err!(result, ContainerReadError::Io(error)
                if error.kind() == std::io::ErrorKind::UnexpectedEof);
        }
    }
}

#[cfg(feature = "oodle")]
#[test]
fn streaming_counts_unconsumed_input_independently_of_read_ahead() {
    struct ShortReads<'a>(&'a [u8], usize);
    impl std::io::Read for ShortReads<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = buf.len().min(self.1);
            self.0.read(&mut buf[..n])
        }
    }

    for unread in [0, 3, 20_000] {
        let archive = archive_with_unread_input(&[1, 2, 3, 4, 5], unread);
        let mut payload = replay_data(archive.len() as i32, 5, &archive);
        payload.extend([6, 7, 8]);
        let size = payload.len();
        payload.extend([90, 91]);
        for step in [1, 3, 16_384] {
            let mut input = ShortReads(&payload, step);
            let result = read_replay_data(&mut input, size, true, false).unwrap();
            assert_eq!(result, (vec![1, 2, 3, 4, 5], unread + 3));
            assert_eq!(input.0, [90, 91]);
        }
    }
}

#[cfg(feature = "oodle")]
#[test]
fn streaming_preserves_codec_io_errors_and_the_archive_limit() {
    use std::io::{Error, Read};

    // Fail only in the codec. A permanent failure would mask a lost error
    // by also failing the subsequent read of the unconsumed tail.
    struct BrokenOnce<'a>(&'a [u8], bool);
    impl Read for BrokenOnce<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if std::mem::take(&mut self.1) {
                Err(Error::other("injected input failure"))
            } else {
                self.0.read(buf)
            }
        }
    }

    let mut archive = archive_with_unread_input(&[3, 4, 5], 0);
    let payload = replay_data(archive.len() as i32, 3, &archive);
    let input = payload[..26].chain(BrokenOnce(&payload[26..], true));
    let result = read_replay_data(input, payload.len(), true, false);
    assert_err!(result, ContainerReadError::Io(error)
        if error.to_string() == "injected input failure");

    for len in 26..payload.len() {
        let result = read_replay_data(&payload[..len], payload.len(), true, false);
        assert_err!(result, ContainerReadError::Io(error)
            if error.kind() == std::io::ErrorKind::UnexpectedEof);
    }

    // The last plain byte is present in the chunk, just outside the
    // declared archive. The codec must never be able to read it.
    archive[4..8].copy_from_slice(&4_i32.to_le_bytes());
    let payload = replay_data(archive.len() as i32 - 1, 3, &archive);
    let mut input = payload.as_slice();
    let result = read_replay_data(&mut input, payload.len(), true, false);
    assert_err!(
        result,
        ContainerReadError::Container(ContainerError::OodleDecompression(_))
    );
    assert!(input.is_empty());
}

/// Without the decoder a compressed archive is refused by name, not emptied.
#[cfg(not(feature = "oodle"))]
#[test]
fn a_compressed_archive_without_the_decoder_is_refused() {
    let payload = compressed_replay_data_needing_64_bytes();
    assert_err!(
        decompress_replay_data(&payload, true, false),
        ContainerError::OodleUnsupported { needed: 64 }
    );
}

/// With the decoder the same archive reaches the codec, which rejects it.
#[cfg(feature = "oodle")]
#[test]
fn a_compressed_archive_with_the_decoder_reaches_the_codec() {
    let payload = compressed_replay_data_needing_64_bytes();
    assert_err!(
        decompress_replay_data(&payload, true, false),
        ContainerError::OodleDecompression(_)
    );
}

/// An archive that panicked upstream is a clean decompression error on
/// both archive paths. Whether the codec panics or returns `Err` on it is the
/// codec's choice, so only the variant is asserted; the boundary itself is
/// pinned by `the_codec_panic_boundary_turns_a_panic_into_an_error`.
#[cfg(feature = "oodle")]
#[test]
fn a_corrupt_archive_is_reported_as_a_decompression_error() {
    let archive = archive_that_panics_the_codec();
    let payload = replay_data(archive.len() as i32, 64, &archive);
    let result = std::panic::catch_unwind(|| decompress_replay_data(&payload, true, false));
    assert!(
        matches!(result, Ok(Err(ContainerError::OodleDecompression(_)))),
        "expected a decompression error, got {result:?}"
    );

    #[cfg(feature = "checkpoint")]
    {
        let result = std::panic::catch_unwind(|| decompress_checkpoint(&archive, true, false));
        assert!(
            matches!(result, Ok(Err(ContainerError::OodleDecompression(_)))),
            "{result:?}"
        );
    }
}

/// An archive claiming `decompressed` output bytes around `body`.
#[cfg(feature = "oodle")]
fn archive_claiming(decompressed: i32, body: &[u8]) -> Vec<u8> {
    let mut archive = Vec::new();
    add_i32(&mut archive, decompressed);
    add_i32(&mut archive, body.len() as i32);
    archive.extend_from_slice(body);
    archive
}

/// A tiny chunk declaring the largest allowed output is refused on its framing
/// before any buffer is sized: its 4 input bytes cannot hold the 2048 block
/// headers 256 MiB needs. The message names the framing check, which a codec
/// failure after a 256 MiB zero-fill could not.
#[cfg(feature = "oodle")]
#[test]
fn a_tiny_archive_declaring_the_maximum_output_is_refused_before_allocation() {
    let archive = archive_claiming(256 * 1024 * 1024, &[0x4C, 0x06, 0, 0]);
    let payload = replay_data(archive.len() as i32, 256 * 1024 * 1024, &archive);
    let mut out = Vec::new();
    let error = decompress_replay_data_into(&payload, true, false, &mut out).unwrap_err();
    assert!(
        matches!(&error, ContainerError::OodleDecompression(m) if m.contains("cannot hold")),
        "{error:?}"
    );
    assert_eq!(out.capacity(), 0, "nothing was reserved");
    #[cfg(feature = "checkpoint")]
    {
        let error = decompress_checkpoint_into(&archive, true, false, &mut out).unwrap_err();
        assert!(
            matches!(&error, ContainerError::OodleDecompression(m) if m.contains("cannot hold")),
            "{error:?}"
        );
        assert_eq!(out.capacity(), 0);
    }
}

/// Enough input but a first block header no decoder accepts is refused by the
/// same check, for each way the header can be wrong, and a valid header is
/// not (the codec then decodes it).
#[cfg(feature = "oodle")]
#[test]
fn an_archive_opening_with_an_invalid_block_header_is_refused_before_allocation() {
    let mut out = Vec::new();
    for (b1, b2) in [
        (0x00, 0x06),
        (0x4D, 0x06),
        (0x5C, 0x06),
        (0x4C, 0x00),
        (0x4C, 0x07),
    ] {
        let mut body = vec![0; 2048];
        body[..2].copy_from_slice(&[b1, b2]);
        let archive = archive_claiming(256 * 1024 * 1024, &body);
        let payload = replay_data(archive.len() as i32, 256 * 1024 * 1024, &archive);
        let error = decompress_replay_data_into(&payload, true, false, &mut out).unwrap_err();
        assert!(
            matches!(&error, ContainerError::OodleDecompression(m) if m.starts_with("invalid block header")),
            "{b1:#x} {b2:#x}: {error:?}"
        );
        assert_eq!(out.capacity(), 0);
    }
    // Every decoder type the codec knows passes the check; it is the codec
    // that then rejects this body, not the framing.
    for decoder in [0x05, 0x06, 0x0A, 0x0B, 0x0C, 0x86] {
        let archive = archive_claiming(64, &[0x4C, decoder, 0, 0]);
        let payload = replay_data(archive.len() as i32, 64, &archive);
        let result = std::panic::catch_unwind(|| decompress_replay_data(&payload, true, false));
        let message = format!("{result:?}");
        assert!(
            !message.contains("invalid block header") && !message.contains("cannot hold"),
            "{decoder:#x}: {message}"
        );
    }
}

/// The `_into` forms reuse the caller's buffer: the plaintext equals the
/// allocating form's, a failure leaves the buffer empty, and capacity beyond
/// 16 MiB retained from an earlier call is dropped.
#[cfg(feature = "oodle")]
#[test]
fn decompress_into_reuses_and_bounds_the_callers_buffer() {
    let archive = archive_with_unread_input(&[1, 2, 3, 4, 5], 0);
    let payload = replay_data(archive.len() as i32, 5, &archive);
    let mut out = Vec::with_capacity(1024);
    let capacity = out.capacity();
    for _ in 0..3 {
        assert_eq!(
            decompress_replay_data_into(&payload, true, false, &mut out).unwrap(),
            0
        );
        assert_eq!(out, [1, 2, 3, 4, 5]);
        assert_eq!(
            out.capacity(),
            capacity,
            "the buffer is reused, not replaced"
        );
    }

    let bad = replay_data(archive.len() as i32, 6, &archive);
    assert!(decompress_replay_data_into(&bad, true, false, &mut out).is_err());
    assert!(out.is_empty(), "an error leaves nothing behind");

    let mut huge = Vec::with_capacity(64 * 1024 * 1024);
    huge.push(9);
    decompress_replay_data_into(&payload, true, false, &mut huge).unwrap();
    assert_eq!(huge, [1, 2, 3, 4, 5]);
    assert!(huge.capacity() <= 16 * 1024 * 1024, "{}", huge.capacity());

    // The uncompressed form shares the same contract.
    let plain = replay_data(3, 3, &[7, 8, 9]);
    decompress_replay_data_into(&plain, false, false, &mut out).unwrap();
    assert_eq!(out, [7, 8, 9]);

    #[cfg(feature = "checkpoint")]
    {
        let unread = decompress_checkpoint_into(&archive, true, false, &mut out).unwrap();
        assert_eq!((unread, out.as_slice()), (0, &[1, 2, 3, 4, 5][..]));
        assert_eq!(
            decompress_checkpoint_into(&[1, 2], false, false, &mut out).unwrap(),
            0
        );
        assert_eq!(out, [1, 2]);
    }
}

/// The uncompressed checkpoint form replaces a reused buffer instead of
/// appending to it, and an error still leaves the buffer empty.
#[cfg(feature = "checkpoint")]
#[test]
fn decompress_checkpoint_into_replaces_a_nonempty_buffer_when_uncompressed() {
    let mut out = vec![9, 8, 7, 6];
    let unread = decompress_checkpoint_into(&[1, 2, 3], false, false, &mut out).unwrap();
    assert_eq!((unread, out.as_slice()), (0, &[1, 2, 3][..]));

    let mut stale = vec![4, 5, 6];
    assert!(decompress_checkpoint_into(&[1, 2, 3], false, true, &mut stale).is_err());
    assert!(stale.is_empty(), "an error leaves nothing behind");
}

/// An LZNA memset quantum (0x4000 x 0x11) followed by a whole match of
/// distance one. Every copied byte becomes the source for the next byte,
/// regardless of the caller's initial buffer contents.
#[cfg(feature = "oodle")]
#[test]
fn a_reused_buffer_decodes_an_overlapping_whole_match_like_a_fresh_one() {
    let stream = [0x0C, 0x05, 0x7F, 0xFF, 0x11, 0x3F, 0xFF, 0x80, 0x00];
    let archive = archive_claiming(0x4010, &stream);
    let payload = replay_data(archive.len() as i32, 0x4010, &archive);
    let expected = vec![0x11; 0x4010];

    type Decode = fn(&[u8], &mut Vec<u8>);
    let entry_points: &[(&str, &[u8], Decode)] = &[
        ("slice", &payload, |input, out| {
            decompress_replay_data_into(input, true, false, out).unwrap();
        }),
        ("streaming", &payload, |input, out| {
            read_replay_data_into(input, input.len(), true, false, out).unwrap();
        }),
        #[cfg(feature = "checkpoint")]
        ("checkpoint", &archive, |input, out| {
            decompress_checkpoint_into(input, true, false, out).unwrap();
        }),
    ];
    // Collected, so one failing entry point does not hide the others.
    let mut wrong = Vec::new();
    for &(name, input, decode) in entry_points {
        for mut out in [Vec::new(), vec![0xEE; 0x4010]] {
            let held = out.len();
            decode(input, &mut out);
            if out != expected {
                let first = out.iter().zip(&expected).position(|(a, b)| a != b);
                wrong.push(format!(
                    "{name}, buffer holding {held} bytes: length {}, first difference {:?}",
                    out.len(),
                    first.map(|at| (at, out[at], expected[at])),
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The boundary `inflate` runs the codec behind, driven by closures that are
/// known to panic, so it stays tested whatever the codec does with a given
/// stream: a `&str` or `String` panic becomes `OodleDecompression` carrying its
/// message, any other payload is still an error, and an `Err` or `Ok` from the
/// closure passes through untouched.
#[cfg(feature = "oodle")]
#[test]
fn the_codec_panic_boundary_turns_a_panic_into_an_error() {
    use crate::oodle::catch_codec_panic;

    let caught = std::panic::catch_unwind(|| {
        (
            catch_codec_panic::<()>(|| panic!("static message")),
            catch_codec_panic::<()>(|| panic!("formatted {}", 7)),
            catch_codec_panic::<()>(|| std::panic::panic_any(7_u32)),
        )
    });
    let Ok((literal, formatted, opaque)) = caught else {
        panic!("a panic escaped the codec boundary");
    };
    assert!(
        matches!(&literal, Err(ContainerError::OodleDecompression(m)) if m == "decoder panicked: static message"),
        "{literal:?}"
    );
    assert!(
        matches!(&formatted, Err(ContainerError::OodleDecompression(m)) if m == "decoder panicked: formatted 7"),
        "{formatted:?}"
    );
    assert!(
        matches!(&opaque, Err(ContainerError::OodleDecompression(m)) if m == "decoder panicked: non-string panic payload"),
        "{opaque:?}"
    );

    assert_err!(
        catch_codec_panic::<()>(|| Err(ContainerError::OodleDecompression("rejected".into()))),
        ContainerError::OodleDecompression(m) if m == "rejected"
    );
    assert!(matches!(catch_codec_panic(|| Ok(5_u8)), Ok(5)));
}

#[test]
fn preamble_no_header_chunk_rejected() {
    let data = replay_info(&Info::default());
    let result = parse_preamble(&data);
    assert_err!(result, ContainerError::MissingHeaderChunk);
}

#[test]
fn replay_data_meta_valid() {
    let mut payload = Vec::new();
    add_u32(&mut payload, 1000); // time1
    add_u32(&mut payload, 2000); // time2
    add_i32(&mut payload, 64); // size_in_bytes
    add_i32(&mut payload, 128); // memory_size_in_bytes
    payload.extend_from_slice(&[0u8; 64]); // data placeholder

    let meta = parse_replay_data_meta(&payload).unwrap();
    assert_eq!(meta.time1, 1000);
    assert_eq!(meta.time2, 2000);
    assert_eq!(meta.size_in_bytes, 64);
    assert_eq!(meta.memory_size_in_bytes, 128);
}

#[test]
fn replay_data_meta_truncated() {
    let payload = [0u8; 12]; // needs 16
    let result = parse_replay_data_meta(&payload);
    assert_err!(result, ContainerError::Truncated { .. });
}

#[test]
fn replay_data_meta_negative_memory_size_rejected() {
    let result = parse_replay_data_meta(&replay_data(10, -1, &[]));
    assert_err!(result, ContainerError::InvalidMemorySize { size: -1 });
}

#[test]
fn decompress_uncompressed_size_mismatch_rejected() {
    let payload = replay_data(10, 20, &[0; 20]);
    let result = decompress_replay_data(&payload, false, false);
    assert_err!(result, ContainerError::SizeMismatch { .. });
}

/// Payload bytes past `SizeInBytes` are counted, not cut away with the slice:
/// the uncompressed path here, the Oodle path in the codec-unread test below.
#[test]
fn replay_data_trailing_bytes_are_reported_not_discarded() {
    // Three bytes past the declared archive.
    let payload = replay_data(4, 4, &[0xDE, 0xAD, 0xBE, 0xEF, 0x11, 0x22, 0x33]);

    let meta = parse_replay_data_meta(&payload).unwrap();
    assert_eq!(meta.trailing_bytes, 3);

    let (plain, trailing) = decompress_replay_data_with_trailing(&payload, false, false).unwrap();
    assert_eq!(plain, vec![0xDE, 0xAD, 0xBE, 0xEF]);
    assert_eq!(trailing, 3, "the excess must be counted, not discarded");
}

/// An exactly-sized payload reports zero, so the counter cannot be confused
/// with ordinary framing.
#[test]
fn replay_data_exact_payload_reports_no_trailing_bytes() {
    let payload = replay_data(4, 4, &[1, 2, 3, 4]);
    assert_eq!(parse_replay_data_meta(&payload).unwrap().trailing_bytes, 0);
    let (plain, trailing) = decompress_replay_data_with_trailing(&payload, false, false).unwrap();
    assert_eq!(plain, [1, 2, 3, 4]);
    assert_eq!(trailing, 0);
    let wrapped = decompress_replay_data(&payload, false, false).unwrap();
    assert_eq!(wrapped, plain, "the public wrapper returns the same bytes");
}

/// A `SizeInBytes` larger than the payload is truncation, not a negative
/// residual: the count must saturate at zero rather than wrap.
#[test]
fn replay_data_short_payload_reports_no_trailing_bytes() {
    let payload = replay_data(64, 64, &[1, 2, 3, 4]);
    assert_eq!(parse_replay_data_meta(&payload).unwrap().trailing_bytes, 0);
    assert_err!(
        decompress_replay_data(&payload, false, false),
        ContainerError::Truncated { .. }
    );
}

/// Archive bytes no block reads are counted together with the framing residual
/// past `SizeInBytes`, and an archive read to the end reports zero.
#[cfg(feature = "oodle")]
#[test]
fn replay_data_input_the_codec_never_reads_is_counted() {
    for (unread, past_archive) in [(7, 0), (0, 0), (7, 3)] {
        let archive = archive_with_unread_input(&[1, 2, 3, 4, 5], unread);
        let mut payload = replay_data(archive.len() as i32, 5, &archive);
        payload.extend(std::iter::repeat_n(0xCD, past_archive));

        let (plain, count) = decompress_replay_data_with_trailing(&payload, true, false).unwrap();
        assert_eq!(plain, [1, 2, 3, 4, 5]);
        assert_eq!(
            count,
            unread + past_archive,
            "every payload byte no reader consumed must be counted"
        );
    }
}

/// The same residual in a checkpoint archive, which has no framing residual
/// of its own: the archive slice is exactly its declared size.
#[cfg(all(feature = "oodle", feature = "checkpoint"))]
#[test]
fn checkpoint_input_the_codec_never_reads_is_counted() {
    for unread in [7, 0] {
        let archive = archive_with_unread_input(&[1, 2, 3, 4, 5], unread);
        let (plain, count) = decompress_checkpoint_with_trailing(&archive, true, false).unwrap();
        assert_eq!(plain, [1, 2, 3, 4, 5]);
        assert_eq!(count, unread, "input the codec never read must be counted");
        assert_eq!(decompress_checkpoint(&archive, true, false).unwrap(), plain);
    }
}

#[test]
fn decompress_encrypted_rejected() {
    let payload = [0u8; 32];
    let result = decompress_replay_data(&payload, false, true);
    assert_err!(result, ContainerError::EncryptedNotSupported);
}

// Gated with the parser it exercises, so a build without `event` still compiles.
#[cfg(feature = "event")]
mod event_chunks {
    use super::*;

    /// The inner payload of the first `roundStarted` event in 02d4d478, byte for
    /// byte: real bytes, whose 46-byte length the parser must respect exactly.
    const REFERENCE_ROUND_START_PAYLOAD: [u8; 46] = [
        0x02, 0x00, 0x00, 0x00, // group tag (RoundStart)
        0x00, 0x00, 0x00, 0x00, // one group-dependent word
        0x1E, 0x00, 0x00, 0x00, // FString length: 30
        b'E', b'R', b'e', b'p', b'l', b'a', b'y', b'E', b'v', b'e', b'n', b't', b'G', b'r', b'o',
        b'u', b'p', b':', b':', b'R', b'o', b'u', b'n', b'd', b'S', b't', b'a', b'r', b't', 0x00,
        0x22, 0xC0, 0x7F, 0x3D, // f32 seconds
    ];

    /// Build an Event chunk payload from its six header fields.
    fn build_event_chunk(
        id: &str,
        group: &str,
        metadata: &str,
        time1: u32,
        time2: u32,
        body: &[u8],
    ) -> Vec<u8> {
        let mut buf = Vec::new();
        add_fstring(&mut buf, id);
        add_fstring(&mut buf, group);
        add_fstring(&mut buf, metadata);
        add_u32(&mut buf, time1);
        add_u32(&mut buf, time2);
        add_i32(&mut buf, body.len() as i32);
        buf.extend_from_slice(body);
        buf
    }

    #[test]
    fn event_chunk_reference_round_start() {
        let payload = build_event_chunk(
            "02d4d478-1dfb-4412-9a77-29ca29105a9d_DC4D6C49E0C640FD814D88134F0A8642",
            "roundStarted",
            "0",
            62,
            62,
            &REFERENCE_ROUND_START_PAYLOAD,
        );

        let event = parse_event_chunk(&payload).unwrap();
        assert_eq!(
            event.id,
            "02d4d478-1dfb-4412-9a77-29ca29105a9d_DC4D6C49E0C640FD814D88134F0A8642"
        );
        assert_eq!(event.group, "roundStarted");
        assert_eq!(event.metadata, "0");
        assert_eq!(event.time1, 62);
        assert_eq!(event.time2, 62);
        assert_eq!(event.size_in_bytes, 46);
        // The payload is handed back untouched -- not reinterpreted, not truncated.
        assert_eq!(event.payload, &REFERENCE_ROUND_START_PAYLOAD);
        assert_eq!(event.trailing_bytes, 0);
    }

    #[test]
    fn event_payload_reference_round_start_exposes_every_structural_value() {
        let payload = parse_event_payload(&REFERENCE_ROUND_START_PAYLOAD, 1)
            .expect("the measured one-word layout must consume the payload exactly");

        assert_eq!(payload.tag, 2);
        assert_eq!(payload.words, vec![0]);
        assert_eq!(payload.name, "EReplayEventGroup::RoundStart");
        assert_eq!(payload.seconds.to_bits(), 0x3D7F_C022);
    }

    #[test]
    fn ultimate_and_switch_payloads_carry_one_little_endian_word_and_a_clock() {
        for (group, tag, value, name) in [
            (
                "characterUltimateUsed",
                11,
                0x0102_0304,
                "CharacterUltimateUsed",
            ),
            ("switchTeams", 3, 25, "SwitchTeams"),
        ] {
            let mut body = Vec::new();
            add_u32(&mut body, tag);
            add_u32(&mut body, value);
            add_fstring(&mut body, &format!("EReplayEventGroup::{name}"));
            body.extend_from_slice(&1.25_f32.to_le_bytes());
            let chunk = build_event_chunk("id", group, "25", 1250, 1250, &body);
            let event = parse_event_chunk(&chunk).unwrap();
            let payload = validate_known_event(&event, EventValidation::Strict).unwrap();
            assert_eq!((payload.tag, payload.words), (tag, vec![value]));
            for end in 0..body.len() {
                assert!(parse_known_event_payload(group, &body[..end]).is_none());
            }
            body.push(0);
            assert!(parse_known_event_payload(group, &body).is_none());
        }
    }

    #[test]
    fn event_payload_refuses_a_word_count_that_does_not_consume_exactly() {
        assert!(parse_event_payload(&REFERENCE_ROUND_START_PAYLOAD, 0).is_none());
        assert!(parse_event_payload(&REFERENCE_ROUND_START_PAYLOAD, 2).is_none());
    }

    #[test]
    fn known_event_payload_requires_the_measured_name_and_tag() {
        let parsed = parse_known_event_payload("roundStarted", &REFERENCE_ROUND_START_PAYLOAD)
            .expect("the reference enum name is the measured public constant");
        assert_eq!(parsed.name, "EReplayEventGroup::RoundStart");

        assert!(parse_known_event_payload("futureGroup", &REFERENCE_ROUND_START_PAYLOAD).is_none());

        let mut renamed = REFERENCE_ROUND_START_PAYLOAD.to_vec();
        renamed[12] = b'X';
        assert!(parse_known_event_payload("roundStarted", &renamed).is_none());

        let mut retagged = REFERENCE_ROUND_START_PAYLOAD.to_vec();
        retagged[..4].copy_from_slice(&99u32.to_le_bytes());
        assert!(parse_known_event_payload("roundStarted", &retagged).is_none());
    }

    /// The reference chunk, parsed back, then altered by `change`.
    fn reference_event(
        change: impl FnOnce(&mut EventChunk<'_>),
    ) -> (Vec<u8>, EventValidationInputs) {
        let bytes = build_event_chunk(
            "id",
            "roundStarted",
            "0",
            62,
            62,
            &REFERENCE_ROUND_START_PAYLOAD,
        );
        let mut inputs = EventValidationInputs::default();
        {
            let mut event = parse_event_chunk(&bytes).unwrap();
            change(&mut event);
            inputs.group = event.group.clone();
            inputs.time1 = event.time1;
            inputs.size = event.size_in_bytes;
            inputs.trailing = event.trailing_bytes;
            inputs.payload = event.payload.to_vec();
        }
        (bytes, inputs)
    }

    #[derive(Default)]
    struct EventValidationInputs {
        group: String,
        time1: u32,
        size: i32,
        trailing: usize,
        payload: Vec<u8>,
    }

    fn validate(
        inputs: &EventValidationInputs,
        mode: EventValidation,
    ) -> Result<u32, EventValidationError> {
        let bytes = build_event_chunk(
            "id",
            &inputs.group,
            "0",
            inputs.time1,
            inputs.time1,
            &inputs.payload,
        );
        let mut event = parse_event_chunk(&bytes).unwrap();
        event.size_in_bytes = inputs.size;
        event.trailing_bytes = inputs.trailing;
        validate_known_event(&event, mode).map(|payload| payload.tag)
    }

    /// `Layout` is exactly what the export did before the helper existed
    /// (`parse_known_event_payload` then the seconds check); `Strict` adds the
    /// framing and the first failing check is the one reported.
    #[test]
    fn validate_known_event_layout_mode_is_the_exports_composition_and_strict_adds_framing() {
        let reference = |inputs: &EventValidationInputs| {
            let layout = known_event_word_count(&inputs.group)
                .and_then(|_| parse_known_event_payload(&inputs.group, &inputs.payload));
            match layout {
                None if known_event_word_count(&inputs.group).is_none() => {
                    Err(EventValidationError::UnknownGroup)
                }
                None => Err(EventValidationError::Layout),
                Some(payload)
                    if !event_payload_seconds_matches_time(inputs.time1, payload.seconds) =>
                {
                    Err(EventValidationError::Time)
                }
                Some(payload) => Ok(payload.tag),
            }
        };
        let mut retagged = REFERENCE_ROUND_START_PAYLOAD.to_vec();
        retagged[..4].copy_from_slice(&99u32.to_le_bytes());
        let mut extra_byte = REFERENCE_ROUND_START_PAYLOAD.to_vec();
        extra_byte.push(0);
        type Verdict = Result<u32, EventValidationError>;
        let cases: Vec<(&str, EventValidationInputs, Verdict, Verdict)> = vec![
            ("reference", reference_event(|_| {}).1, Ok(2), Ok(2)),
            (
                "wrong size",
                {
                    let mut i = reference_event(|_| {}).1;
                    i.size += 1;
                    i
                },
                Ok(2),
                Err(EventValidationError::PayloadSize),
            ),
            (
                "trailing bytes",
                {
                    let mut i = reference_event(|_| {}).1;
                    i.trailing = 1;
                    i
                },
                Ok(2),
                Err(EventValidationError::TrailingBytes),
            ),
            (
                "unknown group",
                {
                    let mut i = reference_event(|_| {}).1;
                    i.group = "futureGroup".into();
                    i
                },
                Err(EventValidationError::UnknownGroup),
                Err(EventValidationError::UnknownGroup),
            ),
            (
                "time off",
                {
                    let mut i = reference_event(|_| {}).1;
                    i.time1 = 70;
                    i
                },
                Err(EventValidationError::Time),
                Err(EventValidationError::Time),
            ),
            (
                "retagged",
                {
                    let mut i = reference_event(|_| {}).1;
                    i.payload = retagged;
                    i
                },
                Err(EventValidationError::Layout),
                Err(EventValidationError::Layout),
            ),
            (
                "extra payload byte",
                {
                    let mut i = reference_event(|_| {}).1;
                    i.payload = extra_byte;
                    i.size = 47;
                    i
                },
                Err(EventValidationError::Layout),
                Err(EventValidationError::Layout),
            ),
            (
                "size and layout",
                {
                    let mut i = reference_event(|_| {}).1;
                    i.size = 0;
                    i.payload.truncate(10);
                    i
                },
                Err(EventValidationError::Layout),
                Err(EventValidationError::PayloadSize),
            ),
        ];
        for (case, inputs, layout, strict) in cases {
            assert_eq!(validate(&inputs, EventValidation::Layout), layout, "{case}");
            assert_eq!(validate(&inputs, EventValidation::Strict), strict, "{case}");
            assert_eq!(
                validate(&inputs, EventValidation::Layout),
                reference(&inputs),
                "{case}: layout is the old composition"
            );
        }
    }

    #[test]
    fn known_event_utf16_name_requires_its_terminator_only_in_strict() {
        let name = "EReplayEventGroup::RoundStart";
        for (terminated, layout, strict) in [
            (true, Ok(2), Ok(2)),
            (false, Ok(2), Err(EventValidationError::Layout)),
        ] {
            let mut units: Vec<u16> = name.encode_utf16().collect();
            if terminated {
                units.push(0);
            }
            let mut payload = Vec::new();
            add_u32(&mut payload, 2);
            add_u32(&mut payload, 0);
            add_i32(&mut payload, -(units.len() as i32));
            for unit in units {
                add_u16(&mut payload, unit);
            }
            add_f32(&mut payload, 1.5);
            let inputs = EventValidationInputs {
                group: "roundStarted".into(),
                time1: 1500,
                size: payload.len() as i32,
                trailing: 0,
                payload,
            };
            assert_eq!(validate(&inputs, EventValidation::Layout), layout);
            assert_eq!(validate(&inputs, EventValidation::Strict), strict);
        }
    }

    /// Every entry must come back out of all three accessors, and a group listed
    /// twice would leave the second unreachable. The values themselves are
    /// pinned against the adapter's allowlists in vrfkit's adapter_contract.
    #[test]
    fn every_known_event_group_round_trips_through_its_accessors() {
        let mut seen = std::collections::BTreeSet::new();
        for known in KNOWN_EVENT_GROUPS {
            assert!(seen.insert(known.group), "{} is listed twice", known.group);
            assert_eq!(known_event_word_count(known.group), Some(known.word_count));
            assert_eq!(
                known_event_payload_name(known.group),
                Some(known.payload_name)
            );
            assert_eq!(
                known_event_payload_tag(known.group),
                Some(known.payload_tag)
            );
        }
    }

    /// The const lookup compares bytes by hand; a prefix, an extension or a
    /// case change must not match.
    #[test]
    fn known_event_lookup_matches_only_the_whole_group_name() {
        for near_miss in [
            "",
            "characterDeat",
            "characterDeathX",
            "CharacterDeath",
            "spikePlanted ",
            "spike",
        ] {
            assert_eq!(known_event_word_count(near_miss), None, "{near_miss:?}");
            assert_eq!(known_event_payload_name(near_miss), None, "{near_miss:?}");
            assert_eq!(known_event_payload_tag(near_miss), None, "{near_miss:?}");
        }
    }

    #[test]
    fn event_payload_seconds_matches_the_chunk_millisecond_time() {
        let seconds = f32::from_bits(0x3D7F_C022);
        assert!(event_payload_seconds_matches_time(62, seconds));
        assert!(event_payload_seconds_matches_time(100, 0.1));
        assert!(!event_payload_seconds_matches_time(103, 0.1));
        assert!(!event_payload_seconds_matches_time(0, f32::NAN));
        assert!(!event_payload_seconds_matches_time(0, f32::INFINITY));
    }

    #[test]
    fn event_chunk_zero_length_payload_accepted() {
        let payload = build_event_chunk("id", "group", "meta", 1, 2, &[]);
        let event = parse_event_chunk(&payload).unwrap();
        assert_eq!(event.size_in_bytes, 0);
        assert!(event.payload.is_empty());
        assert_eq!(event.trailing_bytes, 0);
    }

    #[test]
    fn event_chunk_negative_payload_size_rejected() {
        let mut payload = Vec::new();
        add_fstring(&mut payload, "id");
        add_fstring(&mut payload, "group");
        add_fstring(&mut payload, "");
        add_u32(&mut payload, 1);
        add_u32(&mut payload, 1);
        add_i32(&mut payload, -1);

        assert_err!(
            parse_event_chunk(&payload),
            ContainerError::InvalidEventPayloadSize { size: -1 }
        );
    }

    #[test]
    fn event_chunk_payload_shorter_than_declared_rejected() {
        // Reading the short slice as the whole payload is the silent truncation
        // this must not do.
        let mut payload = build_event_chunk("id", "group", "", 1, 1, &[0u8; 64]);
        payload.truncate(payload.len() - 60);

        let err = parse_event_chunk(&payload).unwrap_err();
        assert!(
            matches!(
                err,
                ContainerError::Truncated {
                    context: "event payload",
                    needed: 64,
                    available: 4
                }
            ),
            "expected a truncated-payload error, got: {err}"
        );
    }

    #[test]
    fn event_chunk_truncated_header_rejected() {
        // The header itself runs off the end: an id, then nothing.
        let mut payload = Vec::new();
        add_fstring(&mut payload, "id");
        assert_err!(
            parse_event_chunk(&payload),
            ContainerError::FString {
                context: "event group",
                source: vrf_bitio::BitError::Eof { .. },
            }
        );
    }

    #[test]
    fn event_chunk_trailing_bytes_are_counted_not_dropped() {
        let mut payload = build_event_chunk("id", "group", "", 1, 1, &[0x01, 0x02]);
        payload.extend_from_slice(&[0xFF; 3]);

        let event = parse_event_chunk(&payload).unwrap();
        // An empty FString, as `characterDeath` metadata is, is a real value.
        assert_eq!(event.metadata, "");
        assert_eq!(event.payload, &[0x01, 0x02]);
        assert_eq!(event.trailing_bytes, 3);
    }

    /// `[u32 tag][words][FString name][f32 seconds]`, seconds fixed at 1.5.
    fn event_payload(tag: u32, words: &[u32], name: &str) -> Vec<u8> {
        let mut out = Vec::new();
        add_u32(&mut out, tag);
        for &word in words {
            add_u32(&mut out, word);
        }
        add_fstring(&mut out, name);
        add_f32(&mut out, 1.5);
        out
    }

    /// A measured zero-word group is still checked through its tag, FString
    /// and trailing f32: zero is an established arity, not an absent claim.
    #[test]
    fn event_payload_accepts_a_zero_word_layout_that_consumes_exactly() {
        let payload = event_payload(4, &[], "EReplayEventGroup::SpikePlanted");
        let parsed = parse_event_payload(&payload, 0).expect("zero-word layout");
        assert_eq!(parsed.tag, 4);
        assert!(parsed.words.is_empty());
        assert_eq!(parsed.name, "EReplayEventGroup::SpikePlanted");
        assert_eq!(parsed.seconds, 1.5);
    }

    /// characterDeath is the only multi-word group. The one-word reference's
    /// word is 0, so only distinct nonzero words show a word swapped, dropped
    /// or zeroed on its way to `events.parquet`'s word0 and word1.
    #[test]
    fn event_payload_yields_multi_word_values_in_order() {
        let payload = event_payload(
            8,
            &[0x1111_1111, 0x2222_2222],
            "EReplayEventGroup::CharacterDeath",
        );
        let parsed = parse_event_payload(&payload, 2).expect("two-word layout");
        assert_eq!(parsed.tag, 8);
        assert_eq!(parsed.words, [0x1111_1111, 0x2222_2222]);
        assert_eq!(parsed.name, "EReplayEventGroup::CharacterDeath");
        assert_eq!(parsed.seconds, 1.5);
    }

    /// A payload shorter than the layout's fixed parts cannot be verified, so
    /// it yields nothing rather than whatever a partial read returns.
    #[test]
    fn event_payload_refuses_a_payload_shorter_than_its_fixed_parts() {
        assert!(parse_event_payload(&[0xAB; 3], 0).is_none());
        assert!(parse_event_payload(&[0u8; 6], 1).is_none());
    }
}
