use super::*;
use vrf_testkit::{BitWrite, BitWriter};

fn array(count: u32, rows: impl IntoIterator<Item = (u32, BitWriter)>) -> BitWriter {
    let mut w = BitWriter::new();
    w.int_packed(count);
    for (index, fields) in rows {
        w.int_packed(index + 1).extend_bits(&fields).int_packed(0);
    }
    w.int_packed(0);
    w
}

fn field(w: &mut BitWriter, handle: u32, bits: &BitWriter) {
    w.int_packed(handle + 1)
        .int_packed(bits.bit_len())
        .extend_bits(bits);
}

fn refs(h: u32, cap: u32, rows: &[(u32, u32)]) -> BitWriter {
    array(
        cap,
        rows.iter().map(|&(i, guid)| {
            let mut row = BitWriter::new();
            field(&mut row, h, BitWriter::new().int_packed(guid));
            (i, row)
        }),
    )
}

/// Every proper prefix, an extra bit, an extra byte and nonzero high padding
/// must fail without exposing a valid prefix of the result.
fn exact<T>(w: &BitWriter, read: impl Fn(&[u8], u32) -> Result<T>) -> T {
    for end in 0..w.len() {
        let (raw, n) = w[..end].to_vec().finish();
        assert!(read(&raw, n).is_err(), "accepted {n}/{}", w.len());
    }
    let (mut raw, n) = w.finish();
    let result = read(&raw, n).unwrap();
    if n % 8 != 0 {
        *raw.last_mut().unwrap() |= 0x80;
        assert!(read(&raw, n).is_err());
        *raw.last_mut().unwrap() &= 0x7f;
    }
    raw.push(0);
    assert!(read(&raw, n).is_err());
    let (raw, n) = w.clone().bit(false).finish();
    assert!(read(&raw, n).is_err());
    result
}

#[test]
fn asset_words_are_signed_and_require_each_member_in_order() {
    let words = [i32::MIN, i32::MAX, 0, -1];
    for parent in [41, 47, 48] {
        let mut row = BitWriter::new();
        for (i, word) in words.into_iter().enumerate() {
            field(&mut row, parent + 1 + i as u32, BitWriter::new().i32(word));
        }
        let w = array(2, [(0, row.clone()), (1, row)]);
        assert_eq!(w.len(), 432);
        let ids = exact(&w, |raw, n| attachments(raw, n, parent));
        assert_eq!(ids, [AssetId(words); 2]);
        let (raw, bits) = w.finish();
        assert!(attachments(&raw, bits, parent + 1).is_err());
        for bit in [0, 8, 16, 24, 64, 112, 160, 208, 216, 224, 232, 424] {
            let mut bad = w.clone();
            bad[bit] = !bad[bit];
            assert!(attachments(&bad.finish().0, bits, parent).is_err(), "{bit}");
        }
    }
}

#[test]
fn components_and_inline_pairs_use_different_handles_and_builds() {
    let layout = |v| ModifierLayout::for_branch(&format!("++Ares-Core+release-{v}"));
    assert_eq!(layout("12.03"), Some(ModifierLayout::Components));
    assert_eq!(layout("13.08"), Some(ModifierLayout::Inline));
    assert_eq!(layout("china-13.11"), Some(ModifierLayout::Shifted));
    assert_eq!(layout("13.03"), None);
    assert_eq!(ModifierLayout::for_branch("11.06"), None);
    let old = refs(26, 2, &[(0, 254), (1, 70_000)]);
    let components = exact(&old, |raw, n| {
        slot_modifiers(raw, n, ModifierLayout::Components)
    });
    assert_eq!(components, SlotModifiers::Components([254, 70_000]));
    for (v, start, h) in [("12.04", 14, 26), ("13.09", 15, 27)] {
        let current = layout(v).unwrap();
        assert_eq!(current.parent(), h - 1);
        let pair = |i| {
            let mut row = BitWriter::new();
            field(&mut row, h, BitWriter::new().u8(start + i));
            field(&mut row, h + 1, BitWriter::new().u8(i));
            row
        };
        let mut w = array(2, [(0, pair(0)), (1, pair(1))]);
        let actual = exact(&w, |raw, n| slot_modifiers(raw, n, current));
        assert_eq!(
            actual,
            SlotModifiers::Inline([0, 1].map(|i| SlotModifier {
                target_slot: start + i,
                added_compatibility: i
            }))
        );
        let (raw, bits) = w.finish();
        assert!(slot_modifiers(&raw, bits, ModifierLayout::Components).is_err());
        w[32] = !w[32];
        assert!(slot_modifiers(&w.finish().0, bits, current).is_err());
    }
}

#[test]
fn specific_allies_and_components_require_two_distinct_dynamic_references() {
    for parent in [16, 17, 25] {
        let read = |r: &[u8], n| match parent {
            25 => slot_modifiers(r, n, ModifierLayout::Components).map(|_| ()),
            _ => specific_allies(r, n, parent).map(|_| ()),
        };
        let w = refs(parent + 1, 2, &[(0, 128), (1, 16_384)]);
        exact(&w, read);
        for other in [0, 4, 128, 131, 1 << 21] {
            let (raw, n) = refs(parent + 1, 2, &[(0, 128), (1, other)]).finish();
            assert!(read(&raw, n).is_err());
        }
        let mut bad = w.clone();
        // A third group containing only zero cannot extend this reference.
        bad[40] = true;
        bad[24..32].copy_from_slice(BitWriter::new().int_packed(24));
        bad.splice(48..48, [false; 8]);
        assert!(read(&bad.finish().0, bad.bit_len()).is_err());
    }
}

#[test]
fn multi_contents_preserves_indices_and_the_new_capacity() {
    for (cap, indices) in [
        (0, vec![]),
        (1, vec![0]),
        (2, vec![0]),
        (2, vec![1]),
        (3, vec![0, 1]),
        (3, vec![2]),
        (4, vec![3]),
        (4, vec![0, 1, 2, 3]),
    ] {
        let expected: Vec<_> = indices.iter().map(|&i| (i, 200 + i * 2)).collect();
        let result = exact(&refs(2, cap, &expected), multi_contents);
        assert_eq!(result.capacity, cap as u8);
        assert_eq!(
            result.writes,
            expected
                .iter()
                .map(|&(i, g)| (i as u8, g))
                .collect::<Vec<_>>()
        );
    }
    for (cap, indices) in [
        (1, vec![]),
        (1, vec![1]),
        (2, vec![1, 0]),
        (2, vec![0, 0]),
        (3, vec![1]),
        (3, vec![0, 2]),
        (4, vec![0]),
        (5, vec![4]),
    ] {
        let writes: Vec<_> = indices.iter().map(|&i| (i, 128)).collect();
        let (raw, n) = refs(2, cap, &writes).finish();
        assert!(multi_contents(&raw, n).is_err(), "{cap} {indices:?}");
    }
}

fn switches(parent: u32, pairs: &[(&str, &str)]) -> BitWriter {
    array(
        pairs.len() as u32,
        pairs.iter().enumerate().map(|(i, &(group, state))| {
            let mut row = BitWriter::new();
            for (offset, value) in [(1, group), (2, state)] {
                let mut text = BitWriter::new();
                if value.is_empty() {
                    text.i32(0);
                } else {
                    text.fstring(value);
                }
                field(&mut row, parent + offset, &text);
            }
            (i as u32, row)
        }),
    )
}

#[test]
fn switches_distinguish_empty_strings_from_an_omitted_pair() {
    for parent in [7, 8] {
        let empty = switches(parent, &[("", "")]);
        let result = exact(&empty, |r, n| voice_switches(r, n, parent, false));
        assert_eq!(
            result,
            [VoiceSwitch {
                group: String::new(),
                state: String::new()
            }]
        );
        for state in ["Tied", "DoingGreat", "DoingPoorly"] {
            for side in ["Attacker", "Defender"] {
                let w = switches(
                    parent,
                    &[
                        ("VOBubbleDownMatchState", state),
                        ("VOBubbleDownSide", side),
                    ],
                );
                let result = exact(&w, |r, n| voice_switches(r, n, parent, true));
                assert_eq!(result[0].state, state);
                assert_eq!(result[1].state, side);
                assert!(voice_switches(&w.finish().0, w.bit_len(), parent, false).is_err());
            }
        }
        for pairs in [
            vec![],
            vec![("", "Tied")],
            vec![("", ""), ("", "")],
            vec![
                ("VOBubbleDownSide", "Attacker"),
                ("VOBubbleDownMatchState", "Tied"),
            ],
        ] {
            let (raw, n) = switches(parent, &pairs).finish();
            assert!(voice_switches(&raw, n, parent, true).is_err());
        }
    }
}

fn force(actor: u32, stamp: f32, life: i32) -> BitWriter {
    let mut row = BitWriter::new();
    field(&mut row, 3, BitWriter::new().int_packed(129));
    field(&mut row, 4, BitWriter::new().int_packed(131));
    field(&mut row, 5, BitWriter::new().f32(0.));
    field(&mut row, 6, BitWriter::new().int_packed(actor));
    field(&mut row, 7, BitWriter::new().f32(stamp));
    field(&mut row, 8, BitWriter::new().i32(life));
    field(&mut row, 9, BitWriter::new().int_packed(0));
    array(1, [(0, row)])
}

#[test]
fn predicted_module_preserves_an_explicit_empty_list_and_checks_the_actor() {
    let read = |r: &[u8], n| predicted_force_module(r, n, 222);
    assert_eq!(exact(&array(0, []), read), None);
    let value = exact(&force(222, 0.125, 3), read).unwrap();
    assert_eq!(
        value,
        PredictedForceModule {
            source_net_guid: 129,
            module_net_guid: 131,
            character_net_guid: 222,
            net_timestamp: 0.125,
            respawn_number: 3,
            context_actor_net_guid: 0,
            duration_seconds: 0.,
        }
    );
    for (actor, stamp, life) in [
        (224, 1., 0),
        (222, 0., 0),
        (222, 0.123, 0),
        (222, f32::INFINITY, 0),
        (222, f32::NAN, 0),
        (222, 1., -1),
    ] {
        let (raw, n) = force(actor, stamp, life).finish();
        assert!(read(&raw, n).is_err());
    }
}

fn cleaned(ids: &[u32], kind: u8) -> BitWriter {
    array(
        ids.len() as u32,
        ids.iter().enumerate().map(|(i, &id)| {
            let mut row = BitWriter::new();
            field(&mut row, 1, BitWriter::new().u32(id));
            field(&mut row, 2, BitWriter::new().bits(kind.into(), 3));
            (i as u32, row)
        }),
    )
}

#[test]
fn cleaned_handles_are_unsigned_unique_and_three_bit_codes_do_not_align() {
    for n in 1..=10 {
        let ids: Vec<_> = (0..n).map(|i| u32::MAX - i).collect();
        let w = cleaned(&ids, (n % 4) as u8);
        assert_eq!(w.bit_len(), 16 + 83 * n);
        let values = exact(&w, force_cleanup);
        assert_eq!(values.len(), n as usize);
        for (actual, expected) in values.iter().zip(ids) {
            assert_eq!(actual.handle_number, expected);
            assert_eq!(u32::from(actual.module_type), n % 4);
        }
    }
    for (ids, kind) in [
        (vec![], 0),
        (vec![0], 1),
        (vec![1, 1], 2),
        (vec![5], 4),
        ((1..=11).collect(), 3),
    ] {
        let (raw, width) = cleaned(&ids, kind).finish();
        assert!(force_cleanup(&raw, width).is_err());
    }
}
