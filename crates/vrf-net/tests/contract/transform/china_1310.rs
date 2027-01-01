#![forbid(unsafe_code)]

use super::{check_vector, regional_profile};
use vrf_base::{Cursor, Fault};
use vrf_net::Transform;
use vrf_testkit::Build;

const BRANCH: &str = "++Ares-Core+release-china-13.10";

// Synthetic vectors from ValorantSeededTransformChina13_10Tests.cs (MIT).
#[test]
fn matches_reference_with_explicit_seeds() {
    // The reference registry omits global 13.10. Here it remains a distinct
    // supported profile and supplies only the regional catalog column.
    let transform = regional_profile(BRANCH, Build::V1310);
    let global = Transform::require(Build::V1310.branch()).unwrap();
    assert_eq!(transform.build(), global.build());
    assert_ne!(transform, global);
    for (bits, seed, expected) in [
        (0, 2, ""),
        (1, 3, "01"),
        (7, 5, "5d"),
        (8, 10, "f9"),
        (9, 11, "1a01"),
        (31, 29, "301f3417"),
        (32, 34, "6f3ef7be"),
        (33, 35, "e3f653db00"),
        (63, 61, "b37d0f6ac61a7c69"),
        (64, 66, "d75bfdc1f6bece3c"),
        (65, 67, "746ff7a7dbbb11f301"),
        (95, 93, "4b30c0577f3fd0bd8c8c2731"),
        (96, 98, "e18ffecaf83742b6ee1f7e5f"),
        (127, 125, concat!("9412425bbd5f73fe", "a9d66fb764c65023")),
        (128, 130, concat!("eba3bf02fe9d9c6d", "dc3381afaadc8ea7")),
        (135, 133, "c07eef0f9b5fb764a86ae785b4b44ea165"),
        (
            287,
            285,
            "3330c0577f6fd0bd66ac7ffcf2dd07ffada01c9eda6e12cd0756faccf23b3b127eb85a7d",
        ),
        (
            288,
            290,
            "c98ffecaf86742b62d25e925e1c3fd605383de8da1b4ea7a4ac41f96a80683f2b012b31e",
        ),
        (
            287,
            0,
            "6f05077cfbf7f3dcdcd9f715378ed0204caa3cd806f987822e81b1bcce238e3ce53d6a41",
        ),
        (
            287,
            0x8000_0000,
            "3f2a2ba4dffbe9e6dcd9f715378ed020287afe5978ae580be34eb209f70c227ba8661434",
        ),
        (
            287,
            u32::MAX,
            "ff28afd07e1f649b276da279921cb2d03535a350479e7466bfff3ce02e629b1025f4b003",
        ),
        (
            287,
            0x1234_5678,
            "50e5a8dd89d8bf6846ef014d82eb5013885885955db725a78910b26bf7576e26f0c8be78",
        ),
    ] {
        check_vector(transform, bits, seed, expected);
    }
}

#[test]
fn invalid_windows_preserve_both_sides() {
    let transform = Transform::require(BRANCH).unwrap();
    // The API uses usize. Exercise its maximum instead of a negative count.
    for (bits, size, fault) in [
        (
            usize::MAX,
            1,
            Fault::InvalidBitLength {
                requested: usize::MAX as u64,
                available: 8,
            },
        ),
        (
            65,
            8,
            Fault::InvalidBitLength {
                requested: 65,
                available: 64,
            },
        ),
        (
            65,
            9,
            Fault::Eof {
                position: 0,
                length: 64,
                requested: 65,
            },
        ),
    ] {
        let mut input = Cursor::new(&[0; 8]);
        let mut output = [0xa5; 9];
        assert_eq!(
            transform.decode_from(&mut input, bits, 0, &mut output[..size]),
            Err(fault)
        );
        assert_eq!(input.bit_pos(), 0);
        assert_eq!(output, [0xa5; 9]);
    }
}

// Independent one-word encoder. Permute individual bit indices so this does
// not use the decoder's reversal, pair swap or rotation-count helpers.
fn encode_word(value: u64, width: u32, seed: u32) -> u64 {
    let mask = u64::MAX >> (64 - width);
    let key = |stage| match width {
        64 => seed.rotate_right(stage),
        32 => seed.rotate_left(stage),
        _ => seed.wrapping_mul(11u32.pow(stage)),
    };
    let permute = |word: u64, flip: u32| {
        (0..width).fold(0u64, |out, i| out | (((word >> i) & 1) << (i ^ flip)))
    };
    // The 64-bit permutation leaves bit 4 of each position unchanged.
    let reverse = if width == 64 { 47 } else { width - 1 };
    let word = permute(value.wrapping_add(u64::from(key(3))), reverse);
    let word = permute(word.wrapping_add(u64::from(key(5))), 1);
    let shift = 1 + key(7) % (width - 1);
    ((word << shift) | (word >> (width - shift))) & mask
}

#[test]
fn each_width_round_trips_for_low_and_high_seeds() {
    let transform = Transform::require(BRANCH).unwrap();
    for seed in [0, 1, 0x1234_5678, 0x8000_0000, u32::MAX] {
        for width in [8, 32, 64] {
            let len = width as usize / 8;
            for byte in 0..=u8::MAX {
                let plain = std::array::from_fn(|i| byte.wrapping_add(i as u8 * 31));
                let word = encode_word(u64::from_le_bytes(plain), width, seed);
                let mut encoded = word.to_le_bytes();
                transform.apply(&mut encoded, width as usize, seed).unwrap();
                assert_eq!(encoded[..len], plain[..len]);
            }
        }
    }
}
