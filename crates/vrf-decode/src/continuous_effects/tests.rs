use super::*;
use vrf_testkit::{BitWrite, BitWriter, replay::effect_stop};

fn layout(version: &str) -> StopLayout {
    StopLayout::for_branch(&format!("++Ares-Core+release-{version}")).unwrap()
}

fn read(version: &str, bits: &BitWriter) -> Result<EffectStop, Error> {
    let (bytes, n) = bits.finish();
    layout(version).decode_rpc(BitReader::with_bit_len(&bytes, n.into()).unwrap())
}

#[test]
fn declared_order_and_source_form_are_independent_of_the_optional_tail() {
    assert_eq!(StopLayout::for_branch("13.11"), None);
    assert_eq!(StopLayout::for_branch("++Ares-Core+release-13.12"), None);
    for (v, first, indexed) in [
        ("11.06", true, true),
        ("12.04", true, true),
        ("12.05", false, true),
        ("12.11", false, true),
        ("13.01", false, false),
        ("china-13.11", false, false),
    ] {
        for (kind, time) in [(None, None), (None, Some(-1.0)), (Some(1), Some(2.5))] {
            let wire = effect_stop(first, indexed, kind, time);
            assert_eq!(
                read(v, &wire).unwrap(),
                EffectStop {
                    effect_id: 123,
                    source_id: if indexed {
                        EffectSource::IndexedZero
                    } else {
                        EffectSource::DedicatedServerWorld
                    },
                    local: false,
                    transient: true,
                    stop_effect_type: kind.map(|k| k as u8),
                    stop_movement_time: time,
                }
            );
            assert!(read(v, &effect_stop(!first, indexed, kind, time)).is_err());
            assert!(read(v, &effect_stop(first, !indexed, kind, time)).is_err());
        }
    }
}

#[test]
fn every_cut_and_appended_zero_is_refused_at_every_alignment() {
    for (v, first, indexed) in [
        ("11.10", true, true),
        ("12.08", false, true),
        ("13.11", false, false),
    ] {
        for (kind, time) in [(None, None), (None, Some(1.0)), (Some(1), Some(-1.0))] {
            let wire = effect_stop(first, indexed, kind, time);
            let n = wire.len() as u64;
            for offset in 0..8 {
                let (bytes, _) = BitWriter::new()
                    .bits(31, offset)
                    .extend_bits(&wire)
                    .u8(0)
                    .finish();
                let mut envelope = BitReader::new(&bytes);
                envelope.skip_bits(offset.into()).unwrap();
                for end in 0..=n + 8 {
                    let r = envelope.clone().sub_reader(end).unwrap();
                    assert_eq!(
                        layout(v).decode_rpc(r).is_ok(),
                        n == end,
                        "{v} {offset} {end}/{n}"
                    );
                }
            }
        }
    }
}

#[test]
fn unmeasured_codes_bad_source_flags_and_clocks_never_form_a_stop() {
    for code in [0, 2, 3] {
        assert!(read("13.11", &effect_stop(false, false, Some(code), Some(-1.0))).is_err());
    }
    for v in ["12.10", "13.00"] {
        assert!(read(v, &effect_stop(false, true, None, Some(1.0))).is_ok());
        assert!(read(v, &effect_stop(false, true, Some(1), Some(1.0))).is_err());
    }
    for clock in [f32::INFINITY, f32::NAN, f32::NEG_INFINITY, -2.0, -0.5] {
        assert!(read("13.11", &effect_stop(false, false, None, Some(clock))).is_err());
    }
    assert!(read("13.11", &effect_stop(false, false, Some(1), None)).is_err());
    let mut wire = effect_stop(false, false, Some(1), Some(-1.0));
    // All header bits, the sign of EffectID, every FName bit, the local
    // flag and the terminator have fixed values in this complete call.
    for i in (0..17)
        .chain(80..435)
        .chain(436..470)
        .chain(wire.len() - 8..wire.len())
    {
        wire[i] = !wire[i];
        assert!(read("13.11", &wire).is_err(), "bit {i}");
        wire[i] = !wire[i];
    }
    wire[17..81].fill(false);
    assert!(read("13.11", &wire).is_err());
}

#[test]
fn a_redundant_group_in_any_header_is_not_a_second_spelling() {
    // Clear prefix, 64-bit id, 9-bit indexed FName, two flags, code and clock.
    let bits = effect_stop(false, true, Some(1), Some(1.0));
    for start in [1, 81, 106, 123, 140, 158] {
        for h in [start, start + 8] {
            let mut longer = bits.clone();
            longer[h] = true;
            longer.splice(h + 8..h + 8, [false; 8]);
            assert!(read("12.05", &longer).is_err(), "offset {h}");
        }
    }
}
