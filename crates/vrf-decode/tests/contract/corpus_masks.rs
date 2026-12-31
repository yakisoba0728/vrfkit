#![forbid(unsafe_code)]

use super::support::{Plan, registry, row};
use serde_json::{Value, json};
use vrf_decode::{
    BuildId, Catalog, Route,
    Scope::{self, Checkpoint, Main},
    wire::{PACKET_LIMIT, corpus_masks},
};
use vrf_records::{ActorRecord, FieldRecord, FieldValue, Registry};
use vrf_testkit::{
    BitWrite,
    replication::{array, dense, float, guid, uint},
    schema::{Group, Guid, Snapshot},
};

fn project(
    version: &str,
    scope: Scope,
    live: &Registry,
    actors: &[ActorRecord],
    fields: &mut [FieldRecord],
) {
    let old = fields.to_vec();
    let catalog = Catalog::new(BuildId::for_version(version).unwrap(), scope);
    corpus_masks::project(catalog, live.packet_schema(), actors, fields);
    for (mut prior, current) in old.into_iter().zip(fields) {
        if prior.value.is_none() {
            prior.value = current.value.clone();
        }
        assert_eq!(prior, *current);
    }
}

fn component(mut field: FieldRecord) -> FieldRecord {
    field.object_net_guid = Some(68);
    field
}

#[test]
fn readiness_needs_an_exact_bound_component_and_a_measured_stream() {
    let path = "/Script/ShooterGame.ReadyingStateComponent";
    let name = "EquipSpeedOverride";
    let crc = 2657460252;
    let schema = |owner, slots, label| {
        registry(Snapshot {
            groups: vec![Group::new(1, path, slots).field(4, name, crc)],
            guids: vec![Guid::new(68, owner, label)],
        })
    };
    let f = component(row(path, 4, name, crc, &uint(3, 3)));
    let live = schema(66, 6, "ReadyingState");
    let mut fields = vec![f.clone(); 10];
    fields[1].raw_bits.as_mut().unwrap()[0] |= 8;
    fields[2].bit_count = 4;
    fields[3].object_net_guid = None;
    fields[4].compatible_checksum = Some(crc + 1);
    fields[5].field_name = Some("EquipSpeed".into());
    fields[6].handle = 5;
    fields[7].raw_bits = None;
    fields[8].raw_bits.as_mut().unwrap().push(0);
    fields[9].value = FieldValue::I64(5);
    project("13.02", Checkpoint, &live, &[], &mut fields);
    assert_eq!(fields[0].value_i64(), Some(3));
    assert!(fields[1..9].iter().all(|r| r.value.is_none()));
    assert_eq!(fields[9].value_i64(), Some(5));
    for (scope, owner, slots, label) in [
        (Main, 66, 6, "ReadyingState"),
        (Checkpoint, 70, 6, "ReadyingState"),
        (Checkpoint, 66, 7, "ReadyingState"),
        (Checkpoint, 66, 6, "Trap"),
    ] {
        let mut fields = [f.clone()];
        project(
            "13.02",
            scope,
            &schema(owner, slots, label),
            &[],
            &mut fields,
        );
        assert!(fields[0].value.is_none());
    }
}

#[test]
fn transition_slots_shift_together_and_keep_the_original_code_width() {
    let path = "/Game/Characters/States/Contexts/EquipRequestTransitionContext.EquipRequestTransitionContext_C";
    for (version, other, start) in [("11.06", "13.11", 0), ("13.11", "11.06", 1)] {
        let live = registry(Snapshot {
            groups: vec![
                Group::new(1, path, start + 4)
                    .field(start, "EquipSpeed", 3720275287)
                    .field(start + 1, "TargetSlot", 1595458491),
            ],
            ..Default::default()
        });
        let speed = component(row(path, start, "EquipSpeed", 3720275287, &uint(1, 3)));
        let slot = component(row(path, start + 1, "TargetSlot", 1595458491, &uint(12, 8)));
        for scope in [Main, Checkpoint] {
            let mut fields = [speed.clone(), slot.clone(), slot.clone(), speed.clone()];
            fields[2].bit_count = 7;
            fields[3].object_net_guid = Some(67);
            project(other, scope, &live, &[], &mut fields);
            assert!(fields.iter().all(|r| r.value.is_none()));
            project(version, scope, &live, &[], &mut fields);
            assert_eq!(fields[0].value_i64(), Some(1));
            assert_eq!(fields[1].value_i64(), Some(12));
            assert!(fields[2..].iter().all(|r| r.value.is_none()));
        }
    }
}

#[test]
fn window_arguments_require_the_static_receiver_and_the_native_parameter_group() {
    let cache = "/Game/Interactable/WindowShield.WindowShield_C_ClassNetCache";
    let args = "/Game/Interactable/WindowShield.WindowShield_C:UpdateNavLinks";
    for (function, slots) in [(492391491, 3), (492391492, 3), (492391491, 4)] {
        let live = registry(Snapshot {
            groups: vec![
                Group::new(1, cache, 5).field(4, "UpdateNavLinks", function),
                Group::new(2, args, slots)
                    .field(0, "NewState", 3444119641)
                    .field(1, "OldState", 3282858577),
            ],
            ..Default::default()
        });
        let mut fields = [
            row(cache, 4, "UpdateNavLinks.NewState", 3444119641, &uint(1, 3)),
            row(cache, 4, "UpdateNavLinks.OldState", 3282858577, &uint(2, 3)),
        ];
        project("11.06", Main, &live, &[], &mut fields);
        assert!(fields.iter().all(|r| r.value.is_none()));
        for f in &mut fields {
            f.actor_net_guid = 65;
        }
        project("11.06", Checkpoint, &live, &[], &mut fields);
        assert!(fields.iter().all(|r| r.value.is_none()));
        project("11.06", Main, &live, &[], &mut fields);
        let valid = function == 492391491 && slots == 3;
        assert_eq!(fields[0].value_i64(), valid.then_some(1));
        assert_eq!(fields[1].value_i64(), valid.then_some(2));
    }
}

#[test]
fn rift_times_are_an_atomic_ordered_f64_pair() {
    let path = "/Game/Characters/Rift/Global/Comp_Rift_X_RiftTracker.Comp_Rift_X_RiftTracker_C_ClassNetCache";
    let args = "/Game/Characters/Rift/Global/Comp_Rift_X_RiftTracker.Comp_Rift_X_RiftTracker_C:MultiCastStartTimer";
    let live = registry(Snapshot {
        groups: vec![
            Group::new(1, path, 2).field(1, "MultiCastStartTimer", 2854659980),
            Group::new(2, args, 3)
                .field(0, "NewRefeshTime", 3019889415)
                .field(1, "TotalRefreshTime", 4007466311),
        ],
        guids: vec![Guid::new(68, 66, "Comp_Rift_X_RiftTracker")],
    });
    let time = 19.000000001_f64;
    let first = component(row(
        path,
        1,
        "MultiCastStartTimer.NewRefeshTime",
        3019889415,
        &uint(time.to_bits(), 64),
    ));
    let total = |v: f64| {
        component(row(
            path,
            1,
            "MultiCastStartTimer.TotalRefreshTime",
            4007466311,
            &uint(v.to_bits(), 64),
        ))
    };
    for case in 0..9 {
        let mut fields = vec![first.clone(), total(3.5)];
        match case {
            1 => fields.swap(0, 1),
            2 => fields[1].packet_id += 1,
            3 => fields[1].object_net_guid = Some(70),
            4 => fields[1].value = FieldValue::F64(1.),
            5 => fields[1] = total(f64::INFINITY),
            6 => fields[1] = total(-0.),
            7 => fields[0].bit_count -= 1,
            8 => fields.truncate(1),
            _ => {}
        }
        let expected = fields.clone();
        project("11.10", Main, &live, &[], &mut fields);
        if case == 0 {
            assert_eq!(fields[0].value_f64(), Some(time));
            assert_eq!(fields[1].value_f64(), Some(3.5));
        } else {
            assert_eq!(fields, expected);
        }
    }
}

#[test]
fn checkpoint_timer_needs_the_sentinel_and_an_unambiguous_local_open() {
    let path = "/Script/ShooterGame.SyncedTimerComponent";
    let live = registry(Snapshot {
        groups: vec![Group::new(1, path, 5).field(3, "NetExpireTime", 3801553272)],
        ..Default::default()
    });
    let actor = ActorRecord {
        time_ms: 4500,
        packet_id: 7,
        channel_index: 4,
        actor_net_guid: 66,
        event: "open",
        class_path: Some("/Game/Characters/Paprika/Paprika_PC.Paprika_PC_C".into()),
        ..Default::default()
    };
    for case in 0..7 {
        let mut actors = vec![actor.clone()];
        match case {
            1 => actors.clear(),
            2 => actors.push(actor.clone()),
            3 => actors[0].packet_id += 1,
            4 => actors[0].class_path = None,
            5 => actors[0].channel_index += 1,
            6 => actors[0].event = "close",
            _ => {}
        }
        let mut fields = [f32::MIN, 1., f32::NAN]
            .map(|v| component(row(path, 3, "NetExpireTime", 3801553272, &float(v))));
        project("13.11", Main, &live, &actors, &mut fields);
        assert!(fields.iter().all(|f| f.value.is_none()));
        project("13.11", Checkpoint, &live, &actors, &mut fields);
        assert_eq!(
            fields[0].value_f64(),
            (case == 0).then_some(f32::MIN.into())
        );
        assert!(fields[1..].iter().all(|f| f.value.is_none()));
    }
}

fn sections(version: &str, route: Route) -> (Plan, Vec<FieldRecord>) {
    let mut plan = Plan::for_version(version, route);
    let point = route == Route::TemporaryDeathPoint;
    let root = if version >= "13.10" { 12 } else { 11 };
    let expanded = point && root == 12;
    plan.snapshot.groups[0].slots = 36;
    plan.snapshot.groups[1].slots = root + if point { 28 } else { 20 };
    let mut edits = Vec::new();
    let mut children = Vec::new();
    for (i, (id, name)) in [
        (260, "ShieldDamageSection"),
        (262, "AttachedDamageSection"),
        (264, "HealthDamageSection"),
    ]
    .into_iter()
    .enumerate()
    {
        plan.bound(id, 104, name);
        let values = vec![
            (root + 1, guid(id)),
            (root + 2, float(-0.)),
            (root + 3, float(-20.5)),
            (root + 4, vec![true]),
        ];
        if expanded {
            for ((_, bits), (member, value)) in values.iter().zip([
                ("ChangedComponent", FieldValue::I64(id.into())),
                ("LifeResult", FieldValue::F64(-0.)),
                ("DeltaLife", FieldValue::F64(-20.5)),
                ("bAliveAfterChange", FieldValue::Bool(true)),
            ]) {
                let label = format!("{}.LifeChangeEvents[{i}].{member}", plan.root.name);
                let mut child = row(plan.source, plan.root.handle, &label, 0, bits);
                child.compatible_checksum = None;
                child.value = value;
                children.push(child);
            }
        }
        edits.push(values);
    }
    children.push(plan.arg(root, &dense(&edits)));
    (plan, children)
}

#[test]
fn life_companions_preserve_negative_zero_and_require_corresponding_point_children() {
    for (version, route) in [
        ("13.01", Route::TemporaryDeathBase),
        ("13.11", Route::TemporaryDeathBase),
        ("13.04", Route::TemporaryDeathPoint),
        ("13.10", Route::TemporaryDeathPoint),
    ] {
        let (mut plan, rows) = sections(version, route);
        let live = plan.live();
        let mut fields = rows.clone();
        project(version, Checkpoint, &live, &[], &mut fields);
        assert!(fields.last().unwrap().value.is_none());
        project(version, Main, &live, &[], &mut fields);
        let parent = fields.last().unwrap();
        let obj: Value = serde_json::from_str(parent.value_str().unwrap()).unwrap();
        assert_eq!(obj["capacity"], 3);
        assert_eq!(obj["edits"][2]["members"][0]["value"], 264);
        let result = &obj["edits"][0]["members"][1];
        assert_eq!(result["handle"], if version >= "13.10" { 14 } else { 13 });
        assert_eq!(
            result["value"].as_f64().unwrap().to_bits(),
            (-0_f64).to_bits()
        );
        if rows.len() > 1 {
            for case in 0..5 {
                let mut batch = rows.clone();
                match case {
                    0 => batch[1].value = FieldValue::F64(0.),
                    1 => batch[0].raw_bits.as_mut().unwrap()[0] ^= 2,
                    2 => batch[2].channel_index += 1,
                    3 => batch.swap(3, 4),
                    _ => {
                        batch.remove(0);
                    }
                }
                project(version, Main, &live, &[], &mut batch);
                assert!(batch.last().unwrap().value.is_none());
            }
        }
        plan.snapshot.guids.clear();
        let mut fields = rows;
        project(version, Main, &plan.live(), &[], &mut fields);
        assert!(fields.last().unwrap().value.is_none());
    }
}

#[test]
fn budget_is_shared_with_preexisting_values_and_prior_arrays() {
    let (plan, rows) = sections("13.01", Route::TemporaryDeathBase);
    let catalog = Catalog::new(plan.build, Main);
    let live = plan.live();
    let mut fields = vec![rows[0].clone(); 3];
    corpus_masks::project(catalog, live.packet_schema(), &[], &mut fields[..1]);
    let size = fields[0].value_str().unwrap().len();
    fields[0].value = FieldValue::None;
    let used = std::mem::size_of_val(fields.as_slice())
        + fields
            .iter()
            .map(FieldRecord::variable_bytes)
            .sum::<usize>();
    fields[0].value = FieldValue::Str("x".repeat(PACKET_LIMIT - used - size));
    corpus_masks::project(catalog, live.packet_schema(), &[], &mut fields);
    assert_eq!(fields[1].value_str().unwrap().len(), size);
    assert!(fields[2].value.is_none());
}

#[test]
fn observer_accepts_a_sparse_status_without_synthesizing_missing_subjects() {
    let path = "/Game/GameModes/Common/BaseObserverPlayerState.BaseObserverPlayerState_C";
    let root = "AllPlayersObfuscatedPlayerInformation";
    let schema = |crc| {
        registry(Snapshot {
            groups: vec![Group::new(1, path, 39).field(29, root, 1349268968).field(
                32,
                "ConnectionStatus",
                crc,
            )],
            ..Default::default()
        })
    };
    let frame = |capacity, n| {
        row(
            path,
            29,
            root,
            1349268968,
            &array(capacity, &[(4, vec![(32, uint(n, 3))])]),
        )
    };
    let live = schema(2394924769);
    let mut fields = [
        frame(11, 2),
        frame(11, 7),
        frame(10, 2),
        frame(11, 2),
        frame(11, 2),
    ];
    assert_eq!(fields[0].bit_count, 51);
    fields[3].raw_bits.as_mut().unwrap()[6] |= 0x80;
    fields[4].bit_count -= 1;
    project("13.04", Main, &live, &[], &mut fields);
    project("13.05", Checkpoint, &live, &[], &mut fields);
    project("13.04", Checkpoint, &schema(2394924770), &[], &mut fields);
    assert!(fields.iter().all(|f| f.value.is_none()));
    project("13.04", Checkpoint, &live, &[], &mut fields);
    assert!(fields[1..].iter().all(|f| f.value.is_none()));
    assert_eq!(
        serde_json::from_str::<Value>(fields[0].value_str().unwrap()).unwrap(),
        json!({"capacity":11,"edits":[{"index":4,"members":[{"handle":32,"name":"ConnectionStatus","value":2}]}]})
    );
}

#[test]
fn observer_subjects_are_exactly_framed_and_only_emit_a_redaction_marker() {
    let path = "/Game/GameModes/Common/BaseObserverPlayerState.BaseObserverPlayerState_C";
    let root = "AllPlayersObfuscatedPlayerInformation";
    let live = registry(Snapshot {
        groups: vec![
            Group::new(1, path, 39)
                .field(29, root, 1349268968)
                .field(30, "SubjectUniqueId", 436080552)
                .field(31, "bIsAfk", 2128726062)
                .field(32, "ConnectionStatus", 2394924769),
        ],
        ..Default::default()
    });
    let synthetic = [8, 4, 4, 4, 12].map(|width| "a".repeat(width)).join("-");
    let mut id = Vec::new();
    id.u8(248).fstring("Riot").fstring(&synthetic);
    assert_eq!(id.len(), 408);
    let frame = |subject| {
        let edits = [
            (1, vec![(30, id.clone())]),
            (7, vec![(30, subject), (31, vec![false]), (32, uint(2, 3))]),
        ];
        row(path, 29, root, 1349268968, &array(11, &edits))
    };
    let mut fields = vec![frame(id.clone()), frame(id[..407].to_vec())];
    for bit in [0, 8, 40, 80, 112, 176, 400] {
        let mut invalid = id.clone();
        invalid[bit] = !invalid[bit];
        fields.push(frame(invalid));
    }
    project("13.04", Checkpoint, &live, &[], &mut fields);
    let text = fields[0].value_str().unwrap();
    assert!(!text.contains(&synthetic));
    assert_eq!(text.matches(r#"{"redacted":true}"#).count(), 2);
    let value: Value = serde_json::from_str(text).unwrap();
    assert_eq!(
        value["edits"][1]["members"][0]["value"],
        json!({"redacted":true})
    );
    assert!(fields[1..].iter().all(|f| f.value.is_none()));
}

#[test]
fn regional_damage_uses_the_matching_native_layout_on_each_receiver() {
    let bomb = "/Game/GameModes/Bomb/BombGameState.BombGameState_C_ClassNetCache";
    let swift = "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/Swiftplay_EoRCredits_GameState.Swiftplay_EoRCredits_GameState_C_ClassNetCache";
    for (path, version, slot, base, point) in [
        (bomb, "12.00", 19, true, true),
        (bomb, "12.01", 19, false, true),
        (bomb, "13.06", 20, true, true),
        (swift, "13.04", 20, true, true),
        (swift, "13.10", 21, true, true),
        (swift, "china-13.11", 21, true, false),
    ] {
        for (suffix, h, root, crc, code, expected) in [
            ("Base", 21, 3867273617, 1114084337, 5, base),
            ("Point", 22, 2563080754, 603356211, 0, point),
        ] {
            let name = format!("MulticastReceivePlayerTemporaryDeathEvent_{suffix}");
            let params = format!("/Script/ShooterGame.ShooterGameState:{name}");
            let live = |offset| {
                registry(Snapshot {
                    groups: vec![
                        Group::new(1, path, 36).field(h, &name, root),
                        Group::new(2, &params, offset + if h == 21 { 11 } else { 19 }).field(
                            offset,
                            "RegionalDamage",
                            crc,
                        ),
                    ],
                    ..Default::default()
                })
            };
            let mut fields = [row(
                path,
                h,
                &format!("{name}.RegionalDamage"),
                crc,
                &uint(code, 8),
            )];
            project(version, Checkpoint, &live(slot), &[], &mut fields);
            project(version, Main, &live(slot - 1), &[], &mut fields);
            assert!(fields[0].value.is_none());
            project(version, Main, &live(slot), &[], &mut fields);
            assert_eq!(fields[0].value_i64(), expected.then_some(code as i64));
        }
    }
}

#[test]
fn swiftplay_references_require_minimal_dynamic_words_at_their_declared_slots() {
    let path = "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/Swiftplay_EoRCredits_GameState.Swiftplay_EoRCredits_GameState_C_ClassNetCache";
    let name = "MulticastReceivePlayerTemporaryDeathEvent_Point";
    let params = format!("/Script/ShooterGame.ShooterGameState:{name}");
    let live = registry(Snapshot {
        groups: vec![
            Group::new(1, path, 36).field(22, name, 2563080754),
            Group::new(2, params, 40)
                .field(6, "EventInstigator", 1742375094)
                .field(7, "DamageCauser", 723458155),
        ],
        ..Default::default()
    });
    for (member, crc, short, long, wrong) in [
        ("EventInstigator", 1742375094, 40, 256, 32768),
        ("DamageCauser", 723458155, 256, 32768, 40),
    ] {
        let make = |bits| row(path, 22, &format!("{name}.{member}"), crc, &bits);
        let mut fields = [short, long, wrong, 0, 257].map(|n| make(guid(n))).to_vec();
        fields.push(make(uint(81, 16)));
        project("13.10", Main, &live, &[], &mut fields);
        assert_eq!(fields[0].value_i64(), Some(short.into()));
        assert_eq!(fields[1].value_i64(), Some(long.into()));
        assert!(fields[2..].iter().all(|f| f.value.is_none()));
    }
}
