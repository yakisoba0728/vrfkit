use super::*;
use vrf_decode::{FTextName, FTextTree};

fn member(handle: u32, crc: u32, value: MemberValue) -> Member {
    Member {
        field: Field {
            handle,
            compatible_checksum: crc,
        },
        bit_offset: 0,
        bit_count: 0,
        value,
    }
}

fn nested(capacity: u32, edits: Vec<Edit>) -> MemberValue {
    MemberValue::Array(Delta { capacity, edits })
}

fn label(flags: u32, number: i32, key: &str) -> FTextTree {
    FTextTree::StringTable {
        flags,
        table: FTextName {
            name: "Test".into(),
            number,
        },
        key: key.into(),
    }
}

#[test]
fn cast_effects_pair_keys_within_edits_and_keep_both_sparse_value_fields() {
    use MemberValue::Scalar;
    for (build, crc) in [("12.02", 2902927578), ("12.03", 1046360960)] {
        let zero = member(14, crc, Scalar(Value::Code(0)));
        let localized = member(
            15,
            1501442154,
            Scalar(Value::Text(Box::new(label(0, 0, "Key")))),
        );
        let target = Edit {
            index: 2,
            members: vec![
                member(19, 1155505403, Scalar(Value::NetGuid(0))),
                member(20, 1449763166, Scalar(Value::F32(-1.5))),
            ],
        };
        let effects = vec![
            Edit {
                index: 0,
                members: vec![localized.clone()],
            },
            Edit {
                index: 3,
                members: vec![zero.clone()],
            },
            Edit {
                index: 4,
                members: vec![
                    zero,
                    localized,
                    member(16, 1381242086, Scalar(Value::F32(0.0))),
                    member(18, 1657992962, nested(5, vec![target])),
                ],
            },
        ];
        let update = ArrayUpdate {
            binding: binding(build, Scope::Main, 576266545),
            delta: Delta {
                capacity: 2,
                edits: vec![Edit {
                    index: 1,
                    members: vec![
                        member(3, 1654862958, Scalar(Value::Redacted)),
                        member(9, 4177120669, nested(0, vec![])),
                        member(13, 4212215710, nested(5, effects)),
                    ],
                }],
            },
        };
        let cast = update.casts().unwrap().next().unwrap();
        assert!(cast.player_supplied);
        assert_eq!((cast.index, cast.slot, cast.round), (1, None, None));
        assert_eq!(cast.locations().unwrap().len(), 0);
        assert_eq!(cast.location_changes.unwrap().capacity, 0);
        let mut it = cast.effects().unwrap();
        let first = it.next().unwrap();
        assert!(first.targets().is_none());
        assert!(first.statistic_key().is_none());
        let second = it.next().unwrap();
        assert_eq!(second.statistic, Some(0));
        assert!(second.statistic_key().is_none());
        let third = it.next().unwrap();
        assert_eq!(third.statistic_key(), Some((0, "Test", "Key")));
        assert_eq!(third.value, Some(0.0));
        assert_eq!(third.target_changes.unwrap().capacity, 5);
        assert_eq!(
            third.targets().unwrap().next().unwrap(),
            AffectedTarget {
                index: 2,
                player: Some(0),
                value: Some(-1.5)
            }
        );
    }
}

#[test]
fn statistic_pairing_requires_an_unnumbered_plain_string_table() {
    for text in [
        FTextTree::Empty { flags: 0 },
        label(1, 0, "Key"),
        label(0, 1, "Key"),
        label(0, 0, ""),
        label(0, 0, "K\0y"),
    ] {
        let effect = CastEffect {
            index: 0,
            statistic: Some(73),
            localized: Some(&text),
            value: None,
            time: None,
            target_changes: None,
        };
        assert!(effect.statistic_key().is_none());
    }
}
