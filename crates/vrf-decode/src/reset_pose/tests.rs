use super::*;
use vrf_testkit::{BitWrite, BitWriter};

type Window = (Vec<u8>, u32);

const BUILD: &str = "++Ares-Core+release-13.05";

fn character(value: u32) -> Window {
    let mut writer = BitWriter::new();
    writer.int_packed(value);
    let (raw, bits) = writer.finish();
    (raw, bits)
}

fn raw_character(raw: &[u8]) -> Window {
    (raw.to_vec(), (raw.len() * 8) as u32)
}

fn vector(values: [f64; 3]) -> Window {
    let mut raw = Vec::with_capacity(24);
    for value in values {
        raw.extend_from_slice(&value.to_le_bytes());
    }
    (raw, 192)
}

fn windows(
    character: Window,
    rotation: [f64; 3],
    translation: [f64; 3],
    scale: [f64; 3],
) -> [Window; 4] {
    [
        character,
        vector(rotation),
        vector(translation),
        vector(scale),
    ]
}

fn valid() -> [Window; 4] {
    windows(
        character(300),
        [0.0, 0.0, -0.5],
        [-10.0, 1.875, 4.0],
        [1.0, 1.0, 1.0],
    )
}

fn run(build: &str, w: &[Window; 4]) -> Result<ResetPose, Error> {
    decode(
        build,
        [
            (w[0].0.as_slice(), w[0].1),
            (w[1].0.as_slice(), w[1].1),
            (w[2].0.as_slice(), w[2].1),
            (w[3].0.as_slice(), w[3].1),
        ],
    )
}

fn run_with(
    rotation: [f64; 3],
    translation: [f64; 3],
    scale: [f64; 3],
) -> Result<ResetPose, Error> {
    run(
        BUILD,
        &windows(character(300), rotation, translation, scale),
    )
}

#[test]
fn decodes_every_measured_build_and_preserves_fields() {
    let builds = [
        "++Ares-Core+release-11.06",
        "++Ares-Core+release-11.07",
        "++Ares-Core+release-11.08",
        "++Ares-Core+release-11.09",
        "++Ares-Core+release-11.10",
        "++Ares-Core+release-11.11",
        "++Ares-Core+release-12.00",
        "++Ares-Core+release-12.01",
        "++Ares-Core+release-12.02",
        "++Ares-Core+release-12.03",
        "++Ares-Core+release-12.04",
        "++Ares-Core+release-12.05",
        "++Ares-Core+release-12.06",
        "++Ares-Core+release-12.07",
        "++Ares-Core+release-12.08",
        "++Ares-Core+release-12.09",
        "++Ares-Core+release-12.10",
        "++Ares-Core+release-12.11",
        "++Ares-Core+release-13.00",
        "++Ares-Core+release-13.01",
        "++Ares-Core+release-13.02",
        "++Ares-Core+release-13.04",
        "++Ares-Core+release-13.05",
        "++Ares-Core+release-13.06",
        "++Ares-Core+release-13.08",
        "++Ares-Core+release-13.09",
        "++Ares-Core+release-13.10",
        "++Ares-Core+release-13.11",
        "++Ares-Core+release-china-13.11",
    ];
    assert_eq!(builds.len(), 29);
    let w = valid();
    for (i, build) in builds.into_iter().enumerate() {
        assert_eq!(
            Layout::for_branch(build).unwrap().function_handle(),
            if i < 4 { 31 } else { 33 }
        );
        let pose = run(build, &w).unwrap();
        assert_eq!(pose.character_net_guid, 300);
        assert_eq!(pose.rotation_xyz, [0.0, 0.0, -0.5]);
        assert_eq!(pose.translation, [-10.0, 1.875, 4.0]);
        assert_eq!(pose.scale, [1.0, 1.0, 1.0]);
        assert!((pose.yaw_degrees - 300.0).abs() < 1e-12);
    }
}

#[test]
fn rejects_unmeasured_and_near_miss_builds() {
    let w = valid();
    for build in [
        "",
        "++Ares-Core+release-",
        "release-13.05",
        "++Ares-Core+release-13.03",
        "++Ares-Core+release-13.07",
        "++Ares-Core+release-13.12",
        "++Ares-Core+release-14.00",
        "++Ares-Core+release-China-13.11",
        "++Ares-Core+release-13.05 ",
        " ++Ares-Core+release-13.05",
        "++Ares-Core+release-13.05\0",
    ] {
        assert_eq!(run(build, &w), Err(Error::Scope), "{build:?}");
    }
}

#[test]
fn character_accepts_only_canonical_even_nonzero_references() {
    let rotation = [0.0, 0.0, 0.0];
    let translation = [0.0; 3];
    let scale = [1.0; 3];

    for value in 0..=127u32 {
        let w = windows(character(value), rotation, translation, scale);
        let result = run(BUILD, &w);
        if value == 0 || value & 1 != 0 {
            assert_eq!(result, Err(Error::Value), "value {value}");
        } else {
            assert_eq!(result.unwrap().character_net_guid, value);
        }
    }

    for value in [128, 130, 16382, 16384, 16386, 2097150] {
        let w = windows(character(value), rotation, translation, scale);
        let bits = w[0].1;
        assert!(matches!(bits, 16 | 24), "value {value} bits {bits}");
        assert_eq!(run(BUILD, &w).unwrap().character_net_guid, value);
    }

    for value in [1, 3, 127, 129, 16383, 16385, 2097151] {
        let w = windows(character(value), rotation, translation, scale);
        assert_eq!(run(BUILD, &w), Err(Error::Value), "value {value}");
    }
}

#[test]
fn character_rejects_noncanonical_widths_lengths_and_trailing_bits() {
    let rotation = [0.0, 0.0, 0.0];
    let translation = [0.0; 3];
    let scale = [1.0; 3];
    let check = |ch: Window| run(BUILD, &windows(ch, rotation, translation, scale));

    for (raw, bits) in [
        (vec![], 0),
        (vec![0], 7),
        (vec![0], 9),
        (vec![0, 0], 15),
        (vec![0, 0], 17),
        (vec![0, 0, 0], 23),
        (vec![0, 0, 0], 25),
        (vec![0, 0, 0, 0], 32),
        (vec![4, 0], 8),
        (vec![4], 16),
        (vec![4, 0], 24),
        (vec![4, 0, 0, 0], 24),
    ] {
        assert_eq!(check((raw, bits)), Err(Error::Window), "bits {bits}");
    }

    for raw in [
        vec![0x04, 0x00],
        vec![0x01, 0x00],
        vec![0x01, 0x03, 0x00],
        vec![0x01, 0x00, 0x00],
        vec![0x00, 0x00, 0x00],
    ] {
        let bits = (raw.len() * 8) as u32;
        assert!(
            check((raw.clone(), bits)).is_err(),
            "raw {raw:02x?} bits {bits}"
        );
    }

    for raw in [vec![0xFE], vec![0x00], vec![0x02], vec![0x06]] {
        assert_eq!(check(raw_character(&raw)), Err(Error::Value));
    }
    for raw in [vec![0x01, 0x00], vec![0x03, 0x00], vec![0x03, 0x00, 0x00]] {
        assert!(check(raw_character(&raw)).is_err());
    }
}

#[test]
fn triples_require_exact_192_bits_and_24_bytes() {
    let base = valid();
    for index in 1..=3 {
        for (raw_len, bits) in [
            (0, 0),
            (23, 184),
            (23, 191),
            (23, 192),
            (24, 191),
            (24, 193),
            (25, 192),
            (25, 200),
        ] {
            let mut w = base.clone();
            w[index] = (vec![0; raw_len], bits);
            assert_eq!(
                run(BUILD, &w),
                Err(Error::Window),
                "index {index} len {raw_len} bits {bits}"
            );
        }
    }
}

#[test]
fn triples_reject_every_nonfinite_component() {
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        for index in 0..3 {
            let mut rotation = [0.0, 0.0, 0.5];
            rotation[index] = bad;
            assert_eq!(
                run_with(rotation, [0.0; 3], [1.0; 3]),
                Err(Error::Value),
                "rotation {index}"
            );

            let mut translation = [0.0; 3];
            translation[index] = bad;
            assert_eq!(
                run_with([0.0; 3], translation, [1.0; 3]),
                Err(Error::Value),
                "translation {index}"
            );

            let mut scale = [1.0; 3];
            scale[index] = bad;
            assert_eq!(
                run_with([0.0; 3], [0.0; 3], scale),
                Err(Error::Value),
                "scale {index}"
            );
        }
    }
}

#[test]
fn rotation_is_yaw_only_and_scale_is_exactly_unit() {
    for rotation in [
        [1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [1e-300, 0.0, 0.0],
        [0.0, -1e-300, 0.0],
        [0.0, 0.0, 1.0000000000000002],
        [0.0, 0.0, -1.0000000000000002],
    ] {
        assert_eq!(
            run_with(rotation, [0.0; 3], [1.0; 3]),
            Err(Error::Value),
            "{rotation:?}"
        );
    }
    assert_eq!(
        run_with([0.0, 0.0, 1.0], [0.0; 3], [1.0; 3])
            .unwrap()
            .yaw_degrees,
        180.0
    );
    assert_eq!(
        run_with([0.0, 0.0, -1.0], [0.0; 3], [1.0; 3])
            .unwrap()
            .yaw_degrees,
        180.0
    );

    for index in 0..3 {
        for bad in [
            0.0,
            -0.0,
            -1.0,
            0.9999999999999999,
            1.0000000000000002,
            1e300,
        ] {
            let mut scale = [1.0; 3];
            scale[index] = bad;
            assert_eq!(
                run_with([0.0; 3], [0.0; 3], scale),
                Err(Error::Value),
                "scale {index} = {bad:?}"
            );
        }
    }

    for translation in [
        [0.0, 0.0, 0.0],
        [-0.0, -0.0, -0.0],
        [1e300, -1e300, 1e-300],
        [-10.0, 1.875, 4.0],
    ] {
        let pose = run_with([0.0, 0.0, 0.0], translation, [1.0; 3]).unwrap();
        assert_eq!(pose.translation, translation);
    }
}

#[test]
fn flipping_any_scale_bit_is_rejected() {
    let base = valid();
    for bit in 0..192 {
        let mut w = base.clone();
        w[3].0[bit / 8] ^= 1 << (bit % 8);
        assert_eq!(run(BUILD, &w), Err(Error::Value), "bit {bit}");
    }
}

#[test]
fn yaw_is_normalized_to_the_half_open_degree_range() {
    for z in [
        -1.0, -0.75, -0.5, -1e-12, -1e-15, -1e-16, -1e-17, -1e-20, -1e-300, -0.0, 0.0, 1e-300,
        1e-12, 0.5, 0.75, 1.0,
    ] {
        let pose = run_with([0.0, 0.0, z], [0.0; 3], [1.0; 3]).unwrap();
        assert!(
            (0.0..360.0).contains(&pose.yaw_degrees),
            "z {z:?} yaw {:?}",
            pose.yaw_degrees
        );
    }

    let zero = run_with([0.0, 0.0, -0.0], [0.0; 3], [1.0; 3]).unwrap();
    assert_eq!(zero.yaw_degrees.to_bits(), 0.0f64.to_bits());
    let tiny = run_with([0.0, 0.0, -1e-20], [0.0; 3], [1.0; 3]).unwrap();
    assert_eq!(tiny.yaw_degrees.to_bits(), 0.0f64.to_bits());

    let positive = run_with([0.0, 0.0, 0.5], [0.0; 3], [1.0; 3]).unwrap();
    assert!((positive.yaw_degrees - 60.0).abs() < 1e-12);
    let negative = run_with([0.0, 0.0, -0.5], [0.0; 3], [1.0; 3]).unwrap();
    assert!((negative.yaw_degrees - 300.0).abs() < 1e-12);
}
