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
fn guid_uses_the_exact_minimal_number_of_groups() {
    for value in [0, 1, 126, 127, 128, 16383, 16384, 1 << 21, u32::MAX] {
        let mut w = BitWriter::new();
        w.int_packed(value);
        assert_eq!(exact(&w, net_guid), value);
        let last = w.len() - 8;
        w[last] = true;
        let (raw, bits) = w.u8(0).finish();
        assert!(net_guid(&raw, bits).is_err());
    }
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

fn reward_text(w: &mut BitWriter) -> &mut BitWriter {
    w.u32(0)
        .u8(11)
        .bit(false)
        .fstring("Table")
        .i32(0)
        .fstring("Key")
}

#[test]
fn reward_updates_preserve_each_word_and_all_declared_members() {
    let words = [0, u32::MAX, 1 << 31, 20, 40, 60, 80, 100, 120];
    for parent in [18, 21] {
        let mut row = BitWriter::new();
        for (i, word) in words.into_iter().enumerate() {
            field(&mut row, parent + i as u32 + 1, BitWriter::new().u32(word));
        }
        field(
            &mut row,
            parent + 10,
            BitWriter::new().bit(false).fstring("Example").i32(0),
        );
        field(&mut row, parent + 11, reward_text(&mut BitWriter::new()));
        field(&mut row, parent + 12, BitWriter::new().i32(6));
        field(&mut row, parent + 13, BitWriter::new().bits(0, 2));
        field(&mut row, parent + 14, BitWriter::new().bits(3, 3));
        let w = array(7, [(6, row)]);
        let decoded = exact(&w, |r, bits| tracked_rewards(r, bits, parent));
        assert_eq!(decoded.capacity, 7);
        assert!(!decoded.trailing_zero);
        assert_eq!(decoded.writes.len(), 1);
        let update = &decoded.writes[0];
        assert_eq!(update.index, 6);
        assert_eq!(update.words, words.map(|word| Some(word.to_le_bytes())));
        assert!(update.word_writes().eq(words.into_iter().enumerate()));
        assert_eq!(update.name.as_deref(), Some("Example"));
        assert_eq!(
            update.localized_name,
            Some(crate::FTextTree::StringTable {
                flags: 0,
                table: crate::FTextName {
                    name: "Table".into(),
                    number: 0
                },
                key: "Key".into(),
            })
        );
        assert_eq!(update.instances, Some(6));
        assert_eq!(update.grant_strategy, Some(0));
        assert_eq!(update.source, Some(3));
        assert_eq!(update.leaf_count(), 14);
        assert!(tracked_rewards(&w.finish().0, w.bit_len(), 39 - parent).is_err());
    }
}

#[test]
fn sparse_rewards_distinguish_zero_absence_truncation_and_no_writes() {
    let decode = |r: &[u8], n| tracked_rewards(r, n, 18);
    let clear = exact(&array(0, []), decode);
    assert_eq!(
        clear,
        TrackedRewards {
            capacity: 0,
            writes: vec![],
            trailing_zero: false
        }
    );
    let mut blank = array(1, []);
    blank.u8(0);
    let delta = exact(&blank, decode);
    assert_eq!(
        delta,
        TrackedRewards {
            capacity: 1,
            writes: vec![],
            trailing_zero: true
        }
    );
    let mut first = BitWriter::new();
    field(&mut first, 20, BitWriter::new().u32(0));
    field(&mut first, 30, BitWriter::new().i32(1));
    let mut second = BitWriter::new();
    field(&mut second, 23, BitWriter::new().u32(0));
    let delta = exact(&array(3, [(0, first), (2, second)]), decode);
    let mut a = RewardWrite {
        instances: Some(1),
        ..RewardWrite::default()
    };
    a.words[1] = Some([0; 4]);
    let mut b = RewardWrite {
        index: 2,
        ..RewardWrite::default()
    };
    b.words[4] = Some([0; 4]);
    assert_eq!(delta.writes, [a, b]);
    assert!(delta.writes[0].word_writes().eq([(1, 0)]));
    assert!(delta.writes[1].word_writes().eq([(4, 0)]));
    assert_eq!(
        delta
            .writes
            .iter()
            .map(RewardWrite::leaf_count)
            .sum::<usize>(),
        3
    );
    for raw in [&[0, 0, 0][..], &[2, 0, 1], &[4, 0, 0], &[2, 0], &[1, 0, 0]] {
        assert!(decode(raw, raw.len() as u32 * 8).is_err());
    }
    assert_eq!(tracked_rewards(&[2, 0, 0], 24, 19), Err(Error::Scope));
}

#[test]
fn tracked_rewards_refuse_out_of_order_or_unknown_slots_and_members() {
    let row = |handles: &[u32]| {
        let mut w = BitWriter::new();
        for &h in handles {
            field(&mut w, h, BitWriter::new().u32(1));
        }
        w
    };
    let a = || row(&[23, 24]);
    for w in [
        array(2, [(1, a()), (0, a())]),
        array(2, [(1, a()), (1, a())]),
        array(2, [(0, a()), (2, a())]),
        array(8, [(7, a())]),
        array(1, [(0, row(&[]))]),
        array(1, [(0, row(&[20, 20]))]),
        array(1, [(0, row(&[21, 20]))]),
        array(1, [(0, row(&[18]))]),
        array(1, [(0, row(&[33]))]),
        array(1, [(0, row(&[u32::MAX - 1]))]),
    ] {
        assert!(tracked_rewards(&w.finish().0, w.bit_len(), 18).is_err());
    }
}

#[test]
fn one_invalid_reward_leaf_refuses_the_whole_window() {
    let check = |handle, bits: &BitWriter| {
        let mut row = BitWriter::new();
        field(&mut row, 19, BitWriter::new().i32(10));
        field(&mut row, handle, bits);
        let w = array(1, [(0, row)]);
        assert!(
            tracked_rewards(&w.finish().0, w.bit_len(), 18).is_err(),
            "{handle}"
        );
    };
    for width in [0, 16, 31, 33] {
        check(20, BitWriter::new().bits(0, width));
        check(30, BitWriter::new().bits(0, width));
    }
    check(28, BitWriter::new().bit(true).int_packed(7));
    check(28, BitWriter::new().bit(false).i32(0).i32(0));
    check(28, BitWriter::new().bit(false).i32(2).bytes(b"XX").i32(0));
    check(28, BitWriter::new().bit(false).fstring("X").i32(1));
    check(
        28,
        BitWriter::new().bit(false).fstring("X").i32(0).bit(false),
    );
    check(29, reward_text(&mut BitWriter::new()).bit(false));
    check(29, BitWriter::new().u32(0).u8(255).i32(0));
    check(29, BitWriter::new().u32(0).u8(99));
    check(30, BitWriter::new().i32(-1));
    for (h, width) in [(31, 2), (32, 3)] {
        check(h, BitWriter::new().bits(0, width - 1));
        check(h, BitWriter::new().bits(0, width + 1));
        check(h, BitWriter::new().bits(1 << (width - 1), width));
    }
}

fn tuning(v: AbilityTuningValues) -> BitWriter {
    let mut row = BitWriter::new();
    field(&mut row, 3, BitWriter::new().int_packed(v.tag_index));
    field(&mut row, 4, BitWriter::new().bits(v.type_code.into(), 3));
    field(&mut row, 5, BitWriter::new().bit(v.bool_value));
    field(&mut row, 6, BitWriter::new().i32(v.int_value));
    field(&mut row, 7, BitWriter::new().f32(v.float_value));
    field(&mut row, 8, BitWriter::new().int_packed(v.class_net_guid));
    row
}

const CLASS: AbilityTuningValues = AbilityTuningValues {
    tag_index: 130,
    type_code: 3,
    bool_value: true,
    int_value: 0,
    float_value: 0.,
    class_net_guid: 129,
};

#[test]
fn ability_tunings_preserve_all_six_members_including_explicit_zeroes() {
    let items = [
        CLASS,
        AbilityTuningValues {
            tag_index: 3,
            type_code: 2,
            bool_value: false,
            float_value: 1.5,
            class_net_guid: 0,
            ..CLASS
        },
        AbilityTuningValues {
            tag_index: 127,
            type_code: 1,
            bool_value: false,
            int_value: 7,
            class_net_guid: 0,
            ..CLASS
        },
        AbilityTuningValues {
            tag_index: 128,
            type_code: 0,
            bool_value: false,
            class_net_guid: 0,
            ..CLASS
        },
    ];
    let w = array(
        4,
        items
            .iter()
            .enumerate()
            .map(|(i, v)| (i as u32, tuning(*v))),
    );
    assert_eq!(exact(&w, ability_tunings), items);
    let one = array(1, [(0, tuning(CLASS))]);
    assert_eq!(one.len(), 228);
    exact(&one, ability_tunings);
    // Every member handle and width, then both terminators.
    for pos in [16, 48, 67, 84, 132, 180, 212, 220] {
        let mut corrupt = one.clone();
        corrupt[pos + 1] = !corrupt[pos + 1];
        let (raw, n) = corrupt.finish();
        assert!(
            ability_tunings(&raw, n).is_err(),
            "handle or terminator at {pos}"
        );
        if pos < 212 {
            let mut corrupt = one.clone();
            corrupt[pos + 9] = !corrupt[pos + 9];
            let (raw, n) = corrupt.finish();
            assert!(ability_tunings(&raw, n).is_err(), "width at {pos}");
        }
    }
}

#[test]
fn ability_tunings_refuse_ambiguous_tags_and_noncanonical_windows() {
    let read = |w: BitWriter| {
        let (raw, n) = w.finish();
        ability_tunings(&raw, n)
    };
    let pair = |v| read(array(2, [(0, tuning(CLASS)), (1, tuning(v))]));
    assert!(pair(CLASS).is_err());
    let second = AbilityTuningValues {
        tag_index: 5,
        ..CLASS
    };
    assert_eq!(pair(second).unwrap(), [CLASS, second]);
    for tag_index in [0, 16384, u32::MAX] {
        assert!(
            pair(AbilityTuningValues {
                tag_index,
                ..second
            })
            .is_err()
        );
    }
    for class_net_guid in [1, 127, 128, 16385, u32::MAX] {
        assert!(
            pair(AbilityTuningValues {
                class_net_guid,
                ..second
            })
            .is_err()
        );
    }
    for float_value in [f32::INFINITY, f32::NEG_INFINITY, f32::NAN] {
        assert!(
            pair(AbilityTuningValues {
                float_value,
                ..second
            })
            .is_err()
        );
    }
    for type_code in 4..8 {
        assert!(
            pair(AbilityTuningValues {
                type_code,
                ..second
            })
            .is_err()
        );
    }
    assert!(read(array(0, [])).is_err());
    assert!(read(array(1, [(1, tuning(CLASS))])).is_err());
    assert!(read(array(2, [(0, tuning(CLASS))])).is_err());
    for count in [19, 20] {
        let w = array(
            count,
            (0..count).map(|i| {
                (
                    i,
                    tuning(AbilityTuningValues {
                        tag_index: 1 + i,
                        ..CLASS
                    }),
                )
            }),
        );
        assert_eq!(read(w).is_ok(), count == 19);
    }
    for offset in [32, 196] {
        let mut w = array(1, [(0, tuning(CLASS))]);
        w[offset + 8..offset + 16].fill(false);
        assert!(read(w).is_err());
    }
}

#[test]
fn tuning_layout_refuses_unmeasured_counts_and_contradictory_members() {
    let base = AbilityTuningValues {
        type_code: 0,
        bool_value: false,
        class_net_guid: 0,
        ..CLASS
    };
    for v in [
        AbilityTuningValues {
            int_value: 1,
            ..base
        },
        AbilityTuningValues {
            float_value: 0.5,
            ..base
        },
        AbilityTuningValues {
            class_net_guid: 129,
            ..base
        },
        AbilityTuningValues {
            type_code: 1,
            ..base
        },
        AbilityTuningValues {
            type_code: 1,
            int_value: -1,
            ..base
        },
        AbilityTuningValues {
            type_code: 2,
            bool_value: true,
            ..base
        },
        AbilityTuningValues {
            type_code: 2,
            float_value: -0.,
            ..base
        },
        AbilityTuningValues {
            int_value: 1,
            ..CLASS
        },
        AbilityTuningValues {
            class_net_guid: 0,
            ..CLASS
        },
    ] {
        let (raw, bits) = array(1, [(0, tuning(v))]).finish();
        assert!(ability_tunings(&raw, bits).is_err(), "{v:?}");
    }
    for count in 1..=19 {
        let (raw, bits) = array(
            count,
            (0..count).map(|i| {
                (
                    i,
                    tuning(AbilityTuningValues {
                        tag_index: 5 + i,
                        ..base
                    }),
                )
            }),
        )
        .finish();
        assert_eq!(
            ability_tunings(&raw, bits).is_ok(),
            matches!(count, 1..=7 | 9 | 10 | 14 | 19)
        );
    }
}

fn selection(legacy: bool, charm: u32, maps: Option<u32>, nested: &[(u32, u32)]) -> BitWriter {
    let mut row = BitWriter::new();
    for (i, value) in [3, 129, 131, 133, charm, 0].into_iter().enumerate() {
        field(&mut row, 3 + i as u32, BitWriter::new().int_packed(value));
    }
    for (i, word) in [i32::MIN, 1, -1, 0].into_iter().enumerate() {
        field(&mut row, 9 + i as u32, BitWriter::new().i32(word));
    }
    if let Some(width) = maps {
        field(&mut row, 13, BitWriter::new().bits(0, width));
    }
    if !nested.is_empty() {
        let h = if legacy { 14 } else { 13 };
        let attached = array(
            nested.len() as u32,
            nested.iter().enumerate().map(|(i, &(socket, item))| {
                let mut pair = BitWriter::new();
                field(&mut pair, h + 1, BitWriter::new().int_packed(socket));
                field(&mut pair, h + 2, BitWriter::new().int_packed(item));
                (i as u32, pair)
            }),
        );
        field(&mut row, h, &attached);
    }
    row
}

#[test]
fn selection_layout_preserves_zero_width_presence_and_dense_attachment_pairs() {
    assert!(SelectionLayout::for_branch("11.06").is_none());
    for (version, legacy) in [
        ("11.06", true),
        ("11.08", true),
        ("11.09", false),
        ("china-13.11", false),
    ] {
        let layout =
            SelectionLayout::for_branch(&format!("++Ares-Core+release-{version}")).unwrap();
        let maps = legacy.then_some(0);
        let present = selection(legacy, 0, maps, &[(135, 137), (139, 141)]);
        let absent = selection(legacy, 0, maps, &[]);
        let w = array(2, [(0, present), (1, absent)]);
        let results = exact(&w, |raw, bits| layout.decode(raw, bits));
        let item = &results[0];
        assert_eq!(item.guid, AssetId([i32::MIN, 1, -1, 0]));
        assert_eq!(item.dynamic_mappings_present, legacy);
        assert_eq!(item.leaf_count(), 14 + usize::from(legacy));
        assert!(item.references().eq([3, 129, 131, 133, 135, 137, 139, 141]));
        assert_eq!(
            item.attachments[1],
            SelectionAttachment {
                socket: 139,
                attachment: 141
            }
        );
        assert!(results[1].attachments.is_empty());
        assert_eq!(results[1].charm_level, 0);
    }
}

#[test]
fn selection_layout_rejects_shifted_missing_and_nonempty_mappings() {
    for legacy in [false, true] {
        let layout = if legacy {
            SelectionLayout::WithMappings
        } else {
            SelectionLayout::Standard
        };
        let maps = legacy.then_some(0);
        for bad in [
            selection(legacy, 0, Some(1), &[]),
            selection(legacy, 0, (!legacy).then_some(0), &[]),
            selection(legacy, 135, maps, &[]),
            selection(legacy, 0, maps, &[(135, 0)]),
            selection(legacy, 0, maps, &[(135, 138)]),
            selection(!legacy, 0, maps, &[(135, 137)]),
            selection(legacy, 0, maps, &[(135, 137); 3]),
        ] {
            let (raw, bits) = array(1, [(0, bad)]).finish();
            assert!(layout.decode(&raw, bits).is_err());
        }
        let (raw, bits) = array(2, [(1, selection(legacy, 0, maps, &[]))]).finish();
        assert!(layout.decode(&raw, bits).is_err());
    }
}

#[test]
fn actor_lists_preserve_holes_nulls_static_references_and_clears() {
    for parent in [0, 1] {
        let read = |raw: &[u8], bits| ReferenceList::actors(raw, bits, parent);
        let updates = [
            refs(parent + 1, 3, &[(1, 0), (2, 16385)]),
            refs(parent + 1, 3, &[(0, 220), (2, 220)]),
            refs(parent + 1, 2, &[]).int_packed(0).clone(),
            refs(parent + 1, 0, &[]),
        ];
        let mut slots = Vec::new();
        for (i, w) in updates.iter().enumerate() {
            let list = exact(w, read);
            assert_eq!(list.extra_zero(), i == 2);
            assert_eq!(list.is_complete(), i == 3);
            list.apply(&mut slots);
            assert_eq!(slots.len(), list.capacity() as usize);
            assert_eq!(
                slots,
                match i {
                    0 => vec![None, Some(0), Some(16385)],
                    1 => vec![Some(220), Some(0), Some(220)],
                    2 => vec![Some(220), Some(0)],
                    _ => vec![],
                }
            );
        }
    }
}

#[test]
fn projectile_lists_preserve_repeated_positions_and_sparse_appends() {
    let read = ReferenceList::requested_ignore_actors;
    let mut slots = Vec::new();
    let initial = [220, 222, 0, 224, 222, 0, 224];
    let rows: Vec<_> = (0..).zip(initial).collect();
    let first = exact(&refs(5, 7, &rows), read);
    assert!(first.is_complete());
    first.apply(&mut slots);
    assert!(slots.iter().copied().eq(initial.map(Some)));
    let append = exact(&refs(5, 9, &[(7, 224), (8, 16384)]), read);
    assert_eq!(append.writes(), [(7, 224), (8, 16384)]);
    append.apply(&mut slots);
    assert_eq!(slots[7..], [Some(224), Some(16384)]);
    assert!(slots[..7].iter().copied().eq(initial.map(Some)));
    let end = exact(&refs(5, 87, &[(86, 256)]), read);
    end.apply(&mut slots);
    assert!(slots[9..86].iter().all(Option::is_none));
    assert_eq!(slots[86], Some(256));
}

#[test]
fn references_refuse_out_of_order_slots_inexact_windows_and_unmeasured_shapes() {
    for w in [
        refs(1, 15, &[(0, 220)]),
        refs(1, 2, &[(0, 220), (0, 222)]),
        refs(1, 2, &[(1, 220), (0, 222)]),
        refs(1, 1, &[(1, 220)]),
        refs(2, 1, &[(0, 220)]),
        refs(1, 1, &[(0, 2)]),
        refs(1, 1, &[(0, 1 << 21)]),
        refs(1, 1, &[(0, 220)]).int_packed(0).clone(),
        refs(1, 2, &[]),
        refs(1, 2, &[]).int_packed(1).clone(),
        refs(1, 0, &[]).int_packed(0).clone(),
    ] {
        let (raw, bits) = w.finish();
        assert!(ReferenceList::actors(&raw, bits, 0).is_err());
    }
    assert_eq!(ReferenceList::actors(&[], 0, u32::MAX), Err(Error::Scope));
    for w in [
        refs(5, 0, &[]),
        refs(5, 2, &[]),
        refs(5, 88, &[(87, 222)]),
        refs(5, 2, &[(0, 220)]),
        refs(5, 4, &[(1, 220), (3, 222)]),
        refs(5, 4, &[(1, 220), (2, 221), (3, 222)]),
        refs(5, 1, &[(0, 221)]),
    ] {
        let (raw, bits) = w.finish();
        assert!(ReferenceList::requested_ignore_actors(&raw, bits).is_err());
    }
}
