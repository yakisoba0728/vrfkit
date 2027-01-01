#![forbid(unsafe_code)]

use vrf_game::statuses::{self, StatusCategory, StatusPhase};
use vrf_testkit::{
    Build, Replay,
    actor::{Actor, Spawn},
    frame::Frame,
    replication::{layout, uint},
    schema::{Group, Guid, Snapshot},
};

const PLASMA: &str = "/Game/Gear/PlasmaArmor/PlasmaArmorItem.PlasmaArmorItem_C";

fn regen(build: Build, shift: u32, checksum: u32) -> Vec<u8> {
    let slots = 7 + shift;
    let (package, leaf) = PLASMA.rsplit_once('.').unwrap();
    let schema = Snapshot {
        guids: vec![
            Guid::new(3, 0, package),
            Guid::new(5, 3, format!("Default__{leaf}")),
        ],
        groups: vec![
            Group::cache(1, PLASMA, slots)
                .field(shift, "ForceRegenPoolUpdate", 755830517)
                .field(shift + 2, "MulticastRegenEnd", 2315597037)
                .field(shift + 3, "MulticastRegenStart", checksum)
                .field(shift + 4, "MulticastShieldDepleted", 3928193208),
            Group::new(2, format!("{PLASMA}:ForceRegenPoolUpdate"), 2).field(
                0,
                "RegenPool",
                3985044800,
            ),
        ],
    };
    let actor = Actor::new(build, 2, 8);
    let spawn = Spawn {
        archetype: 5,
        ..Spawn::default()
    };
    let first = actor.calls(
        slots,
        &[
            (shift + 4, vec![]),
            (shift + 3, vec![]),
            (shift, layout(&[(0, uint(22.5f64.to_bits(), 64))])),
        ],
    );
    let last = actor.calls(slots, &[(shift + 2, vec![]), (shift + 3, vec![])]);
    let mut frames = Frame::new(1.)
        .schema(&schema)
        .bunch(actor.open(Some(spawn), &first))
        .encode();
    frames.extend(Frame::new(2.5).bunch(actor.update(last)).encode());
    let mut replay = Replay::stored(build);
    replay.data(0, 2500, &frames);
    replay.finish()
}

#[test]
fn plasma_slots_pair_only_explicit_endpoints() {
    for (build, shift) in [(Build::V1106, 0), (Build::V1311, 1)] {
        let bytes = regen(build, shift, 3631489947);
        let report = statuses::read_statuses(&bytes).unwrap();
        assert_eq!(
            statuses::read_statuses_reader(std::io::Cursor::new(&bytes)).unwrap(),
            report
        );
        assert_eq!(
            report
                .events
                .iter()
                .map(|e| e.kind_label)
                .collect::<Vec<_>>(),
            [
                "shield_depleted",
                "regen_start",
                "regen_pool_update",
                "regen_end",
                "regen_start"
            ]
        );
        assert_eq!(report.events[2].magnitude, Some(22.5));
        assert_eq!(report.events[1].phase, StatusPhase::Start);
        assert_eq!(report.events[1].source_actor_guid, Some(8));
        assert_eq!(report.events[1].target_player, None);
        assert_eq!(report.counts[&StatusCategory::RegenShield], 5);
        assert_eq!(report.intervals.len(), 1);
        let interval = &report.intervals[0];
        assert_eq!(
            (
                interval.start_event,
                interval.end_event,
                interval.duration_ms
            ),
            (1, 3, 1500)
        );
        assert!(report.to_json().contains("\"magnitude\":22.5"));
        assert!(report.to_json().ends_with('\n'));
    }
}

#[test]
fn incorrect_rpc_signature_never_opens_a_window() {
    let bytes = regen(Build::V1311, 1, 1);
    let report = statuses::read_statuses(&bytes).unwrap();
    assert!(report.events.iter().all(|e| e.phase != StatusPhase::Start));
    assert!(report.intervals.is_empty());
}

#[test]
fn regen_does_not_bridge_a_detached_item() {
    use vrf_testkit::{
        actor::Target,
        replication::{calls, guid},
    };
    let build = Build::V1311;
    let actor = Actor::new(build, 2, 8);
    let (package, leaf) = PLASMA.rsplit_once('.').unwrap();
    let schema = Snapshot {
        guids: vec![
            Guid::new(3, 0, package),
            Guid::new(5, 3, format!("Default__{leaf}")),
            Guid::new(10, 8, "AttachedDamageSection"),
            Guid::new(202, 200, "DamageHandlerComponent"),
        ],
        groups: vec![
            Group::cache(1, PLASMA, 8)
                .field(3, "MulticastRegenEnd", 2315597037)
                .field(4, "MulticastRegenStart", 3631489947),
            Group::cache(
                2,
                "/Game/Gear/BasicArmorAttachedDamageSection.BasicArmorAttachedDamageSection_C",
                3,
            )
            .field(0, "MulticastClearDamageOwner", 3028079814)
            .field(1, "MulticastSetNewDamageOwner", 3554924304),
            Group::new(
                3,
                "/Script/ShooterGame.AttachedDamageSectionComponent:MulticastSetNewDamageOwner",
                2,
            )
            .field(0, "NewDamageOwner", 860202361),
        ],
    };
    let owner = layout(&[(0, guid(202))]);
    let mut blocks = actor.block(Target::Stable(10), false, &calls(3, &[(1, owner.clone())]));
    blocks.extend(actor.calls(8, &[(4, vec![])]));
    blocks.extend(actor.block(
        Target::Stable(10),
        false,
        &calls(3, &[(0, vec![]), (1, owner)]),
    ));
    blocks.extend(actor.calls(8, &[(3, vec![])]));
    let frame = Frame::new(1.)
        .schema(&schema)
        .bunch(actor.open(
            Some(Spawn {
                archetype: 5,
                ..Spawn::default()
            }),
            &blocks,
        ))
        .encode();
    let mut replay = Replay::stored(build);
    replay.data(0, 1000, &frame);
    let report = statuses::read_statuses(&replay.finish()).unwrap();
    assert_eq!(
        report
            .events
            .iter()
            .map(|e| e.kind_label)
            .collect::<Vec<_>>(),
        [
            "shield_attach",
            "regen_start",
            "shield_clear",
            "shield_attach",
            "regen_end"
        ]
    );
    assert!(
        report
            .events
            .iter()
            .all(|e| e.target_actor_guid == Some(200))
    );
    assert!(report.intervals.is_empty());
}

#[test]
fn team_recon_tracks_targets_through_sparse_writes_and_compaction() {
    use vrf_testkit::{
        actor::Target,
        event::EventKind::RoundStarted,
        replication::{array, dense, guid},
    };
    for (build, slot) in [(Build::V1110, 5), (Build::V1202, 7), (Build::V1311, 8)] {
        let path = "/Script/ShooterGame.TeamReconInfoComponent";
        let group = Group::new(1, path, slot + 1).field(slot, "LastRevealSource", 1149564893);
        let group = if slot == 5 {
            group
                .field(2, "DebuffRevealedCharacters", 1116004336)
                .field(3, "DebuffRevealedCharacters", 3321705276)
        } else {
            let actors = group
                .field(2, "DebuffRevealedActors", 2379429788)
                .field(3, "102", 2286676846)
                .field(4, "ExpectedEndTime", 2625935103)
                .field(5, "bIsInfiniteDuration", 577402843);
            if slot == 8 {
                actors.field(6, "RevealInstigatorTeam", 3708232683)
            } else {
                actors
            }
        };
        let schema = Snapshot {
            guids: vec![
                Guid::new(3, 0, "/Game/GameModes/Bomb/BombGameState"),
                Guid::new(5, 3, "Default__BombGameState_C"),
                Guid::new(10, 8, "TeamReconInfoComponent"),
            ],
            groups: vec![group],
        };
        let actor = Actor::new(build, 2, 8);
        let target = |id| vec![(3, guid(id))];
        let mut frames = vec![];
        for (index, values) in [
            vec![(2, dense(&[target(200), target(202)])), (slot, guid(300))],
            vec![(2, array(3, &[(2, target(204))]))],
            vec![(2, dense(&[target(204)])), (slot, guid(0))],
            vec![(2, array(0, &[]))],
            // A refused duplicate must not link the old list to the clear.
            vec![(2, dense(&[target(208)]))],
            vec![(2, dense(&[target(208), target(208)]))],
            vec![(2, array(0, &[]))],
            // The clear occurs at the next round's first millisecond.
            vec![(2, dense(&[target(210)]))],
            vec![(2, array(0, &[]))],
        ]
        .into_iter()
        .enumerate()
        {
            let block = actor.block(Target::Stable(10), true, &layout(&values));
            let mut frame = Frame::new(index as f32 + 1.);
            frames.extend(
                if index == 0 {
                    frame.schema(&schema).bunch(actor.open(
                        Some(Spawn {
                            archetype: 5,
                            ..Spawn::default()
                        }),
                        &block,
                    ))
                } else {
                    frame.bunch(actor.update(block))
                }
                .encode(),
            );
        }
        let mut replay = Replay::stored(build);
        replay
            .data(0, 9000, &frames)
            .event(&RoundStarted(0).at(500))
            .event(&RoundStarted(1).at(9000));
        let report = statuses::read_statuses(&replay.finish()).unwrap();
        assert_eq!(report.events.len(), 12);
        assert_eq!(report.events[2].kind_label, "last_reveal_source");
        assert_eq!(report.events[2].source_actor_guid, Some(300));
        assert_eq!(report.events[6].phase, StatusPhase::Update);
        assert_eq!(report.events[7].kind_label, "reveal_source_clear");
        assert_eq!(report.events[9].target_actor_guid, Some(208));
        assert_eq!(report.events[10].target_actor_guid, Some(210));
        assert_eq!(report.events[10].round_number, Some(0));
        assert_eq!(report.events[11].round_number, Some(1));
        assert_eq!(report.intervals.len(), 3);
        for (i, interval) in report.intervals.iter().enumerate() {
            let start = &report.events[interval.start_event];
            let end = &report.events[interval.end_event];
            assert_eq!(start.target_actor_guid, Some(200 + 2 * i as u32));
            assert_eq!(start.target_actor_guid, end.target_actor_guid);
            assert_eq!(interval.duration_ms, 2000);
        }
    }
}

#[test]
fn packetless_measured_builds_are_empty_and_invalid_input_fails() {
    for &build in Build::ALL {
        let bytes = Replay::new(build).finish();
        assert_eq!(
            statuses::read_statuses(&bytes).unwrap().to_json(),
            "{\"counts\":{},\"events\":[],\"intervals\":[]}\n"
        );
    }
    assert!(statuses::read_statuses(&[]).is_err());
}

#[test]
fn effect_windows_are_component_local_and_refusals_break_continuity() {
    use super::support::{PLAYER, count, field, open, reference, schema, spawned, summary};
    use vrf_decode::{
        Observation, Route, Value,
        gameplay_effects::{Window, decode},
        wire::{self, GameplayEffectSource},
    };
    use vrf_engine::{ReplayEvent, ReplayRecords};
    use vrf_game::classes::Agent;
    use vrf_records::NetGuidRecord;
    use vrf_testkit::{BitWrite, gameplay_effects as sample};
    let class = Agent::Thorne.character_class();
    let name = "Default__Debuff_Thorne_SlowField_C";
    let registry = schema(&Snapshot {
        guids: vec![Guid::new(301, 0, name)],
        groups: vec![
            Group::new(1, PLAYER, 199).field(198, "SpawnedCharacter", 1_413_303_948),
            Group::new(2, class, 15).field(14, "PlayerState", 3_964_024_390),
        ],
    });
    let mut builder = statuses::Builder::default();
    let routes = builder.requirements().routes();
    let mut replay = summary(routes);
    replay.net_guids.push(NetGuidRecord {
        net_guid: 301,
        path: name.into(),
        outer_net_guid: None,
    });
    builder
        .observe(&ReplayEvent::Metadata(&replay.metadata))
        .unwrap();
    let (raw, bits) = sample::body(&sample::fields()).finish();
    let template = decode(&raw, bits, Window::Body).unwrap();
    let actors = [
        open(2, PLAYER),
        open(4, class),
        open(6, PLAYER),
        open(8, class),
    ];
    for (packet, (component, key, delete, refused)) in [
        (10, 1, false, false),
        (12, 1, false, false),
        (10, 2, false, false),
        (12, 2, false, true),
        (10, 3, true, false),
        (12, 3, true, false),
    ]
    .into_iter()
    .enumerate()
    {
        let mut fields = Vec::new();
        if packet == 0 {
            for (state, pawn) in [(2, 4), (6, 8)] {
                fields.push(spawned(state, pawn));
                fields.push(reference(
                    field(pawn, class, 14, "PlayerState", 3_964_024_390),
                    state,
                ));
            }
        }
        let mut row = field(
            4,
            "/Script/ShooterGame.AresAbilitySystemComponent_ClassNetCache",
            1,
            "ActiveGameplayEffects",
            0,
        );
        row.compatible_checksum = None;
        row.object_net_guid = Some(component);
        row.time_ms = 500 + packet as u32 * 100;
        row.packet_id = packet as u32;
        row.raw_bits = Some(raw.clone().into());
        row.bit_count = bits;
        let i = fields.len();
        fields.push(row);
        let mut delta = template.clone();
        delta.header.base_replication_key = key - 1;
        delta.header.array_replication_key = key;
        delta.changed_items[0].context.source_net_guid = Some(8);
        delta.changed_items[0].evaluated_magnitudes = vec![0.5];
        if delete {
            delta.deleted_replication_ids = vec![delta.changed_items[0].replication_id];
            delta.header.num_changed = 0;
            delta.changed_items.clear();
        } else {
            delta.header.num_deletes = 0;
            delta.deleted_replication_ids.clear();
        }
        let obs = [Observation {
            route: Route::GameplayEffects,
            fields: i..i + 1,
            value: if refused {
                Err(wire::Error::Declaration)
            } else {
                Ok(Value::GameplayEffects {
                    source: GameplayEffectSource::Named,
                    delta: Box::new(delta),
                })
            },
        }];
        let opens = if packet == 0 { actors.as_slice() } else { &[] };
        builder
            .observe(&ReplayEvent::Records(ReplayRecords {
                actors: opens,
                fields: &fields,
                schema: registry.packet_schema(),
                wire_routes: routes,
                wire_values: Some(&obs),
                ..Default::default()
            }))
            .unwrap();
        count(&mut replay, &fields, opens, &obs);
    }
    let report = builder.finish(&replay).unwrap();
    assert_eq!(report.counts[&StatusCategory::Slow], 4);
    assert_eq!(report.events[2].phase, StatusPhase::Update);
    assert_eq!(report.events[2].magnitude, Some(0.5));
    assert_eq!(report.events[3].magnitude, None);
    assert_eq!(report.intervals.len(), 1);
    let interval = &report.intervals[0];
    assert_eq!(
        (
            interval.duration_ms,
            interval.start_event,
            interval.end_event
        ),
        (400, 0, 3)
    );
    assert_eq!(
        (interval.target_player, interval.source_player),
        (Some(2), Some(6))
    );
}

#[test]
fn sonar_notifications_retain_each_explicit_target_and_omitted_calls() {
    use vrf_testkit::replication::{dense, guid};
    let class = "/Game/Characters/Cashew/S0/Ability_4/GameObject_Cashew_4_SonarPing.GameObject_Cashew_4_SonarPing_C";
    let (package, leaf) = class.rsplit_once('.').unwrap();
    let name = "Trigger HUD Notification";
    let schema = Snapshot {
        guids: vec![
            Guid::new(3, 0, package),
            Guid::new(5, 3, format!("Default__{leaf}")),
        ],
        groups: vec![
            Group::cache(1, class, 1).field(0, name, 3_864_287_998),
            Group::new(2, format!("{class}:{name}"), 4)
                .field(0, "TrackedShooterCharacters", 702_533_744)
                .field(1, "TrackedShooterCharacters", 1_694_660_694),
        ],
    };
    let actor = Actor::new(Build::V1311, 2, 8);
    let targets = dense(&[vec![(1, guid(20))], vec![(1, guid(22))]]);
    let calls = actor.calls(1, &[(0, layout(&[(0, targets)])), (0, layout(&[]))]);
    let frame = Frame::new(1.)
        .schema(&schema)
        .bunch(actor.open(
            Some(Spawn {
                archetype: 5,
                ..Spawn::default()
            }),
            &calls,
        ))
        .encode();
    let mut replay = Replay::stored(Build::V1311);
    replay.data(0, 1000, &frame);
    let report = statuses::read_statuses(&replay.finish()).unwrap();
    assert_eq!(
        report
            .events
            .iter()
            .map(|e| e.target_actor_guid)
            .collect::<Vec<_>>(),
        [Some(20), Some(22), None]
    );
    assert!(report.events.iter().all(|e| e.kind_label == "sonar_ping"
        && e.source_actor_guid == Some(8)
        && e.target_player.is_none()));
    assert!(report.intervals.is_empty());
}

#[test]
fn section_owner_distinguishes_health_from_overheal() {
    use vrf_testkit::{
        actor::Target,
        replication::{calls, dense, float, guid},
    };
    let class = vrf_game::classes::Agent::Vampire.character_class();
    let (package, leaf) = class.rsplit_once('.').unwrap();
    let schema = Snapshot {
        guids: vec![
            Guid::new(3, 0, package),
            Guid::new(5, 3, format!("Default__{leaf}")),
            Guid::new(10, 8, "DamageHandlerComponent"),
            Guid::new(12, 8, "HealthDamageSection"),
            Guid::new(14, 8, "DamageSection_Vampire_Q_BloodArmor"),
        ],
        groups: vec![
            Group::cache(1, "/Script/ShooterGame.DamageableComponent", 9).field(
                6,
                "MulticastNotifyHeal",
                791426194,
            ),
            Group::new(
                2,
                "/Script/ShooterGame.DamageableComponent:MulticastNotifyHeal",
                11,
            )
            .field(0, "HealTaken", 1894010429)
            .field(1, "LifeChangeBySection", 163390906)
            .field(2, "ChangedComponent", 432306714)
            .field(3, "LifeResult", 1180204994)
            .field(4, "DeltaLife", 3211876783)
            .field(5, "bAliveAfterChange", 2136162893)
            .field(7, "EventInstigator", 3087885251)
            .field(8, "EventInstigatorPawn", 3901949544)
            .field(9, "HealCauser", 546618027),
        ],
    };
    let actor = Actor::new(Build::V1311, 2, 8);
    let entries = [(12, 100., 4.), (14, 2., 2.)].map(|(section, level, amount)| {
        let edit = dense(&[vec![
            (2, guid(section)),
            (3, float(level)),
            (4, float(amount)),
            (5, vec![true]),
        ]]);
        (
            6,
            layout(&[
                (0, float(amount)),
                (1, edit),
                (7, guid(16)),
                (8, guid(8)),
                (9, guid(18)),
            ]),
        )
    });
    let block = actor.block(Target::Stable(10), false, &calls(9, &entries));
    let frame = Frame::new(1.)
        .schema(&schema)
        .bunch(actor.open(
            Some(Spawn {
                archetype: 5,
                ..Spawn::default()
            }),
            &block,
        ))
        .encode();
    let mut replay = Replay::stored(Build::V1311);
    replay.data(0, 1000, &frame);
    let report = statuses::read_statuses(&replay.finish()).unwrap();
    assert_eq!(
        report
            .events
            .iter()
            .map(|e| (e.kind_label, e.magnitude))
            .collect::<Vec<_>>(),
        [
            ("heal", Some(4.)),
            ("blood_armor", Some(2.)),
            ("overheal", Some(2.))
        ]
    );
    assert_eq!(report.events[0].source_actor_guid, Some(8));
    assert!(report.intervals.is_empty());
}
