use super::*;
use SnapshotScope::{Checkpoint, Main};
use vrf_testkit::effects::{Members, active, array, pair};
use vrf_testkit::{BitWrite, BitWriter};

fn layout(version: &str) -> Layout {
    Layout::for_branch(&format!("++Ares-Core+release-{version}")).unwrap()
}

fn decode(version: &str, scope: SnapshotScope, items: &[Members]) -> Result<Vec<ActiveEffect>> {
    let (raw, bits) = array(items).finish();
    layout(version).decode_active(&raw, bits, scope)
}

fn at(m: &mut Members, slot: u32) -> &mut BitWriter {
    &mut m.iter_mut().find(|(h, _)| *h == slot).unwrap().1
}

#[test]
fn full_snapshots_keep_each_source_form_and_signed_zero() {
    for (version, first, indexed) in [
        ("11.06", true, true),
        ("12.04", true, true),
        ("12.05", false, true),
        ("13.00", false, true),
        ("13.01", false, false),
        ("china-13.11", false, false),
    ] {
        let item = active(first, indexed);
        let slots = item.iter().map(|x| x.0).collect::<Vec<_>>();
        for scope in [Main, Checkpoint] {
            let effects = decode(version, scope, std::slice::from_ref(&item)).unwrap();
            let [e] = effects.as_slice() else { panic!() };
            assert_eq!(e.handles().collect::<Vec<_>>(), slots);
            assert_eq!(e.leaf_count(), 15);
            assert_eq!(e.effect_id, 123);
            assert_eq!(
                e.source_id,
                Some(if indexed {
                    EffectSource::IndexedZero
                } else {
                    EffectSource::DedicatedServerWorld
                })
            );
            assert_eq!((e.local, e.transient), (Some(false), Some(false)));
            assert_eq!(e.effect_type_net_guid, 501);
            assert_eq!(e.wait_on_actor_net_guid, Some(0));
            let f = e.floats.as_ref().unwrap()[0];
            assert_eq!((f.tag_index, f.value.to_bits()), (3, (-0_f32).to_bits()));
            let v = e.vectors.as_ref().unwrap()[0];
            assert_eq!(v.tag_index, 4);
            for triplet in [Some(v.value), e.vector_249, e.translation, e.scale_3d] {
                assert_eq!(
                    triplet.unwrap().map(f64::to_bits),
                    [0.125, -0.0, -1.5].map(f64::to_bits)
                );
            }
            assert_eq!(
                e.objects.as_deref(),
                Some(
                    &[Tagged {
                        tag_index: 5,
                        value: 456
                    }][..]
                )
            );
            assert_eq!(e.socket, Some(EffectSocket::Inline("Head".into())));
            assert_eq!((e.start_time_stamp, e.alliance_filter), (7.25, Some(3)));
            assert!(decode(version, scope, &[active(!first, indexed)]).is_err());
            assert!(decode(version, scope, &[active(first, !indexed)]).is_err());
        }
    }
}

#[test]
fn a_later_sparse_effect_inherits_nothing_and_retains_explicit_empty_lists() {
    let v = "13.11";
    let mut first = active(false, true);
    *at(&mut first, 3) = BitWriter::new().bits(1, 64).clone();
    *at(&mut first, 32) = BitWriter::new().bit(true).int_packed(0).clone();
    assert!(decode(v, Main, std::slice::from_ref(&first)).is_err());
    let mut sparse = active(false, false);
    sparse.retain(|(h, _)| matches!(h, 3 | 7 | 33));
    let mut empty = sparse.clone();
    for (i, slot) in [9, 13, 17].into_iter().enumerate() {
        empty.insert(2 + i, (slot, array(&[])));
    }
    let items = [first, sparse.clone(), empty];
    let got = decode(v, Checkpoint, &items).unwrap();
    assert_eq!(got[0].source_id, Some(EffectSource::IndexedZero));
    assert_eq!(got[0].socket, Some(EffectSocket::IndexedZero));
    let later = &got[1];
    assert_eq!(later.leaf_count(), 3);
    assert_eq!(
        (
            later.source_id,
            later.local,
            later.transient,
            later.wait_on_actor_net_guid
        ),
        (None, None, None, None)
    );
    assert_eq!((later.alliance_filter, &later.socket), (None, &None));
    assert_eq!(
        (later.vector_249, later.translation, later.scale_3d),
        (None, None, None)
    );
    assert!(later.floats.is_none() && later.vectors.is_none() && later.objects.is_none());
    let last = &got[2];
    assert_eq!(last.leaf_count(), 6);
    assert_eq!(last.floats.as_deref(), Some(&[][..]));
    assert_eq!(last.vectors.as_deref(), Some(&[][..]));
    assert_eq!(last.objects.as_deref(), Some(&[][..]));
    assert!(decode(v, Checkpoint, &[sparse.clone()]).is_err());
    assert!(decode(v, Main, &[active(false, false), sparse]).is_err());
    assert!(decode(v, Main, &[]).is_err());
    assert!(decode(v, Checkpoint, &[]).unwrap().is_empty());
}

#[test]
fn a_sparse_first_item_requires_the_exact_1304_checkpoint_shape() {
    let mut sparse = active(false, false);
    sparse.retain(|(h, _)| matches!(h, 3 | 4 | 7 | 9 | 17 | 33 | 34));
    *at(&mut sparse, 9) = array(&[]);
    *at(&mut sparse, 17) = array(&[]);
    let test = |v, scope, item: &Members| decode(v, scope, std::slice::from_ref(item));
    assert_eq!(
        test("13.04", Checkpoint, &sparse).unwrap()[0].leaf_count(),
        7
    );
    for (v, scope) in [
        ("13.04", Main),
        ("13.02", Checkpoint),
        ("13.05", Checkpoint),
    ] {
        assert!(test(v, scope, &sparse).is_err());
    }
    for i in 0..sparse.len() {
        let mut missing = sparse.clone();
        missing.remove(i);
        assert!(test("13.04", Checkpoint, &missing).is_err());
    }
    sparse.insert(2, (5, vec![false]));
    assert!(test("13.04", Checkpoint, &sparse).is_err());
}

#[test]
fn every_cut_extra_bit_overlong_header_or_stale_padding_fails() {
    let (raw, n) = array(&[active(false, false)]).finish();
    let read = |bytes: &[u8], bits| layout("13.11").decode_active(bytes, bits, Main);
    for i in 0..n {
        assert!(
            read(&raw[..(i as usize).div_ceil(8)], i).is_err(),
            "cut {i}"
        );
    }
    assert!(read(&raw, n).is_ok());
    let mut longer = raw.clone();
    longer.push(0);
    for i in n..=n + 8 {
        assert!(read(&longer, i).is_err());
    }
    assert!(read(&raw, n + 1).is_err());
    if n % 8 != 0 {
        let mut stale = raw.clone();
        *stale.last_mut().unwrap() |= 0x80;
        assert!(read(&stale, n).is_err());
    }
    let bits = array(&[active(false, false)]);
    for i in [0, 8, 16, 24, bits.len() - 16, bits.len() - 8] {
        let mut bad = bits.clone();
        bad[i] = true;
        bad.splice(i + 8..i + 8, [false; 8]);
        let (raw, n) = bad.finish();
        assert!(read(&raw, n).is_err(), "header {i}");
    }
}

#[test]
fn noncanonical_lists_corrupt_members_and_nonfinite_values_are_atomic() {
    let good = active(false, false);
    let rejects = |bad| assert!(decode("13.11", Main, &[good.clone(), bad]).is_err());
    for i in 0..good.len() {
        let mut bad = good.clone();
        bad.insert(i, good[i].clone());
        rejects(bad);
        for grow in [false, true] {
            let mut bad = good.clone();
            if grow {
                bad[i].1.push(false);
            } else {
                bad[i].1.pop();
            }
            rejects(bad);
        }
    }
    let mut reversed = good.clone();
    reversed.swap(4, 5);
    rejects(reversed);
    let wrong = |slot, value: &BitWriter| {
        let mut bad = good.clone();
        *at(&mut bad, slot) = value.clone();
        rejects(bad)
    };
    for slot in [9, 13, 17] {
        wrong(slot, &array(&[]));
        wrong(slot, &vec![false; 8]);
    }
    for id in [0, u64::MAX] {
        wrong(3, BitWriter::new().bits(id, 64));
    }
    wrong(6, &vec![true]);
    wrong(7, BitWriter::new().int_packed(500));
    wrong(8, BitWriter::new().int_packed(2));
    wrong(17, &array(&[pair(17, 5, BitWriter::new().u8(3).u8(0))]));
    wrong(32, BitWriter::new().bit(true).int_packed(1));
    wrong(32, BitWriter::new().bit(false).fstring("Head").i32(1));
    for v in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        wrong(9, &array(&[pair(9, 4, BitWriter::new().f32(v))]));
        for i in 0..3 {
            let mut xyz = [0.0_f64; 3];
            xyz[i] = f64::from(v);
            let mut vector = BitWriter::new();
            for x in xyz {
                vector.bytes(&x.to_le_bytes());
            }
            wrong(13, &array(&[pair(13, 4, &vector)]));
            for slot in 29..=31 {
                wrong(slot, &vector);
            }
        }
    }
    for v in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -0.0, -1.0] {
        wrong(33, BitWriter::new().f32(v));
    }
    for code in [1, 2, 4, 5, 6, 7] {
        wrong(34, BitWriter::new().bits(code, 3));
    }
    let first = pair(9, 3, BitWriter::new().f32(2.0));
    wrong(9, &array(&[first.clone(), first.clone()]));
    let mut swapped = first.clone();
    swapped.swap(0, 1);
    wrong(9, &array(&[swapped]));
    wrong(9, &array(&[vec![first[0].clone()]]));
    let mut bad_nested = array(&[first]);
    bad_nested[8] = true;
    bad_nested.splice(16..16, [false; 8]);
    wrong(9, &bad_nested);
}

#[test]
fn counts_are_bounded_before_optional_decoding() {
    for (scope, max) in [(Main, 6), (Checkpoint, 33)] {
        let item = active(false, false);
        let mut items = vec![item.clone(); max];
        assert_eq!(decode("13.11", scope, &items).unwrap().len(), max);
        items.push(item);
        assert_eq!(
            decode("13.11", scope, &items).map(|items| items.len()),
            Err(Error::Framing)
        );
    }
    for (slot, max) in [(9, 3), (13, 1), (17, 2)] {
        let value = match slot {
            9 => vec![false; 32],
            13 => vec![false; 192],
            _ => vec![false; 8],
        };
        let mut pairs = Vec::new();
        let mut item = active(false, false);
        for tag in 0..=max {
            pairs.push(pair(slot, tag, &value));
            *at(&mut item, slot) = array(&pairs);
            let result = decode("13.11", Main, std::slice::from_ref(&item));
            assert_eq!(result.is_ok(), tag < max, "slot {slot} count {}", tag + 1);
        }
    }
}

#[test]
fn unsupported_class_reference_widths_are_refused() {
    for guid in [1, 127, 16_385, u32::MAX] {
        let mut item = active(false, false);
        *at(&mut item, 7) = BitWriter::new().int_packed(guid).clone();
        assert!(decode("13.11", Main, &[item]).is_err(), "guid {guid}");
    }
}
