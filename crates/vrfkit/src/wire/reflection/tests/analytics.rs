use super::*;
use crate::wire::reflection::analytics::{
    CompletionCounts, CompletionEvidence, CompletionJoint, ControllerEvidence, DIRECT, Metric,
    Numeric, ReadyingEvidence, WinnerWrites,
};

const COMPLETION: u32 = 1086860633;
const PURCHASE: u32 = 2048697847;
const REWARDS: u32 = 976048801;
const WORDS: [u32; 9] = [
    580216021, 2586379184, 2291969118, 807455547, 2918708098, 357274855, 134101769, 3208797292,
    3877719098,
];

fn direct(version: &str, scope: Scope, crc: u32, code: u8) -> Numeric {
    let d = decoder(version);
    let b = DIRECT
        .bindings(crc)
        .find(|b| b.coverage.contains(d, scope))
        .unwrap();
    let (cache, mut row) = source(b, &[code], &[]);
    let Some(Kind::Code(width)) = b.kind() else {
        panic!("numeric representation")
    };
    row.bit_count = width.into();
    let mut result = d
        .analytics(PacketSchema(&cache), &row, scope)
        .unwrap()
        .unwrap();
    assert_eq!(result.len(), 1);
    result.pop().unwrap()
}

#[test]
fn exact_numeric_bindings_check_receiver_argument_projection_and_width() {
    let mut identities = BTreeSet::new();
    let mut total = 0;
    let checksums: BTreeSet<_> = table::rows::<12>(include_str!("../analytics.tsv"))
        .map(|r| table::number(r[0]))
        .collect();
    assert_eq!(checksums.len(), 7);
    for crc in checksums {
        for b in DIRECT.bindings(crc) {
            total += 1;
            let Some(Kind::Code(width)) = b.kind() else {
                panic!("numeric representation")
            };
            let high = u8::MAX >> (8 - width);
            let (cache, mut row) = source(b, &[high], &[]);
            row.bit_count = width.into();
            row.value = FieldValue::I64(high.into());
            for scope in [Scope::Main, Scope::Checkpoint] {
                let mut tested = false;
                for version in table::VERSIONS {
                    let d = decoder(version);
                    if !b.coverage.contains(d, scope) {
                        continue;
                    }
                    assert!(identities.insert((
                        version,
                        scope == Scope::Checkpoint,
                        b.receiver,
                        b.handle,
                        b.slots,
                        b.name,
                        crc
                    )));
                    let read =
                        |row: &FieldRecord| d.analytics(PacketSchema(&cache), row, scope).unwrap();
                    let values = read(&row).unwrap();
                    let [sample] = values.as_slice() else {
                        panic!("single source")
                    };
                    assert_eq!(
                        (
                            sample.raw,
                            sample.label,
                            sample.bit_count,
                            sample.bit_offset
                        ),
                        (high.into(), None, width.into(), 0)
                    );
                    assert!(sample.indices.is_empty());
                    if tested {
                        continue;
                    }
                    tested = true;
                    let mut bad = row.clone();
                    bad.value = FieldValue::I64(0);
                    assert_eq!(read(&bad), Err(Error::Projection));
                    bad = row.clone();
                    bad.bit_count += 1;
                    assert!(read(&bad).is_err());
                    bad = row.clone();
                    bad.object_net_guid = Some(row.actor_net_guid);
                    assert!(read(&bad).is_err());
                    bad = row.clone();
                    bad.handle += 1;
                    assert!(read(&bad).is_err());
                    bad = row.clone();
                    bad.field_name = Some("Other".into());
                    assert!(read(&bad).is_err());
                    let mut drift = *b;
                    drift.slots += 1;
                    let (other, _) = source(&drift, &[high], &[]);
                    assert!(
                        d.analytics(PacketSchema(&other), &row, scope)
                            .unwrap()
                            .is_err()
                    );
                }
            }
        }
    }
    assert_eq!(total, 236);
}

#[test]
fn match_labels_require_both_winner_paths_round_evidence_and_checkpoint_counts() {
    use WinnerWrites::*;
    let normal = CompletionEvidence {
        winners: BothAgree,
        checkpoints: 12,
        round_starts: 12,
        played_rounds: Some(12),
        deciding_win: true,
        surrender_awards: Some(false),
        tied: false,
        draw_vote_passed: false,
    };
    let surrender = CompletionEvidence {
        played_rounds: Some(11),
        deciding_win: false,
        surrender_awards: Some(true),
        ..normal
    };
    let draw = CompletionEvidence {
        winners: Neither,
        checkpoints: 13,
        deciding_win: false,
        tied: true,
        draw_vote_passed: true,
        ..normal
    };
    let mut counts = CompletionCounts::default();
    for (code, e, name) in [
        (1, normal, "played_round_win"),
        (5, surrender, "surrender_awards"),
        (6, draw, "voted_draw"),
    ] {
        let state = direct("13.05", Scope::Main, COMPLETION, code);
        assert_eq!(state.label, None);
        let checked = counts.observe(&state, e).unwrap();
        assert_eq!((checked.label, checked.raw), (Some(name), code.into()));
        for wrong in [
            CompletionEvidence {
                checkpoints: 10,
                ..e
            },
            CompletionEvidence {
                played_rounds: None,
                ..e
            },
            CompletionEvidence {
                surrender_awards: None,
                ..e
            },
            CompletionEvidence {
                winners: StateOnly,
                ..e
            },
            CompletionEvidence {
                winners: ClientOnly,
                ..e
            },
            CompletionEvidence {
                winners: BothDisagree,
                ..e
            },
        ] {
            assert_eq!(counts.observe(&state, wrong).unwrap().label, None);
        }
    }
    assert_eq!(counts.observations.values().sum::<u64>(), 21);
    assert_eq!(
        counts.observations[&CompletionJoint {
            code: 6,
            winners: Neither,
            checkpoint_mismatch: true
        }],
        4
    );
    let state = direct("13.05", Scope::Main, COMPLETION, 6);
    for wrong in [
        CompletionEvidence {
            tied: false,
            ..draw
        },
        CompletionEvidence {
            draw_vote_passed: false,
            ..draw
        },
    ] {
        assert_eq!(counts.observe(&state, wrong).unwrap().label, None);
    }
    for code in [0, 6, 15] {
        let state = direct("13.11", Scope::Main, COMPLETION, code);
        assert_eq!(counts.observe(&state, draw).unwrap().label, None);
    }
    let purchase = direct("13.11", Scope::Main, PURCHASE, 2);
    assert!(counts.observe(&purchase, normal).is_none());
}

#[test]
fn fulfillment_link_is_specific_to_explicit_main_source_two_in_verified_builds() {
    assert_eq!(
        direct("13.11", Scope::Main, PURCHASE, 2).label,
        Some("fulfilled_gun_request")
    );
    for (v, scope, code) in [
        ("13.11", Scope::Checkpoint, 2),
        ("12.10", Scope::Main, 2),
        ("13.11", Scope::Main, 0),
        ("13.11", Scope::Main, 12),
        ("13.11", Scope::Main, 14),
    ] {
        assert_eq!(direct(v, scope, PURCHASE, code).label, None);
    }
}

#[test]
fn ping_descriptions_are_scoped_to_builds_with_uniform_effect_links() {
    for (version, raw, expected) in [
        ("11.06", 35, Some("need_support_ping")),
        ("11.06", 36, Some("enemy_here_ping")),
        ("13.05", 41, Some("base_ping")),
        ("13.05", 42, Some("countdown_ping")),
        ("13.05", 35, None),
        ("13.05", 36, None),
        ("13.11", 39, None),
        ("13.11", 7, None),
        ("china-13.11", 41, Some("base_ping")),
        ("china-13.11", 42, None),
    ] {
        let item = direct(version, Scope::Main, 2753932650, raw);
        assert_eq!(
            (item.metric, item.raw, item.label),
            (Metric::CommActionEnum, raw.into(), expected)
        );
    }
}

#[test]
fn equip_and_movement_codes_do_not_acquire_labels_from_other_fields() {
    for (crc, metric, values) in [
        (107481604, Metric::EquipSource, &[0, 1, 5, 6, 9][..]),
        (3151779304, Metric::AuthEquipSpeed, &[0, 3, 4, 5, 6, 7]),
        (
            2666583754,
            Metric::ReplicatedMovementMode,
            &[0, 1, 2, 3, 255],
        ),
    ] {
        for version in ["11.06", "13.11"] {
            for scope in [Scope::Main, Scope::Checkpoint] {
                for &raw in values {
                    let item = direct(version, scope, crc, raw);
                    assert_eq!(
                        (item.metric, item.raw, item.label),
                        (metric, raw.into(), None)
                    );
                }
            }
        }
    }
    let d = decoder("13.11");
    let b = DIRECT.bindings(3151779304).next().unwrap();
    let (cache, mut row) = source(b, &[1], &[]);
    row.bit_count = 3;
    for other in [2657460252, 3720275287, 678560378] {
        row.compatible_checksum = Some(other);
        assert!(
            d.analytics(PacketSchema(&cache), &row, Scope::Main)
                .is_none()
        );
    }
}

#[test]
fn equip_descriptions_require_the_right_stream_and_build() {
    for (version, crc, code, label) in [
        ("11.06", 107481604, 2, Some("item_owner_assigned")),
        ("13.01", 107481604, 2, None),
        ("13.11", 107481604, 2, Some("item_owner_assigned")),
        ("13.06", 107481604, 4, Some("previous_item_relinquished")),
        ("13.05", 107481604, 4, None),
        ("13.11", 3151779304, 1, None),
        ("china-13.11", 3151779304, 2, None),
        ("13.01", 3151779304, 1, None),
        ("13.10", 3151779304, 2, None),
    ] {
        let item = direct(version, Scope::Main, crc, code);
        assert_eq!((item.raw, item.label), (code.into(), label));
        assert_eq!(direct(version, Scope::Checkpoint, crc, code).label, None);
    }
}

#[test]
fn speed_labels_require_a_live_gun_and_disjoint_paired_times() {
    let b = DIRECT.bindings(3151779304).next().unwrap();
    let (mut cache, mut row) = source(b, &[1], &[]);
    row.bit_count = 3;
    row.time_ms = 100;
    cache
        .set_net_guid_path(6, "ReadyingState", Some(vrf_schema::NetworkGuid(4)))
        .unwrap();
    let open = crate::ActorRecord {
        event: "open",
        class_path: Some("/Game/Equippables/Guns/Test.Test_C".into()),
        channel_index: row.channel_index,
        packet_id: 1,
        actor_net_guid: 4,
        ..Default::default()
    };
    let evidence = ReadyingEvidence {
        live_open: &open,
        readying_net_guid: 6,
        hand_ms: 100,
        readying_ms: 100,
        idle_ms: 800,
        overridden: false,
        shortest_one_ms: 700,
        longest_two_ms: 350,
    };
    let inspect = |version, scope, code, e: ReadyingEvidence<'_>, c: &NetGuidCache| {
        let mut r = row.clone();
        r.raw_bits.as_mut().unwrap()[0] = code;
        let samples = decoder(version)
            .readying_speed(PacketSchema(c), &r, scope, e)
            .unwrap()
            .unwrap();
        assert_eq!(samples[0].raw, u32::from(code));
        samples[0].label
    };
    let slow = |e| inspect("13.11", Scope::Main, 1, e, &cache);
    assert_eq!(slow(evidence), Some("longer_readying"));
    let fast = ReadyingEvidence {
        idle_ms: 450,
        ..evidence
    };
    assert_eq!(
        inspect("china-13.11", Scope::Main, 2, fast, &cache),
        Some("shorter_readying")
    );
    assert_eq!(inspect("13.01", Scope::Main, 1, evidence, &cache), None);
    assert_eq!(inspect("13.10", Scope::Main, 2, fast, &cache), None);
    assert_eq!(
        inspect("13.11", Scope::Checkpoint, 1, evidence, &cache),
        None
    );
    for code in [0, 2, 3, 7] {
        assert_eq!(inspect("13.11", Scope::Main, code, evidence, &cache), None);
    }
    for e in [
        fast,
        ReadyingEvidence {
            shortest_one_ms: 350,
            ..evidence
        },
        ReadyingEvidence {
            longest_two_ms: 0,
            ..evidence
        },
        ReadyingEvidence {
            readying_ms: 99,
            ..evidence
        },
        ReadyingEvidence {
            hand_ms: 101,
            ..evidence
        },
        ReadyingEvidence {
            idle_ms: 99,
            ..evidence
        },
        ReadyingEvidence {
            readying_net_guid: 8,
            ..evidence
        },
        ReadyingEvidence {
            overridden: true,
            ..evidence
        },
    ] {
        assert_eq!(slow(e), None);
    }
    for other in [
        crate::ActorRecord {
            event: "close",
            ..open.clone()
        },
        crate::ActorRecord {
            packet_id: 3,
            ..open.clone()
        },
        crate::ActorRecord {
            channel_index: 8,
            ..open.clone()
        },
        crate::ActorRecord {
            actor_net_guid: 10,
            ..open.clone()
        },
        crate::ActorRecord {
            class_path: Some("/Game/Equippables/Melee/Test.Test_C".into()),
            ..open.clone()
        },
    ] {
        assert_eq!(
            inspect(
                "13.11",
                Scope::Main,
                1,
                ReadyingEvidence {
                    live_open: &other,
                    ..evidence
                },
                &cache
            ),
            None
        );
    }
    cache
        .set_net_guid_path(6, "ReadyingState", Some(vrf_schema::NetworkGuid(8)))
        .unwrap();
    assert_eq!(inspect("13.11", Scope::Main, 1, evidence, &cache), None);
}

type Payload = (Vec<u8>, u32);

fn element(index: u32, fields: &[(u32, Payload)]) -> Payload {
    let mut data = BitWriter::new();
    data.int_packed(index + 1).int_packed(index + 1);
    for (h, (raw, n)) in fields {
        data.int_packed(*h + 1).int_packed(*n);
        for i in 0..*n {
            data.bit(raw[(i / 8) as usize] & (1 << (i % 8)) != 0);
        }
    }
    data.int_packed(0).int_packed(0).finish()
}

fn code(raw: u8, bits: u32) -> Payload {
    (vec![raw], bits)
}

#[test]
fn verified_assist_codes_keep_the_three_sparse_indices_and_exclude_damage_rpc() {
    let children = [
        (2, "Reports", 385022507),
        (8, "Interactions", 1722537436),
        (21, "AssistType", 1378464178),
    ];
    for (v, scope) in [
        ("13.11", Scope::Main),
        ("13.11", Scope::Checkpoint),
        ("13.05", Scope::Checkpoint),
        ("11.06", Scope::Main),
    ] {
        let d = decoder(v);
        let b = binding(v, scope, 3363157907);
        let h = b.field_handle();
        for (raw, expected) in [
            (0, None),
            (1, Some("prior_damage")),
            (3, (v == "13.11").then_some("Assist.Heal")),
            (4, (v == "13.11").then_some("Assist.CombatBuff")),
            (31, None),
        ] {
            let interactions = element(7, &[(h + 21, code(raw, 5))]);
            let reports = element(5, &[(h + 8, interactions)]);
            let (data, bits) = element(11, &[(h + 2, reports)]);
            let (mut c, mut row) = source(b, &data, &children);
            row.bit_count = bits;
            let read =
                |c: &NetGuidCache, row: &FieldRecord| d.analytics(PacketSchema(c), row, scope);
            let items = read(&c, &row).unwrap().unwrap();
            let [item] = items.as_slice() else {
                panic!("assist source")
            };
            assert_eq!(item.indices.as_slice(), [11, 5, 7]);
            assert_eq!(
                (item.metric, item.raw, item.label, item.bit_count),
                (Metric::AssistType, raw.into(), expected, 5)
            );
            set_field(&mut c, 1, h + 21, "AssistType", 3629164937);
            assert!(read(&c, &row).unwrap().is_err());
            row.compatible_checksum = Some(785905880);
            assert!(read(&c, &row).is_none());
        }
    }
}

#[test]
fn every_reward_word_keeps_its_own_bits_and_labels_require_same_edit_companions() {
    let d = decoder("13.11");
    let b = binding("13.11", Scope::Main, REWARDS);
    let h = b.field_handle();
    let kill = [0u32, 0, 0, 0, 1, 1, 0, 0, 0];
    let point = [0u32, 0, 0, 0, 0, 1, 0, 0, 0];
    let credits = [0u32, 200, 0, 0, 0, 0, 0, 0, 0];
    let plant = [0u32, 300, 0, 0, 0, 1, 0, 0, 0];
    let team = [0u32, 300, 0, 0, 0, 0, 0, 0, 0];
    let unknown = [0u32, 200, 2, 3, 4, 1, 6, 0x8000_0000, 0xffff_ffff];
    let mut members = Vec::new();
    for (i, crc) in WORDS.into_iter().enumerate() {
        members.push((i as u32 + 1, "Rewards", crc));
    }
    members.extend([
        (10, "RewardName", 1337472711),
        (13, "RewardGrantStrategy", 3589631714),
        (14, "Source", 1118571008),
    ]);
    let immediate = Some("immediate_grant");
    let spike = Some("spike_objective");
    for (key, src, strategy, suffix, words, label, timing) in [
        ("Kill", 1, 0, 0, &kill[..], Some("kill"), immediate),
        (
            "Kill",
            0,
            1,
            0,
            &credits,
            None,
            Some("round_end_credit_pool"),
        ),
        ("Death", 2, 0, 0, &point, Some("death"), immediate),
        ("BombDefused", 3, 0, 0, &point, spike, immediate),
        ("SP1-K3 Inititated", 3, 0, 0, &plant, spike, immediate),
        ("SP1-K3 Inititated", 3, 0, 0, &team, spike, immediate),
        ("Kill", 1, 0, 1, &kill, None, None),
        ("Kill", 2, 0, 0, &kill, None, None),
        ("", 1, 0, 0, &kill, None, None),
        ("Kill", 1, 0, 0, &[], None, None),
        ("Kill", 1, 0, 0, &kill[..8], None, None),
        ("Death", 7, 3, 0, &point, None, None),
        ("Kill", 1, 0, 0, &unknown, None, None),
        ("SP1-K3 Inititated", 3, 0, 0, &credits, None, None),
    ] {
        let mut fields = words
            .iter()
            .enumerate()
            .map(|(i, v)| (h + i as u32 + 1, (v.to_le_bytes().to_vec(), 32)))
            .collect::<Vec<_>>();
        if !key.is_empty() {
            fields.push((
                h + 10,
                BitWriter::new()
                    .bit(false)
                    .fstring(key)
                    .i32(suffix)
                    .finish(),
            ));
        }
        fields.extend([(h + 13, code(strategy, 2)), (h + 14, code(src, 3))]);
        let (data, bits) = element(3, &fields);
        let (mut c, mut row) = source(b, &data, &members);
        row.bit_count = bits;
        let read = |c: &NetGuidCache| d.analytics(PacketSchema(c), &row, Scope::Main).unwrap();
        let samples = read(&c).unwrap();
        assert_eq!(samples.len(), words.len() + 2);
        for (i, x) in samples[..words.len()].iter().enumerate() {
            assert_eq!(x.indices.as_slice(), [3, i as u32]);
            let expected = match (timing.is_some() && words[i] != 0, i) {
                (true, 1) => Some("credit_component"),
                (true, 5) => Some("point_component"),
                _ => None,
            };
            assert_eq!(
                (x.metric, x.raw, x.label, x.bit_count),
                (Metric::RewardWord, words[i], expected, 32)
            );
        }
        let [grant, origin] = samples.last_chunk::<2>().unwrap();
        assert_eq!(
            (origin.metric, origin.raw, origin.label),
            (Metric::RewardSource, src.into(), label)
        );
        assert_eq!(
            (grant.metric, grant.raw, grant.label),
            (Metric::RewardGrantStrategy, strategy.into(), timing)
        );
        if words.len() == 9 {
            set_field(&mut c, 1, h + 8, "Rewards", 3877719098);
            assert!(read(&c).is_err());
        }
    }
}

#[test]
fn every_complete_reward_shape_respects_its_build_and_stream_mask() {
    let mut members: Vec<_> = WORDS
        .iter()
        .enumerate()
        .map(|(i, &crc)| (i as u32 + 1, "Rewards", crc))
        .collect();
    members.extend([
        (10, "RewardName", 1337472711),
        (13, "RewardGrantStrategy", 3589631714),
        (14, "Source", 1118571008),
    ]);
    for [name, src, grant, one, four, five, mask] in
        table::rows(include_str!("../reward_shapes.tsv"))
    {
        let [src, grant, one, four, five] = [src, grant, one, four, five].map(table::number);
        let coverage = Coverage::parse(mask);
        let mut measured = false;
        for version in table::VERSIONS {
            let d = decoder(version);
            for scope in [Scope::Main, Scope::Checkpoint] {
                let Some(b) = d.array_bindings(REWARDS, scope).next() else {
                    assert!(!coverage.contains(d, scope));
                    continue;
                };
                let h = b.field_handle();
                let mut fields: Vec<_> = [0, one, 0, 0, four, five, 0, 0, 0]
                    .into_iter()
                    .enumerate()
                    .map(|(i, v)| (h + i as u32 + 1, (v.to_le_bytes().to_vec(), 32)))
                    .collect();
                fields.extend([
                    (
                        h + 10,
                        BitWriter::new().bit(false).fstring(name).i32(0).finish(),
                    ),
                    (h + 13, code(grant as u8, 2)),
                    (h + 14, code(src as u8, 3)),
                ]);
                let (data, width) = element(0, &fields);
                let (cache, mut row) = source(b, &data, &members);
                row.bit_count = width;
                let values = d
                    .analytics(PacketSchema(&cache), &row, scope)
                    .unwrap()
                    .unwrap();
                let enabled = coverage.contains(d, scope);
                measured |= enabled;
                for (i, v) in values.iter().enumerate() {
                    let valid = match i {
                        1 => one != 0,
                        5 => five != 0,
                        9 => true,
                        10 => src != 0,
                        _ => false,
                    };
                    assert_eq!(v.label.is_some(), enabled && valid, "{version} {name} {i}");
                }
            }
        }
        assert!(measured);
    }
}

#[test]
fn a_tuning_storage_label_requires_all_companions_and_a_populated_slot() {
    let d = decoder("13.11");
    let b = binding("13.11", Scope::Main, 1374206702);
    let h = b.field_handle();
    let children = [
        (1, "AbilityTuningTag", 469025759),
        (2, "Type", 1038463158),
        (3, "BoolValue", 2934329932),
        (4, "IntValue", 1796445795),
        (5, "FloatValue", 2892091147),
        (6, "ClassValue", 542250176),
    ];
    for (raw, flag, i, f, g, expected) in [
        (0, 1, 0i32, 0f32, 0, Some("BoolValue")),
        (1, 0, 7, 0., 0, Some("IntValue")),
        (2, 0, 0, 0.125, 0, Some("FloatValue")),
        (3, 1, 0, 0., 129, Some("ClassValue")),
        (0, 0, 0, 0., 0, None),
        (2, 0, 0, -0., 0, None),
        (3, 1, 0, 0., 130, None),
        (1, 0, 1, 0.5, 0, None),
    ] {
        let fields = [
            (h + 1, code(2, 8)),
            (h + 2, code(raw, 3)),
            (h + 3, code(flag, 1)),
            (h + 4, (i.to_le_bytes().to_vec(), 32)),
            (h + 5, (f.to_le_bytes().to_vec(), 32)),
            (h + 6, BitWriter::new().int_packed(g).finish()),
        ];
        for (fields, label) in [(&fields[..], expected), (&fields[1..2], None)] {
            let (data, bits) = element(2, fields);
            let (c, mut row) = source(b, &data, &children);
            row.bit_count = bits;
            let samples = d
                .analytics(PacketSchema(&c), &row, Scope::Main)
                .unwrap()
                .unwrap();
            assert_eq!(samples.len(), 1);
            let item = &samples[0];
            assert_eq!(
                (item.metric, item.raw, item.label),
                (Metric::AbilityTuningType, raw.into(), label)
            );
        }
    }
}

#[test]
fn explicit_config_and_connection_zero_are_distinct_from_a_clear() {
    let d = decoder("13.11");
    for (root, relative, name, member, width) in [
        (2281685007, 1, "GameRuleBoolValues", 3120757323, 8),
        (1274837508, 1, "GameFeatureToggleValues", 3457469092, 8),
        (1349268968, 3, "ConnectionStatus", 2394924769, 3),
    ] {
        let b = binding("13.11", Scope::Main, root);
        for raw in 0..=4 {
            let (data, bits) = element(7, &[(b.field_handle() + relative, code(raw, width))]);
            let (c, mut row) = source(b, &data, &[(relative, name, member)]);
            row.bit_count = bits;
            let items = d
                .analytics(PacketSchema(&c), &row, Scope::Main)
                .unwrap()
                .unwrap();
            assert_eq!(items[0].indices.as_slice(), [7]);
            assert_eq!((items[0].raw, items[0].label), (raw.into(), None));
        }
        let (c, row) = source(b, &[0, 0], &[]);
        assert!(
            d.analytics(PacketSchema(&c), &row, Scope::Main)
                .unwrap()
                .unwrap()
                .is_empty()
        );
    }
}

#[test]
fn only_a_fresh_assignment_in_the_matching_owner_view_describes_status_four() {
    let d = decoder("13.11");
    let link = ControllerEvidence {
        assignment_ms: 100,
        view_owner_write_ms: 100,
        view_actor_net_guid: 4,
        slot: 2,
        matching_nonzero_views: 1,
        prior_matches: 0,
    };
    let mut receivers = 0;
    for scope in [Scope::Main, Scope::Checkpoint] {
        for b in d.array_bindings(1349268968, scope) {
            receivers += 1;
            let owner = b.receiver == crate::groups::OWNER_EXCLUSIVE_PLAYER_INFO;
            for raw in [1, 2, 3, 4, 7] {
                let (bits, width) = element(2, &[(b.field_handle() + 3, code(raw, 3))]);
                let (c, mut row) = source(b, &bits, &[(3, "ConnectionStatus", 2394924769)]);
                row.bit_count = width;
                row.time_ms = 100;
                let read = |facts| {
                    d.controller_status(PacketSchema(&c), &row, scope, facts)
                        .unwrap()
                        .unwrap()
                        .pop()
                        .unwrap()
                };
                let sample = read(link);
                assert_eq!(sample.raw, u32::from(raw));
                assert_eq!(
                    sample.label,
                    (scope == Scope::Main && owner && raw == 4).then_some("controller_assignment")
                );
                for bad in [
                    ControllerEvidence { slot: 0, ..link },
                    ControllerEvidence {
                        view_actor_net_guid: 6,
                        ..link
                    },
                    ControllerEvidence {
                        assignment_ms: 99,
                        ..link
                    },
                    ControllerEvidence {
                        view_owner_write_ms: 99,
                        ..link
                    },
                    ControllerEvidence {
                        matching_nonzero_views: 0,
                        ..link
                    },
                    ControllerEvidence {
                        matching_nonzero_views: 2,
                        ..link
                    },
                    ControllerEvidence {
                        prior_matches: 1,
                        ..link
                    },
                ] {
                    assert_eq!(read(bad).label, None);
                }
            }
        }
    }
    assert_eq!(receivers, 4);
}
