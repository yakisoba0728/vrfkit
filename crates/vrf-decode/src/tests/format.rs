use core::fmt;

use crate::format::{WriteNumbers, push_u32};
use crate::types::{FQuat, FRepMovement, FRotator, FTransform, FVector, Geometry, VectorJson};

struct Float64(f64);
impl fmt::Display for Float64 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_f64(self.0)
    }
}

struct Float32(f32);
impl fmt::Display for Float32 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_f32(self.0)
    }
}

struct Uint32(u32);
impl fmt::Display for Uint32 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_u32(self.0)
    }
}

#[test]
fn f64_writers_match_display() {
    for value in [
        0.0,
        -0.0,
        1.0,
        -1.0,
        42.0,
        -1509722752.0,
        9_007_199_254_740_991.0,
        9_007_199_254_740_992.0,
        -9_007_199_254_740_992.0,
        9_007_199_254_740_994.0,
        -9_007_199_254_740_994.0,
        0.1,
        -2.5,
        f64::MAX,
        f64::MIN_POSITIVE,
        f64::from_bits(1),
        f64::from_bits(0x000f_ffff_ffff_ffff),
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
    ] {
        let want = format!("{value}");
        let mut pushed = String::new();
        pushed.write_f64(value).unwrap();
        assert_eq!(pushed, want, "String f64({value:?})");
        assert_eq!(
            format!("{}", Float64(value)),
            want,
            "Display f64({value:?})"
        );
    }
}

#[test]
fn f32_writers_match_display() {
    for value in [
        0.0f32,
        -0.0,
        1.0,
        -1.0,
        90.0,
        -270.0,
        16_777_215.0,
        16_777_216.0,
        -16_777_216.0,
        16_777_218.0,
        -16_777_218.0,
        0.1,
        -2.5,
        f32::MAX,
        f32::MIN_POSITIVE,
        f32::from_bits(1),
        f32::from_bits(0x007f_ffff),
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NAN,
    ] {
        let want = format!("{value}");
        let mut pushed = String::new();
        pushed.write_f32(value).unwrap();
        assert_eq!(pushed, want, "String f32({value:?})");
        assert_eq!(
            format!("{}", Float32(value)),
            want,
            "Display f32({value:?})"
        );
    }
}

#[test]
fn u32_writers_match_display() {
    for value in [0u32, 1, 9, 10, 99, 100, 4294967295] {
        let want = format!("{value}");
        let mut pushed = String::new();
        push_u32(&mut pushed, value);
        assert_eq!(pushed, want, "push_u32({value})");
        assert_eq!(format!("{}", Uint32(value)), want, "Display u32({value})");
    }
}

#[test]
fn vector_display_keeps_negative_zero() {
    let v = FVector {
        x: -0.0,
        y: 0.0,
        z: 1.0,
    };
    assert_eq!(format!("{v}"), "(-0,0,1)");
    // The non-integral component uses the caller's formatter flags.
    let v = FVector { y: 1.25, ..v };
    assert_eq!(format!("{v:+.3}"), "(-0,+1.250,1)");
}

#[test]
fn direct_writers_match_display() {
    let vectors = [
        FVector {
            x: 0.0,
            y: -0.0,
            z: 1.5,
        },
        FVector {
            x: 1.0,
            y: 2.0,
            z: 3.0,
        },
        FVector {
            x: 0.1,
            y: -2.5,
            z: 1e20,
        },
    ];
    for vector in vectors {
        let mut out = String::new();
        vector.write_to(&mut out).unwrap();
        assert_eq!(out, format!("{vector}"));
        out.clear();
        VectorJson(&vector).write_to(&mut out).unwrap();
        assert_eq!(out, format!("{}", VectorJson(&vector)));
    }
    let rotation = FRotator {
        pitch: 0.0,
        yaw: -270.0,
        roll: 0.1,
    };
    let mut out = String::new();
    rotation.write_to(&mut out).unwrap();
    assert_eq!(out, format!("{rotation}"));
    let quat = FQuat {
        x: 0.0,
        y: 1.0,
        z: -0.5,
        w: 2.0,
    };
    out.clear();
    quat.write_to(&mut out).unwrap();
    assert_eq!(out, format!("{quat}"));
    let transform = FTransform {
        rotation: quat,
        translation: vectors[0],
        scale: vectors[1],
    };
    out.clear();
    transform.write_to(&mut out).unwrap();
    assert_eq!(out, format!("{transform}"));
    assert_eq!(
        format!("{transform:+.2}"),
        "xform(quat(0,1,-0.50,2);(0,-0,+1.50);(1,2,3))"
    );
    let movement = FRepMovement {
        location: vectors[0],
        rotation,
        linear_velocity: vectors[1],
        angular_velocity: Some(vectors[2]),
        simulated_physics_sleep: true,
        rep_physics: false,
        server_frame: Some(4294967295),
        server_physics_handle: None,
    };
    out.clear();
    movement.write_to(&mut out).unwrap();
    assert_eq!(out, format!("{movement}"));
}
