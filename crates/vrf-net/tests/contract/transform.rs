#![forbid(unsafe_code)]

mod china_1310;

use vrf_base::{Cursor, Fault};
use vrf_data::{BUILDS, BuildId};
use vrf_net::{ReplicationReader, Transform, UnsupportedBranch, seed_for};
use vrf_testkit::{BitBuf, BitWrite, Build, pack};

#[test]
fn exact_builds_have_distinct_profiles_and_diagnostics() {
    assert_eq!(Build::ALL.len(), 29);
    assert_eq!(Transform::BRANCHES.len(), 35);
    assert_eq!(&Transform::BRANCHES[..29], BUILDS);
    for (build, id) in Build::ALL.iter().zip(BuildId::ALL) {
        let transform = Transform::require(build.branch()).unwrap();
        assert_eq!(transform.build(), id);
        assert_eq!(BuildId::known_branch(build.branch()), Some(build.branch()));
        assert_eq!(Transform::from_build(id).branch(), id.branch());
    }
    for unknown in [
        "13.11",
        "++Ares-Core+release-13.07",
        "++Ares-Core+release-China-13.11",
    ] {
        let error = Transform::require(unknown).unwrap_err();
        assert_eq!(error.branch, unknown);
        assert_eq!(
            error.to_string(),
            format!(
                "no payload transform is registered for replay branch '{unknown}'; known branches: {}",
                Transform::BRANCHES.join(", ")
            )
        );
        let Err(Fault::UnsupportedBranch(cause)) = ReplicationReader::new(unknown) else {
            panic!("unknown branches must fail before reading packets");
        };
        assert_eq!(
            cause.to_string(),
            format!("unsupported replay branch: {error}")
        );
        assert_eq!(
            cause
                .source()
                .and_then(|e| e.downcast_ref::<UnsupportedBranch>()),
            Some(&error)
        );
    }
}

#[test]
fn every_staging_boundary_round_trips_at_every_input_alignment() {
    let mut x = 0x1372_c489u32;
    let mut next = || {
        x = x.wrapping_mul(1664525).wrapping_add(1013904223);
        x
    };
    for &build in Build::ALL {
        let transform = Transform::require(build.branch()).unwrap();
        for bits in (0..=135).chain([191, 192, 193, 287, 288, 289, 1023, 16383]) {
            let actor = next();
            let plain: BitBuf = (0..bits).map(|_| next() >> 31 != 0).collect();
            let expected = pack(&plain);
            let encoded = build.encode(actor, &plain);
            for align in 0..8 {
                let mut wire = vec![true; align];
                wire.extend_bits(&encoded).bit(true);
                let bytes = pack(&wire);
                let mut cursor = Cursor::new(&bytes);
                cursor.skip_bits(align as u64).unwrap();
                let mut dirty = vec![0xff; expected.len() + 2];
                transform
                    .decode_from(&mut cursor, bits, seed_for(bits, actor), &mut dirty)
                    .unwrap();
                assert_eq!(
                    &dirty[..expected.len()],
                    expected,
                    "{build:?} {bits} {align}"
                );
                assert_eq!(&dirty[expected.len()..], &[255, 255]);
                assert_eq!(cursor.bit_pos(), (bits + align) as u64);
                assert!(cursor.read_bit().unwrap());
            }
        }
    }
}

#[test]
fn in_place_preserves_padding_and_unused_bytes() {
    for &build in Build::ALL {
        let profile = Transform::require(build.branch()).unwrap();
        for bits in (0..=97).chain([129, 65535, 262_143]) {
            let mut clear = vec![0xd9; Transform::output_byte_count(bits) + 2];
            let guid = u32::MAX;
            build.scramble(guid, &mut clear, bits);
            profile.apply(&mut clear, bits, guid ^ bits as u32).unwrap();
            assert!(clear.iter().all(|&b| b == 0xd9));
        }
    }
}

#[test]
fn failed_decode_is_transactional_on_both_sides() {
    let transform = Transform::require(Build::V1311.branch()).unwrap();
    let mut bytes = [0x66; 9];
    let mut input = Cursor::new(&[0xfa; 9]);
    input.skip_bits(7).unwrap();
    for (bits, cap) in [(66, 9), (65, 8), (usize::MAX, 9)] {
        assert!(
            transform
                .decode_from(&mut input, bits, 0, &mut bytes[..cap])
                .is_err()
        );
        assert_eq!(input.bit_pos(), 7);
        assert_eq!(bytes, [0x66; 9]);
    }
    assert_eq!(
        transform.apply(&mut bytes, 73, 0),
        Err(Fault::InvalidBitLength {
            requested: 73,
            available: 72
        })
    );
    assert_eq!(bytes, [0x66; 9]);
}

// BakaFT/vrfkit china-release-support, vrf-transform/tests/data/golden_vectors.rs.
// One input, actor 2, and eleven boundaries per independent regional profile.
#[test]
fn china_golden_vectors_select_the_wire_profile_and_base_catalog() {
    const BITS: [usize; 11] = [0, 1, 7, 8, 31, 32, 63, 64, 65, 287, 288];
    let profiles = [
        (
            "++Ares-Core+release-china-13.02",
            Build::V1302,
            [
                "",
                "01",
                "23",
                "ce",
                "9fadf641",
                "006cfe2b",
                "782cbc6bce29b569",
                "549cf8a13c3ce772",
                "55ca63cd62e6793c01",
                "c79e0227d3957190eb464ee55d916e857b1e192ca4fbeb732ea33c53fff8a434ecec1038",
                "f3e6793c34ca634d083bd072cdefdddd83a7abb6118420d3829cdf62906e7e26c65d34ab",
            ],
        ),
        (
            "++Ares-Core+release-china-13.04",
            Build::V1304,
            [
                "",
                "01",
                "1b",
                "ab",
                "7091865d",
                "05fbfbfd",
                "f7f2fbfd2f26d141",
                "4b8505b6fcfd79f6",
                "4b8505a2fdfd79f601",
                "488505dafdfd79f6118e864f010076635fdb2c7acd00b039754d5c910323c0c611e6385a",
                "58850536fcfd79f618b2a32c010076633496e5d1cc00b0391bf170200323c0c6f3a4dcb7",
            ],
        ),
        (
            "++Ares-Core+release-china-13.05",
            Build::V1305,
            [
                "",
                "01",
                "73",
                "c3",
                "1f90d94c",
                "9b0038cf",
                "8d9be72fcfce3d7a",
                "5d0ff4f7fb0d3c54",
                "57a8fc9ee7eff75b00",
                "647ba040df6fbba196f6cea45e5f5d00fe8ff0c24b0c455ba6b348bc020e58a9591c9737",
                "8a6fa8fc1e28f0f781f08ab7b8de3a0b2dcf5bcd421151d902e1832b552a507992514083",
            ],
        ),
        (
            "++Ares-Core+release-china-13.08",
            Build::V1308,
            [
                "",
                "01",
                "0f",
                "ff",
                "f9c52b0f",
                "ea97ad47",
                "0ee89947ca079879",
                "030838b99d9ae4c2",
                "030838dc9d9ae4c201",
                "d40838c66d9ae4c25d55937a5959809cc2e63125e8ca24adc9af474f907840a35811bc63",
                "f80838f69d9ae4c253559fe55559809c0a87d0bca1ca24addb3c73cd8e7840a32870b0c4",
            ],
        ),
        (
            "++Ares-Core+release-china-13.09",
            Build::V1309,
            [
                "",
                "01",
                "05",
                "c0",
                "26d4642e",
                "fa3640b1",
                "217b73e24e26e006",
                "85a48f8149cff4e9",
                "85a48fb549cf09e901",
                "b7a48f95d2dc24e989a5237acbafbeb8db03158a949b2e41a255554b5248724b9da91612",
                "b7a48f14d2bbf4e9c7d7f6c62731b7278d4d827420eefbc0dd31d6a35b8bebf9ed6d67f3",
            ],
        ),
    ];
    for (branch, base, outputs) in profiles {
        let transform = regional_profile(branch, base);
        for (bits, expected) in BITS.into_iter().zip(outputs) {
            check_vector(transform, bits, seed_for(bits, 2), expected);
        }
    }
}

fn regional_profile(branch: &str, base: Build) -> Transform {
    let transform = Transform::require(branch).unwrap();
    let build = BuildId::for_branch(base.branch()).unwrap();
    assert_eq!(BuildId::for_branch(branch), Some(build));
    assert_eq!(transform.build(), build);
    assert_eq!(transform.branch(), branch);
    assert_eq!(BuildId::known_branch(branch), Some(branch));
    assert_ne!(transform, Transform::from_build(build));
    assert!(ReplicationReader::from_branch(branch).is_ok());
    transform
}

fn check_vector(transform: Transform, bits: usize, seed: u32, expected: &str) {
    const HEX: &str = "bfdf6f9ea1f27ba00000c66eafaf2e0000339c0dd34b0c45c48063038003562a43c0c949";
    let payload: [u8; HEX.len() / 2] =
        std::array::from_fn(|i| u8::from_str_radix(&HEX[2 * i..2 * i + 2], 16).unwrap());
    let mut input = Cursor::new(&payload);
    let mut output = [0xa5; HEX.len() / 2 + 3];
    let len = Transform::output_byte_count(bits);
    transform
        .decode_from(&mut input, bits, seed, &mut output)
        .unwrap();
    assert_eq!(input.bit_pos(), bits as u64);
    assert!(output[len..].iter().all(|&v| v == 0xa5));
    assert_eq!(
        vrf_base::json::hex_digits(&output[..len]).collect::<String>(),
        expected,
        "{} at {bits} bits with seed {seed}",
        transform.branch()
    );

    let mut bounded = Cursor::with_bit_len(&payload, bits as u64).unwrap();
    let remaining = bounded.remaining() as usize;
    let mut exact = [0xa5; HEX.len() / 2 + 3];
    transform
        .decode_from(&mut bounded, remaining, seed, &mut exact[..len + 3])
        .unwrap();
    assert!(bounded.at_end());
    assert_eq!(exact, output);

    let mut packed = payload;
    transform.apply(&mut packed, bits, seed).unwrap();
    if bits % 8 != 0 {
        let padding = u8::MAX << (bits % 8);
        assert_eq!(packed[len - 1] & padding, payload[len - 1] & padding);
        packed[len - 1] &= !padding;
    }
    assert_eq!(packed[..len], output[..len]);
    assert_eq!(packed[len..], payload[len..]);
}

#[test]
fn regional_catalog_sharing_is_exact() {
    for branch in [
        "++Ares-Core+release-china-13.06",
        "++Ares-Core+release-china-13.12",
        "++ares-core+release-china-13.10",
        "++Ares-Core+release-China-13.09",
        "++Ares-Core+release-china-13.09 ",
        "++Ares-Core+release-china-13.09.0",
        "china-13.05",
    ] {
        assert_eq!(BuildId::for_branch(branch), None);
        assert_eq!(BuildId::known_branch(branch), None);
        assert!(Transform::from_branch(branch).is_none());
        assert!(ReplicationReader::from_branch(branch).is_err());
    }
}

#[test]
fn reader_constructors_keep_the_regional_profile() {
    use super::support::{Trace, Value, actor};
    use vrf_records::Registry;
    use vrf_testkit::unpack;

    let branch = "++Ares-Core+release-china-13.04";
    let mut block = vec![true, true];
    block.sized(&unpack(&0x7094_5500u32.to_le_bytes()));
    let packet = actor(5).open(None, &block).packet();
    for mut reader in [
        ReplicationReader::new(branch).unwrap(),
        ReplicationReader::from_branch(branch).unwrap(),
    ] {
        let mut trace = Trace::default();
        reader
            .process_packet(&packet, 0, &mut Registry::new(), &mut trace)
            .unwrap();
        assert_eq!(
            trace.fields,
            [Value {
                handle: 1,
                bits: 7,
                bytes: vec![0x55]
            }]
        );
    }
}
