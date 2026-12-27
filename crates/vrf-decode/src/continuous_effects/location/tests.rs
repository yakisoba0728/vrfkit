use super::*;
use crate::continuous_effects::EffectSource;
use vrf_testkit::{BitWrite, BitWriter};

fn layout(version: &str) -> Layout {
    Layout::for_branch(&format!("++Ares-Core+release-{version}")).unwrap()
}

fn prefix(play: bool, first: bool, inline: bool, transient: bool) -> BitWriter {
    let mut w = BitWriter::new();
    w.bit(false);
    if play {
        w.int_packed(1).int_packed(8).int_packed(21);
    }
    let first_key = u32::from(play) + 1;
    for i in 0..2 {
        w.int_packed(first_key + i);
        if (i == 0) != first {
            w.int_packed(64).bits(90, 64);
        } else if inline {
            w.int_packed(297)
                .bit(false)
                .fstring("DedicatedServerWorldSourceID")
                .u32(0);
        } else {
            w.int_packed(9).bit(true).u8(0);
        }
    }
    w.int_packed(first_key + 2)
        .int_packed(1)
        .bit(false)
        .int_packed(first_key + 3)
        .int_packed(1)
        .bit(transient);
    w
}

fn play(first: bool, inline: bool, bad: &str) -> BitWriter {
    let mut w = prefix(true, first, inline, bad != "flag");
    w.int_packed(6).int_packed(8).int_packed(0);
    for h in [6, 10, 14] {
        let mut a = BitWriter::new();
        a.int_packed(2);
        for i in [1, 2] {
            a.int_packed(i)
                .int_packed(h + 2)
                .int_packed(8)
                .int_packed(if bad == "duplicate" { 1 } else { i });
            a.int_packed(h + 3);
            match h {
                6 => {
                    a.int_packed(32)
                        .f32(if bad == "float" { f32::NAN } else { 2. });
                }
                10 => {
                    a.int_packed(192)
                        .bits(1f64.to_bits(), 64)
                        .repeat(false, 128);
                }
                _ => {
                    a.int_packed(8).int_packed(i * 2);
                }
            }
            a.int_packed(0);
        }
        a.int_packed(0);
        if bad == "tail" {
            a.int_packed(0);
        }
        w.int_packed(h + 1).int_packed(a.bit_len()).extend_bits(&a);
    }
    w.int_packed(27)
        .int_packed(192)
        .bits((-42.5f64).to_bits(), 64)
        .repeat(false, 128);
    w.int_packed(28)
        .int_packed(51)
        .bit(true)
        .u16(16384)
        .bit(true)
        .u16(32768)
        .bit(true)
        .u16(if bad == "zero" { 0 } else { 49152 });
    if bad != "omitted" {
        w.int_packed(29)
            .int_packed(3)
            .bits(if bad == "code" { 2 } else { 3 }, 3);
    }
    w.int_packed(30)
        .int_packed(32)
        .f32(if bad == "time" { 0. } else { 10.1 })
        .int_packed(0);
    w
}

fn read(l: Layout, bits: &BitWriter) -> Result<LocationPlay, Error> {
    let (raw, n) = bits.finish();
    l.decode_location_play(BitReader::with_bit_len(&raw, n.into()).unwrap())
}

#[test]
fn complete_location_plays_require_the_measured_id_order_lists_and_pose() {
    for (version, first, inline) in [
        ("11.06", true, false),
        ("12.05", false, false),
        ("12.10", false, false),
        ("13.01", false, true),
    ] {
        let layout = layout(version);
        let p = read(layout, &play(first, inline, "")).unwrap();
        assert_eq!(
            (p.id.effect_id, p.id.local, p.id.transient),
            (90, false, true)
        );
        assert_eq!(
            p.id.source_id,
            if inline {
                EffectSource::DedicatedServerWorld
            } else {
                EffectSource::IndexedZero
            }
        );
        assert_eq!(
            p.handles().collect::<Vec<_>>(),
            [0, 1, 2, 3, 4, 5, 6, 10, 14, 26, 27, 28, 29]
        );
        assert_eq!(p.position.to_array(), [-42.5, 0., 0.]);
        assert_eq!(
            p.rotation,
            FRotator {
                pitch: 90.,
                yaw: 180.,
                roll: 270.
            }
        );
        assert_eq!(
            p.floats[1],
            Tagged {
                tag_index: 2,
                value: 2.
            }
        );
        assert_eq!(p.vectors[1].value, [1., 0., 0.]);
        assert_eq!(p.objects[0].value, 2);
        assert_eq!(p.start_movement_time, 10.1);
        assert_eq!(p.alliance_filter, Some(3));
        for bad in [
            "duplicate",
            "zero",
            "flag",
            "time",
            "float",
            "tail",
            "omitted",
            "code",
        ] {
            assert!(
                read(layout, &play(first, inline, bad)).is_err(),
                "{version} {bad}"
            );
        }
        assert!(read(layout, &play(!first, inline, "")).is_err());
        assert!(read(layout, &play(first, !inline, "")).is_err());
    }
    assert!(read(layout("13.00"), &play(false, false, "")).is_err());
}

#[test]
fn location_support_and_profile_refusals_are_independent_of_framing() {
    for (version, plays, stops) in [
        ("11.11", true, true),
        ("12.00", true, true),
        ("12.09", true, true),
        ("12.10", true, false),
        ("12.11", true, false),
        ("13.00", false, false),
        ("13.01", true, true),
        ("china-13.11", true, true),
    ] {
        let l = layout(version);
        assert_eq!(
            (l.has_location_play(), l.has_location_stop()),
            (plays, stops)
        );
    }
    let l = layout("13.08");
    for case in ["flag", "time", "omitted", "code"] {
        let mut w = play(false, true, case);
        assert_eq!(read(l, &w), Err(Error::LocationProfile), "{case}");
        w.bit(false);
        assert_eq!(read(l, &w), Err(Error::Framing), "{case}");
    }
}

#[test]
fn an_unaligned_play_requires_the_exact_outer_window() {
    let bits = play(false, true, "");
    for start in 0..8 {
        let (raw, n) = BitWriter::new()
            .repeat(true, start)
            .extend_bits(&bits)
            .u8(0)
            .finish();
        let mut r = BitReader::with_bit_len(&raw, n.into()).unwrap();
        r.skip_bits(start as u64).unwrap();
        let layout = layout("13.11");
        for width in 0..=r.bits_remaining() {
            let result = layout.decode_location_play(r.clone().sub_reader(width).unwrap());
            assert_eq!(
                result.is_ok(),
                width == bits.len() as u64,
                "{start} {width}"
            );
        }
    }
}

#[test]
fn location_stops_keep_both_transient_values_and_the_minus_one_clock() {
    for (version, first, inline) in [
        ("12.04", true, false),
        ("12.07", false, false),
        ("13.04", false, true),
    ] {
        for transient in [false, true] {
            let run = |version, clock| {
                let (raw, n) = prefix(false, first, inline, transient)
                    .int_packed(5)
                    .int_packed(32)
                    .f32(clock)
                    .int_packed(0)
                    .finish();
                layout(version)
                    .decode_location_stop(BitReader::with_bit_len(&raw, n.into()).unwrap())
            };
            let s = run(version, -1.).unwrap();
            assert_eq!(s.id.transient, transient);
            assert_eq!(s.stop_movement_time, -1.);
            assert_eq!(run(version, f32::INFINITY), Err(Error::Value));
            for clock in [-2., 0., 1.] {
                assert_eq!(run(version, clock), Err(Error::LocationProfile));
            }
            for missing in ["12.10", "12.11", "13.00"] {
                assert!(run(missing, -1.).is_err());
            }
        }
    }
}
