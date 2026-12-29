#![forbid(unsafe_code)]

use super::*;
use vrf_testkit::{add_i32, add_int_packed};

#[test]
fn packet_header_probe_matches_individual_reads_at_every_cut() {
    for level in [0, 1, 127, 128, 16383, 16384, u32::MAX] {
        let mut bytes = Vec::new();
        add_int_packed(&mut bytes, level);
        add_i32(&mut bytes, -128);
        for cut in 0..=bytes.len() {
            let mut fast = Cursor::new(&bytes[..cut]);
            let mut simple = fast.clone();
            let a = packet_header(&mut fast, true).map_err(|e| e.to_string());
            let b = simple
                .packed()
                .and_then(|x| simple.read_i32().map(|size| (Some(x), size)))
                .map_err(|e| FrameError::from(e).to_string());
            assert_eq!((a, fast.bit_pos()), (b, simple.bit_pos()));
        }
    }
}

#[test]
fn fast_sections_commit_only_a_complete_match() {
    for index in 0..12 {
        let mut bytes = [0; 12];
        bytes[index] = 2;
        let mut input = Cursor::new(&bytes);
        let ok = (3..11).contains(&index);
        assert_eq!(empty_sections(&mut input), ok);
        assert_eq!(input.bit_pos(), if ok { 96 } else { 0 });
        assert!(!empty_sections(&mut Cursor::new(&bytes[..index])));
    }
}

#[test]
fn checked_counts_and_representable_rounded_clock() {
    let mut n = u32::MAX - 1;
    assert_eq!(next_index(&mut n, "test").unwrap(), u32::MAX - 1);
    assert!(matches!(
        next_index(&mut n, "test"),
        Err(FrameError::CountOverflow { counter: "test" })
    ));
    let mut summary = FrameWalk::default();
    assert_eq!(summary.clock(-0.0004).unwrap(), Some(0));
    assert_eq!(summary.clock(0.0625).unwrap(), Some(63));
    assert!(summary.clock(-0.001).is_err());
    assert!(summary.clock(4_294_968.).is_err());
    assert_eq!(summary.clock(4_294_967.).unwrap(), Some(4_294_967_000));
    assert_eq!(summary.clock(f32::INFINITY).unwrap(), None);
}

#[test]
fn rounded_milliseconds_agree_with_round_across_f32_exponents() {
    for exponent in 0..=255 {
        for fraction in [0, 1, 127, 0x3f_ffff, 0x40_0000, 0x7f_ffff] {
            for sign in [0, 1 << 31] {
                let t = f32::from_bits(sign | (exponent << 23) | fraction);
                let expected = (f64::from(t) * 1000.).round();
                let actual = FrameWalk::default().clock(t);
                if !t.is_finite() {
                    assert_eq!(actual.unwrap(), None);
                } else if (0.0..=f64::from(u32::MAX)).contains(&expected) {
                    assert_eq!(actual.unwrap(), Some(expected as u32));
                } else {
                    assert!(matches!(actual, Err(FrameError::TimeOutOfRange { .. })));
                }
            }
        }
    }
}
