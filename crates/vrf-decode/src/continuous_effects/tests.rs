use super::*;
use crate::test_bits::{array, field, overlong};
use vrf_testkit::{BitWrite, BitWriter, replay::effect_stop};

pub(super) fn layout(version: &str) -> Layout {
    Layout::for_branch(&format!("++Ares-Core+release-{version}")).unwrap()
}

fn read(version: &str, bits: &BitWriter) -> Result<EffectStop, Error> {
    let (bytes, n) = bits.finish();
    layout(version).decode_stop(BitReader::with_bit_len(&bytes, n.into()).unwrap())
}

#[test]
fn declared_order_and_source_form_are_independent_of_the_optional_tail() {
    assert_eq!(Layout::for_branch("13.11"), None);
    assert_eq!(Layout::for_branch("++Ares-Core+release-13.12"), None);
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
                        layout(v).decode_stop(r).is_ok(),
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
        let call = effect_stop(false, false, Some(code), Some(-1.0));
        assert_eq!(read("13.11", &call), Err(Error::Value));
    }
    for v in ["12.10", "13.00"] {
        assert!(read(v, &effect_stop(false, true, None, Some(1.0))).is_ok());
        assert_eq!(
            read(v, &effect_stop(false, true, Some(1), Some(1.0))),
            Err(Error::Value)
        );
    }
    for clock in [f32::INFINITY, f32::NAN, f32::NEG_INFINITY, -2.0, -0.5] {
        let call = effect_stop(false, false, None, Some(clock));
        assert_eq!(read("13.11", &call), Err(Error::Value));
    }
    assert_eq!(
        read("13.11", &effect_stop(false, false, Some(1), None)),
        Err(Error::Framing)
    );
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
    assert_eq!(read("13.11", &wire), Err(Error::Value));
}

#[test]
fn a_redundant_group_in_any_header_is_not_a_second_spelling() {
    // Clear prefix, 64-bit id, 9-bit indexed FName, two flags, code and clock.
    let bits = effect_stop(false, true, Some(1), Some(1.0));
    for start in [1, 81, 106, 123, 140, 158] {
        for h in [start, start + 8] {
            assert_eq!(
                read("12.05", &overlong(&bits, h)),
                Err(Error::Framing),
                "offset {h}"
            );
        }
    }
}

fn blind(first: bool, indexed: bool) -> BitWriter {
    blind_delta(first, indexed, 3, 1, 0)
}

fn blind_delta(first: bool, indexed: bool, capacity: u32, index: u32, causer: u32) -> BitWriter {
    let mut w = BitWriter::new();
    field(&mut w, 3, BitWriter::new().u32(u32::MAX));
    let mut source = BitWriter::new();
    if indexed {
        source.bit(true).int_packed(0);
    } else {
        source
            .bit(false)
            .fstring("DedicatedServerWorldSourceID")
            .i32(0);
    }
    let mut id = BitWriter::new();
    id.bits(9, 64);
    let ordered = if first {
        [&source, &id]
    } else {
        [&id, &source]
    };
    for (h, value) in (4..).zip(ordered) {
        field(&mut w, h, value);
    }
    for h in [6, 7] {
        field(&mut w, h, &[false]);
    }
    field(&mut w, 8, BitWriter::new().f32(2.));
    field(&mut w, 9, BitWriter::new().f32(3.125));
    field(&mut w, 10, BitWriter::new().int_packed(129));
    field(&mut w, 11, BitWriter::new().int_packed(causer));
    array(capacity, [(index, w)])
}

fn blinds(version: &str, w: &BitWriter) -> Result<ActiveBlinds, Error> {
    let (raw, n) = w.finish();
    layout(version).decode_blinds(&raw, n)
}

#[test]
fn only_a_complete_fourth_slot_append_is_measured_on_13_11() {
    let mut partial = BitWriter::new();
    field(&mut partial, 3, BitWriter::new().u32(1));
    let append = blind_delta(false, false, 4, 3, 20_000);
    let delta = blinds("13.11", &append).unwrap();
    assert_eq!(delta.capacity, 4);
    let [w] = delta.writes.as_slice() else {
        panic!()
    };
    assert_eq!(
        (w.index, w.leaf_count(), w.causing_actor_net_guid),
        (3, 9, Some(20_000))
    );
    for v in ["13.10", "china-13.11"] {
        assert_eq!(blinds(v, &append), Err(Error::Framing));
    }
    for w in [
        blind_delta(false, false, 5, 4, 20_000),
        blind_delta(false, false, 4, 2, 20_000),
        blind_delta(false, false, 4, 3, 0),
        array(4, []).int_packed(0).clone(),
        array(4, [(3, partial)]),
    ] {
        assert_eq!(blinds("13.11", &w), Err(Error::Framing));
    }
}

#[test]
fn blind_layout_preserves_sparse_slots_and_explicit_nulls() {
    for (version, first, indexed) in [
        ("11.06", true, true),
        ("12.04", true, true),
        ("12.05", false, true),
        ("12.09", false, true),
        ("13.01", false, false),
        ("china-13.11", false, false),
    ] {
        let decoder = layout(version);
        let read = |w: &BitWriter| blinds(version, w);
        let w = blind(first, indexed);
        let update = read(&w).unwrap();
        assert_eq!(update.capacity, 3);
        assert!(!update.trailing_zero);
        let [write] = &update.writes[..] else {
            panic!()
        };
        assert!(write.handles().eq(3..=11));
        assert_eq!(write.leaf_count(), 9);
        assert_eq!(write.index, 1);
        assert_eq!(write.blind_id, Some(u32::MAX));
        assert_eq!(write.effect_id, Some(9));
        assert_eq!(write.source_id, Some(decoder.source));
        assert_eq!(write.initial_duration, Some(2.));
        assert_eq!(write.start_net_movement_time, Some(3.125));
        assert_eq!(write.blind_config_net_guid, Some(129));
        assert_eq!(write.causing_actor_net_guid, Some(0));
        assert!(read(&blind(!first, indexed)).is_err());
        assert!(read(&blind(first, !indexed)).is_err());
        for end in 0..w.len() {
            assert!(read(&w[..end].to_vec()).is_err(), "{version} {end}");
        }
        let (mut bad, bits) = w.finish();
        *bad.last_mut().unwrap() |= 0x80;
        assert_eq!(decoder.decode_blinds(&bad, bits), Err(Error::Framing));
        assert!(read(w.clone().bit(false)).is_err());
    }
}

#[test]
fn blind_delta_distinguishes_omitted_members_clears_and_empty_updates() {
    let read = |raw: &[u8]| layout("11.09").decode_blinds(raw, raw.len() as u32 * 8);
    let clear = read(&[0, 0]).unwrap();
    assert_eq!(clear.capacity, 0);
    assert!(!clear.trailing_zero);
    let sparse = read(&[4, 0, 0]).unwrap();
    assert_eq!(sparse.capacity, 2);
    assert!(sparse.writes.is_empty() && sparse.trailing_zero);
    for raw in [
        &[0, 0, 0][..],
        &[2, 0],
        &[2, 0, 0, 0],
        &[2, 0, 1],
        &[8, 0, 0],
        &[2, 2, 0, 0],
        &[4, 6, 0, 0],
    ] {
        assert!(read(raw).is_err());
    }
    let delta = |ids: &[u32], source, clock| {
        let mut row = BitWriter::new();
        field(&mut row, 3, BitWriter::new().u32(42));
        field(&mut row, 4, BitWriter::new().bits(source, 9));
        field(&mut row, 9, BitWriter::new().f32(clock));
        blinds("11.09", &array(3, ids.iter().map(|i| (i - 1, row.clone()))))
    };
    let result = delta(&[1, 3], 1, 0.25).unwrap();
    assert_eq!(result.writes.len(), 2);
    assert_eq!(result.writes[1].index, 2);
    assert!(result.writes[1].handles().eq([3, 4, 9]));
    assert_eq!(result.writes[1].causing_actor_net_guid, None);
    for indices in [[1, 1], [2, 1], [1, 4]] {
        assert_eq!(delta(&indices, 1, 0.25), Err(Error::Framing));
    }
    assert_eq!(delta(&[1], 3, 0.25), Err(Error::Value));
    for clock in [-1., f32::NAN, f32::INFINITY, 0.1] {
        assert_eq!(delta(&[1], 1, clock), Err(Error::Value));
    }
}
