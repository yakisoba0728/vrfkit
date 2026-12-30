#![forbid(unsafe_code)]

use super::{Short, chunk, narrow, structure, wide, words};
use std::io::{self, Cursor, Read, Seek, SeekFrom};
use vrf_base::Fault;
use vrf_container::{
    ChunkType, ContainerError as Error, ContainerReadError, FILE_MAGIC, MAX_HEADER_CHUNK_BYTES,
    NETWORK_MAGIC, Preamble, parse_replay_header, parse_replay_info, preamble, read_preamble,
    read_preamble_seek, read_preamble_seek_with_limit,
};

const LOCAL: [u32; 5] = [0x95a4f03e, 0x7e0b49e4, 0xba43d356, 0x94ff87d9, 7];
const B: &str = "++Ares-Core+release-13.11";

fn info() -> Vec<u8> {
    let mut data = words(&[0x43f4efdd, 7, 1]);
    data.extend(words(&LOCAL));
    data.extend(words(&[65555, 78, 99]));
    data.extend(wide("Synthetic \t\u{3000}"));
    data.extend(words(&[0, 0x01234567, 0xfedcba98, 1, 0, 0]));
    data
}

fn network(branch: &str, extra: Option<&[u8]>) -> Vec<u8> {
    let mut buf = words(&[0x2cf5a13d, 19, 0, 0x8081, 32, 67, 2, 4, 6, 8]);
    for v in [13u16, 11, 2] {
        buf.extend(v.to_le_bytes());
    }
    buf.extend(10001u32.to_le_bytes());
    buf.extend(narrow(branch));
    if let Some(raw) = extra {
        buf.extend((raw.len() as u32).to_le_bytes());
        buf.extend(raw);
    }
    buf.extend(words(&[522, 11, 41, 2]));
    buf.extend(narrow("A"));
    buf.extend(14u32.to_le_bytes());
    buf.extend(wide("B"));
    buf.extend(words(&[15, 2, 1]));
    buf.extend(wide("Mode"));
    for v in [12.0f32, 24.0, 11.5, 250.25] {
        buf.extend(v.to_le_bytes());
    }
    buf.extend(narrow("Platform"));
    buf.extend([5, 7]);
    buf
}

fn front() -> Vec<u8> {
    let mut body = network(B, Some(b"19\0"));
    body.extend([9, 7]);
    [info(), chunk(0, &body)].concat()
}

#[test]
fn all_declared_values_and_consumption_are_retained() {
    let mut wire = front();
    let n = wire.len();
    wire.extend(chunk(1, b"data"));
    let parsed: Preamble = preamble(&wire).unwrap();
    let mut one = Short(&wire, 1);
    assert_eq!(read_preamble(&mut one).unwrap(), parsed);
    assert_eq!(one.0, &wire[n..]);
    let mut seek = Cursor::new(&wire);
    seek.set_position(23);
    assert_eq!(read_preamble_seek(&mut seek).unwrap(), parsed);
    assert_eq!(seek.position(), n as u64);
    assert_eq!(parsed.consumed_bytes(), n);
    let i = parsed.info;
    assert_eq!(
        (i.length_in_ms, i.network_version, i.changelist),
        (65555, 78, 99)
    );
    assert_eq!(i.timestamp as u64, 0xfedcba9801234567);
    assert_eq!(i.friendly_name, "Synthetic");
    assert!(i.compressed && !i.encrypted && !i.is_live && i.encryption_key.is_empty());
    let h = parsed.header;
    assert_eq!(
        (
            h.network_version,
            h.network_checksum,
            h.engine_network_protocol_version,
            h.game_network_protocol_version
        ),
        (19, 0x8081, 32, 67)
    );
    assert_eq!(h.guid, [2, 4, 6, 8]);
    let version = h.replay_version;
    assert_eq!(
        (
            version.major,
            version.minor,
            version.patch,
            version.changelist
        ),
        (13, 11, 2, 10001)
    );
    assert_eq!(version.branch, B);
    assert_eq!(
        (h.ue4_version, h.ue5_version, h.package_version_license),
        (522, 11, 41)
    );
    assert_eq!(
        h.level_names_and_times,
        [("A".into(), 14), ("B".into(), 15)]
    );
    assert_eq!(h.flags, 2);
    assert_eq!(h.game_specific_data, ["Mode"]);
    assert_eq!(
        (
            h.min_record_hz,
            h.max_record_hz,
            h.frame_limit_in_ms,
            h.checkpoint_limit_in_ms
        ),
        (12.0, 24.0, 11.5, 250.25)
    );
    assert_eq!(h.platform, "Platform");
    assert_eq!((h.build_config, h.build_target_type), (5, 7));
    assert_eq!(h.trailing_bytes, 2);
    assert_eq!(h.consumed_bytes + h.trailing_bytes + 8 + info().len(), n);
}

#[test]
fn large_game_string_is_checked_before_later_fields() {
    let body = "a\0\u{2603}".repeat(5000);
    let mut header = vrf_testkit::Header {
        game_data: vec!["first", &body, "last"],
        ..Default::default()
    }
    .payload();
    let start = header
        .windows(5)
        .position(|s| s == &body.as_bytes()[..5])
        .unwrap();
    let check = |payload: &[u8]| {
        let data = [info(), chunk(0, payload)].concat();
        let parsed = preamble(&data);
        assert_eq!(
            read_preamble_seek(&mut Cursor::new(&data)).map_err(structure),
            parsed
        );
        assert_eq!(
            read_preamble(&mut Short(&data, 101)).map_err(structure),
            parsed
        );
        parsed
    };
    assert_eq!(check(&header).unwrap().header.game_specific_data[1], body);
    header[start + body.len()] = b'!';
    assert_eq!(
        check(&header).unwrap().header.game_specific_data[1],
        body + "!"
    );
    header.pop();
    header[start] = 0xff;
    assert!(matches!(
        check(&header),
        Err(Error::FString {
            context: "game specific data entry",
            source: Fault::InvalidString { .. }
        })
    ));
}

#[test]
fn every_preamble_prefix_has_the_same_structural_diagnostic() {
    let bytes = front();
    for end in 0..bytes.len() {
        let prefix = &bytes[..end];
        let expected = preamble(prefix).unwrap_err();
        assert_eq!(
            structure(read_preamble(&mut Short(prefix, 2)).unwrap_err()),
            expected,
            "{end}"
        );
        assert_eq!(
            structure(read_preamble_seek(&mut Cursor::new(prefix)).unwrap_err()),
            expected,
            "{end}"
        );
    }
}

#[test]
fn caller_header_limit_follows_extent_and_kind_and_precedes_payload() {
    let bytes = front();
    let start = info().len() + 8;
    let size = bytes.len() - start;
    let mut reader = Cursor::new(&bytes);
    assert_eq!(
        read_preamble_seek_with_limit(&mut reader, size).unwrap(),
        preamble(&bytes).unwrap()
    );
    assert!(matches!(
        read_preamble_seek_with_limit(&mut reader, size - 1),
        Err(ContainerReadError::Io(e)) if e.kind() == io::ErrorKind::OutOfMemory
    ));
    assert_eq!(reader.position() as usize, start);
    for bytes in [
        bytes[..bytes.len() - 1].to_vec(),
        [info(), chunk(1, &[0])].concat(),
    ] {
        assert_eq!(
            structure(read_preamble_seek_with_limit(&mut Cursor::new(&bytes), 0).unwrap_err()),
            preamble(&bytes).unwrap_err()
        );
    }
}

#[test]
fn invalid_first_chunks_keep_extent_before_kind_precedence() {
    for kind in [0u32, 1, 2, 3, 99, u32::MAX] {
        for n in [u32::MAX, 0, 1, i32::MAX as u32] {
            let bytes = [info(), words(&[kind, n])].concat();
            let expected = preamble(&bytes).unwrap_err();
            assert_eq!(
                structure(read_preamble(&mut bytes.as_slice()).unwrap_err()),
                expected
            );
            assert_eq!(
                structure(read_preamble_seek(&mut Cursor::new(&bytes)).unwrap_err()),
                expected
            );
            match n {
                u32::MAX => assert_eq!(expected, Error::InvalidChunkSize { size: -1 }),
                0 if kind == 1 => assert_eq!(expected, Error::DataBeforeHeader),
                0 if kind > 1 => assert_eq!(
                    expected,
                    Error::ChunkBeforeHeader {
                        chunk_type: ChunkType::from_raw(kind)
                    }
                ),
                _ => assert!(matches!(expected, Error::Truncated { .. })),
            }
        }
    }
}

#[test]
fn exact_legacy_set_and_binary_extension_handling() {
    for version in [
        "11.06", "11.07", "11.08", "11.09", "11.10", "11.11", "12.00", "12.01", "12.02", "12.03",
        "12.04", "12.05",
    ] {
        let branch = format!("++Ares-Core+release-{version}");
        let h = parse_replay_header(&network(&branch, None)).unwrap();
        assert_eq!(h.valorant_header_extension_raw, None);
        assert_eq!(h.ue4_version, 522);
    }
    for branch in [
        "++Ares-Core+release-12.06",
        B,
        "++Ares-Core+release-china-13.11",
        "unmeasured",
    ] {
        for (raw, expected) in [
            (&b""[..], None),
            (b"\0", Some("")),
            (b"19\0", Some("19")),
            (b"1\0\0", None),
            (b"19", None),
            (b"\xff\0", None),
        ] {
            let h = parse_replay_header(&network(branch, Some(raw))).unwrap();
            assert_eq!(h.valorant_header_extension_raw.as_deref(), Some(raw));
            assert_eq!(h.valorant_header_extension.as_deref(), expected);
            assert_eq!(h.ue4_version, 522);
        }
        assert!(parse_replay_header(&network(branch, None)).is_err());
    }
}

#[test]
fn version_tables_apply_different_rules_in_wire_order() {
    let mut bytes = words(&[FILE_MAGIC, 7, 3]);
    bytes.extend(words(&LOCAL));
    bytes.extend(words(&LOCAL));
    assert_eq!(
        parse_replay_info(&bytes),
        Err(Error::DuplicateCustomVersion)
    );
    bytes[28] = 8;
    assert_eq!(
        parse_replay_info(&bytes),
        Err(Error::UnsupportedLocalReplayVersion { actual: 8 })
    );
    assert_eq!(
        parse_replay_info(&words(&[FILE_MAGIC, 7, 0])),
        Err(Error::MissingLocalReplayVersion)
    );
    let mut additional = info();
    additional[8] = 2;
    additional.splice(12..12, words(&[1, 2, 3, 4, 999]));
    let (summary, n) = parse_replay_info(&additional).unwrap();
    assert_eq!(summary.custom_versions[0], ([1, 2, 3, 4], 999));
    assert_eq!(n, additional.len());
    let mut header = network(B, Some(b""));
    header[8] = 2;
    header.splice(12..12, words(&[1, 2, 3, 4, u32::MAX, 1, 2, 3, 4, 0]));
    let h = parse_replay_header(&header).unwrap();
    assert_eq!(h.custom_versions, [([1, 2, 3, 4], -1), ([1, 2, 3, 4], 0)]);
    assert_eq!(
        parse_replay_header(&header[..32]).unwrap_err().to_string(),
        "bit-IO error: unexpected end of archive: needed 320 bit(s) at position 96 of 256"
    );
}

#[test]
fn field_names_version_pins_and_limits_are_exact() {
    assert_eq!(
        parse_replay_info(&words(&[0])),
        Err(Error::FileMagicMismatch { actual: 0 })
    );
    assert_eq!(
        parse_replay_info(&words(&[FILE_MAGIC, 6])),
        Err(Error::UnsupportedFileVersion { actual: 6 })
    );
    assert_eq!(
        parse_replay_header(&words(&[1])),
        Err(Error::NetworkMagicMismatch { actual: 1 })
    );
    assert_eq!(
        parse_replay_header(&words(&[NETWORK_MAGIC, 1])),
        Err(Error::UnexpectedNetworkVersion { actual: 1 })
    );
    assert_eq!(
        parse_replay_header(&words(&[NETWORK_MAGIC, 19, 0, 0, 1])),
        Err(Error::UnexpectedEngineNetProtoVersion { actual: 1 })
    );
    for n in [1025, u32::MAX] {
        let count = n as i32;
        assert_eq!(
            parse_replay_info(&words(&[FILE_MAGIC, 7, n])),
            Err(Error::CountOverflow {
                field: "custom version count",
                count,
                max: 1024
            })
        );
        assert_eq!(
            parse_replay_header(&words(&[NETWORK_MAGIC, 19, n])),
            Err(Error::CountOverflow {
                field: "header custom version count",
                count,
                max: 1024
            })
        );
    }
    let mut bad = info();
    bad[44..48].copy_from_slice(&65537u32.to_le_bytes());
    assert_eq!(
        parse_replay_info(&bad),
        Err(Error::FString {
            context: "friendly name",
            source: Fault::InvalidLength {
                position: 352,
                length: 65537
            },
        })
    );
    let mut bad = info();
    bad[48..50].copy_from_slice(&0xdc00u16.to_le_bytes());
    assert_eq!(
        parse_replay_info(&bad),
        Err(Error::FString {
            context: "friendly name",
            source: Fault::InvalidString { position: 352 },
        })
    );
    let mut bytes = info();
    let n = bytes.len();
    bytes[n - 8] = 1;
    assert_eq!(parse_replay_info(&bytes), Err(Error::EncryptedWithoutKey));
    bytes[n - 24] = 1;
    assert!(parse_replay_info(&bytes).unwrap().0.encrypted);
    bytes[n - 4..].copy_from_slice(&4097u32.to_le_bytes());
    assert_eq!(
        parse_replay_info(&bytes),
        Err(Error::CountOverflow {
            field: "encryption key",
            count: 4097,
            max: 4096,
        })
    );
    bytes[n - 4..].copy_from_slice(&4u32.to_le_bytes());
    bytes.extend([9, 7]);
    assert!(matches!(parse_replay_info(&bytes), Err(Error::BitIo(_))));
}

#[test]
fn largest_info_prefix_preserves_header_and_stops_before_next_chunk() {
    let mut bytes = words(&[FILE_MAGIC, 7, 1024]);
    for i in 1..1024 {
        bytes.extend(words(&[i, 1, 1, 1, 2]));
    }
    bytes.extend(words(&LOCAL));
    bytes.extend(words(&[1, 2, 3]));
    bytes.extend(narrow(&"x".repeat(65535)));
    bytes.extend(words(&[0, 1, 2, 0, 1, 4096]));
    bytes.extend([7; 4096]);
    let mut header = network(B, Some(b""));
    header.resize(256 * 1024, 42);
    bytes.extend(chunk(0, &header));
    let expected = preamble(&bytes).unwrap();
    assert_eq!(expected.info.custom_versions.len(), 1024);
    assert_eq!(expected.info.friendly_name.len(), 65535);
    assert_eq!(expected.info.encryption_key.len(), 4096);
    bytes.extend(b"next");
    let mut source = bytes.as_slice();
    assert_eq!(read_preamble(&mut source).unwrap(), expected);
    assert_eq!(source, b"next");
}

struct Length(Cursor<Vec<u8>>);

impl Read for Length {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        self.0.read(dst)
    }
}

impl Seek for Length {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        if from == SeekFrom::End(0) {
            Ok(u64::MAX)
        } else {
            self.0.seek(from)
        }
    }
}

#[test]
fn claimed_stream_sizes_do_not_trigger_unbounded_header_allocations() {
    for size in [MAX_HEADER_CHUNK_BYTES, MAX_HEADER_CHUNK_BYTES + 1] {
        let prefix = [info(), words(&[0, size as u32])].concat();
        let mut reader = Length(Cursor::new(prefix));
        let error = structure(read_preamble_seek(&mut reader).unwrap_err());
        if size > MAX_HEADER_CHUNK_BYTES {
            assert_eq!(
                error,
                Error::CountOverflow {
                    field: "header chunk bytes",
                    count: size as i32,
                    max: MAX_HEADER_CHUNK_BYTES as i32
                }
            );
        } else {
            assert_eq!(
                error,
                Error::Truncated {
                    context: "header chunk payload",
                    needed: size,
                    available: 0
                }
            );
        }
    }
    let error = read_preamble(&mut io::repeat(0).take(0).chain(Broken)).unwrap_err();
    assert!(matches!(error,ContainerReadError::Io(e) if e.kind()==io::ErrorKind::PermissionDenied));
}

struct Broken;
impl Read for Broken {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        Err(io::ErrorKind::PermissionDenied.into())
    }
}
