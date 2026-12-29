#![forbid(unsafe_code)]

use vrf_base::{Cursor, Fault};
use vrf_data::{BUILDS, BuildId};
use vrf_net::{ReplicationReader, Transform, UnsupportedBranch, seed_for};
use vrf_testkit::{BitBuf, BitWrite, Build, pack};

#[test]
fn exact_builds_have_distinct_profiles_and_diagnostics() {
    assert_eq!(Build::ALL.len(), 29);
    for (build, id) in Build::ALL.iter().zip(BuildId::ALL) {
        let transform = Transform::require(build.branch()).unwrap();
        assert_eq!(transform.build(), id);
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
                BUILDS.join(", ")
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
