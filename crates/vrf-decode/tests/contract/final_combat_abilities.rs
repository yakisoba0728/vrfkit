#![forbid(unsafe_code)]

use super::support::{registry, row};
use serde_json::{Value, json};
use vrf_decode::{
    BuildId,
    Scope::{self, Checkpoint, Main},
    wire::final_combat_abilities::Projector,
};
use vrf_records::{
    ActorRecord, FieldRecord, FieldValue, Registry,
    UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME as WHOLE,
};
use vrf_testkit::{
    BitBuf, BitWrite,
    replication::{array, calls, dense, float, guid, layout, uint},
    schema::{Group, Guid, Snapshot},
};

const BOMB: &str = "/Game/GameModes/Bomb/BombGameState.BombGameState_C";
const ACTORS: &str = "/Script/ShooterGame.ActorListTransitionContext";
const MAP: &str = "/Game/Characters/States/StateComponent_RangeLimited_MultiMapTargeting.StateComponent_RangeLimited_MultiMapTargeting_C";
const NATIVE: &str = "/Script/ShooterGame.MapTargetingStateComponent";
const SMOKE: &str = "/Game/Characters/Smonk/S0/Ability_E/MapTargetSmoke/Ability_Smonk_E_MapTargetSmokeV2.Ability_Smonk_E_MapTargetSmokeV2_C";
const MULTI: &str = "MulticastRespondToValidMapClick";
const SINGLE: &str = "MulticastRespondToValidSingleMapClick";
const TIMER: &str = "/Script/ShooterGame.SyncedTimerComponent";
const OMIT: &str = "MulticastSetTimerDuration";

fn projector(version: &str, scope: Scope) -> Projector {
    Projector::new(BuildId::for_version(version).unwrap(), scope)
}

fn actor(class: &str) -> ActorRecord {
    ActorRecord {
        event: "open",
        packet_id: 7,
        time_ms: 4500,
        channel_index: 4,
        actor_net_guid: 66,
        class_path: Some(class.into()),
        ..Default::default()
    }
}

fn component(name: &str, groups: Vec<Group>) -> Registry {
    registry(Snapshot {
        groups,
        guids: vec![Guid::new(68, 66, name)],
    })
}

fn object(mut field: FieldRecord) -> FieldRecord {
    field.object_net_guid = Some(68);
    field
}

fn opaque(path: &str, handle: u32, bits: &BitBuf) -> FieldRecord {
    let mut f = object(row(path, handle, "", 0, bits));
    f.field_name = (handle == u32::MAX).then(|| WHOLE.into());
    f.compatible_checksum = None;
    f
}

fn child(parent: &FieldRecord, label: &str, bits: &BitBuf, value: FieldValue) -> FieldRecord {
    let mut field = row(&parent.group_path, parent.handle, label, 0, bits);
    field.object_net_guid = parent.object_net_guid;
    field.compatible_checksum = None;
    field.value = value;
    field
}

fn vector(xyz: [f64; 3]) -> BitBuf {
    xyz.into_iter()
        .flat_map(|n| uint(n.to_bits(), 64))
        .collect()
}

fn json(row: &FieldRecord) -> Value {
    serde_json::from_str(row.value_str().expect("projection")).unwrap()
}

fn project(version: &str, scope: Scope, schema: &Registry, class: &str, rows: &mut [FieldRecord]) {
    let original = rows.to_vec();
    projector(version, scope).packet(schema, &[actor(class)], rows);
    // All source columns survive even when the reader refuses a row.
    for (before, after) in original.iter().zip(rows) {
        let mut copy = after.clone();
        if before.value.is_none() {
            copy.value = FieldValue::None;
        }
        assert_eq!(*before, copy);
    }
}

#[test]
fn life_delta_requires_all_children_in_wire_order_with_bitwise_values() {
    let group = "/Script/ShooterGame.DamageableComponent_ClassNetCache";
    let label = "MulticastNotifyHeal.LifeChangeBySection";
    let live = component(
        "DamageHandlerComponent",
        vec![
            Group::new(1, group, 9).field(6, "MulticastNotifyHeal", 791426194),
            Group::new(
                2,
                "/Script/ShooterGame.DamageableComponent:MulticastNotifyHeal",
                11,
            )
            .field(1, "LifeChangeBySection", 163390906)
            .field(2, "ChangedComponent", 432306714)
            .field(3, "LifeResult", 1180204994)
            .field(4, "DeltaLife", 3211876783)
            .field(5, "bAliveAfterChange", 2136162893),
        ],
    );
    let values = vec![
        (2, guid(514)),
        (3, float(11.25)),
        (4, float(-0.)),
        (5, vec![true]),
    ];
    let parent = object(row(
        group,
        6,
        label,
        163390906,
        &dense(std::slice::from_ref(&values)),
    ));
    let mut source = Vec::new();
    for ((_, bits), (name, value)) in values.iter().zip([
        ("ChangedComponent", FieldValue::I64(514)),
        ("LifeResult", FieldValue::F64(11.25)),
        ("DeltaLife", FieldValue::F64(-0.)),
        ("bAliveAfterChange", FieldValue::Bool(true)),
    ]) {
        source.push(child(&parent, &format!("{label}[0].{name}"), bits, value));
    }
    source.push(parent);
    let mut good = source.clone();
    project("13.11", Main, &live, "TestActor", &mut good);
    assert_eq!(
        json(&good[4]),
        json!({"capacity":1,"edits":[{"index":0,"members":[
            {"handle":2,"name":"ChangedComponent","value":514},
            {"handle":3,"name":"LifeResult","value":11.25},
            {"handle":4,"name":"DeltaLife","value":-0.0},
            {"handle":5,"name":"bAliveAfterChange","value":true}
        ]}]})
    );
    assert!(
        json(&good[4])["edits"][0]["members"][2]["value"]
            .as_f64()
            .unwrap()
            .is_sign_negative()
    );
    for fault in 0..10 {
        let mut bad = source.clone();
        match fault {
            0 => bad[2].value = FieldValue::F64(0.),
            1 => bad[1].raw_bits.as_mut().unwrap()[0] ^= 1,
            2 => bad[0].object_net_guid = Some(70),
            3 => bad[1].channel_index = 5,
            4 => bad[3].raw_bits.as_mut().unwrap()[0] |= 2,
            5 => bad[4].compatible_checksum = Some(0),
            6 => bad.swap(1, 2),
            7 => {
                bad.remove(0);
            }
            8 => bad.insert(0, source[0].clone()),
            _ => bad[4].value = FieldValue::I64(42),
        }
        let old = bad.clone();
        projector("13.11", Main).packet(&live, &[actor("TestActor")], &mut bad);
        assert_eq!(bad, old, "fault {fault}");
    }
}

#[test]
fn temporary_death_uses_the_inherited_parameter_and_its_build_specific_root() {
    let name = "MulticastReceivePlayerTemporaryDeathEvent_Point";
    let cache = format!("{BOMB}_ClassNetCache");
    for (version, root) in [("13.08", 11), ("13.10", 12)] {
        let params = format!("/Script/ShooterGame.ShooterGameState:{name}");
        let tables = registry(Snapshot {
            groups: vec![
                Group::new(1, &cache, 36).field(22, name, 2563080754),
                Group::new(2, params, 28 + root)
                    .field(root, "LifeChangeEvents", 1586954979)
                    .field(root + 1, "ChangedComponent", 2985638132)
                    .field(root + 2, "LifeResult", 2384793873)
                    .field(root + 3, "DeltaLife", 1890135745)
                    .field(root + 4, "bAliveAfterChange", 592661714),
            ],
            ..Default::default()
        });
        let members = vec![
            (root + 1, guid(68)),
            (root + 2, float(0.)),
            (root + 3, float(-65.)),
            (root + 4, vec![false]),
        ];
        let label = format!("{name}.LifeChangeEvents");
        let parent = row(
            &cache,
            22,
            &label,
            1586954979,
            &dense(std::slice::from_ref(&members)),
        );
        let mut fields = vec![parent.clone()];
        project(version, Main, &tables, BOMB, &mut fields);
        if root == 12 {
            assert!(fields[0].value.is_none());
            fields.clear();
            for ((_, bits), (key, v)) in members.iter().zip([
                ("ChangedComponent", FieldValue::I64(68)),
                ("LifeResult", FieldValue::F64(0.)),
                ("DeltaLife", FieldValue::F64(-65.)),
                ("bAliveAfterChange", FieldValue::Bool(false)),
            ]) {
                fields.push(child(&parent, &format!("{label}[0].{key}"), bits, v));
            }
            fields.push(parent);
            project(version, Main, &tables, BOMB, &mut fields);
        }
        assert_eq!(
            json(fields.last().unwrap())["edits"][0]["members"][1]["handle"],
            root + 2
        );
    }
}

#[test]
fn reference_edits_keep_sparse_indices_nulls_and_clears() {
    let attributes = "/Script/ShooterGame.AresAbilitySystemComponent";
    for (version, path, name, slots, h, crc, nested) in [
        ("11.06", ACTORS, "Actors", 4, 0, 898531397, 4246115841),
        ("13.11", ACTORS, "Actors", 5, 1, 898531397, 4246115841),
        (
            "13.11",
            attributes,
            "SpawnedAttributes",
            63,
            54,
            3532347751,
            3229084341,
        ),
    ] {
        let tables_for = |checksum| {
            registry(Snapshot {
                groups: vec![Group::new(1, path, slots).field(h, name, crc).field(
                    h + 1,
                    name,
                    checksum,
                )],
                guids: if path == ACTORS {
                    vec![]
                } else {
                    vec![Guid::new(68, 66, "AresAbilitySystem")]
                },
            })
        };
        let tables = tables_for(nested);
        let bits = array(
            3,
            &[(1, vec![(h + 1, guid(0))]), (2, vec![(h + 1, guid(65536))])],
        );
        let parent = object(row(path, h, name, crc, &bits));
        let leaf = |index, n| {
            let mut item = child(
                &parent,
                &format!("{name}[{index}].{name}"),
                &guid(n),
                FieldValue::I64(n.into()),
            );
            item.handle = h + 1;
            item
        };
        let mut run = [leaf(1, 0), leaf(2, 65536), parent.clone()];
        project(version, Checkpoint, &tables, "Actor", &mut run);
        assert_eq!(
            json(&run[2]),
            json!({"capacity":3,"edits":[
                {"index":1,"members":[{"handle":h+1,"name":name,"value":0}]},
                {"index":2,"members":[{"handle":h+1,"name":name,"value":65536}]}
            ]})
        );
        if path == ACTORS {
            let clear = object(row(path, h, name, crc, &dense(&[])));
            let mut padded = clear.clone();
            padded.raw_bits.as_mut().unwrap().push(0);
            padded.bit_count += 8;
            let mut run = [clear, padded];
            project(version, Main, &tables, "Actor", &mut run);
            assert_eq!(json(&run[0]), json!({"capacity":0,"edits":[]}));
            assert!(run[1].value.is_none());
            let wrong = tables_for(nested + 1);
            let mut clear = [object(row(path, h, name, crc, &dense(&[])))];
            project(version, Main, &wrong, "Actor", &mut clear);
            assert!(clear[0].value.is_none());
        }
    }
}

fn targeting(slots: u32, selector: u32, mapped: bool) -> Registry {
    let cache = Group::cache(1, MAP, slots)
        .field(0, "ClientMapClosed", 1788383080)
        .field(selector, MULTI, 963423239);
    let mut groups = vec![
        if slots == 12 {
            cache.field(4, SINGLE, 3690958569)
        } else {
            cache
        },
        Group::new(2, format!("{NATIVE}:{MULTI}"), 4)
            .field(0, "WorldLocation", 2052180909)
            .field(1, "WorldLocation", 3965480401),
        Group::new(3, format!("{NATIVE}:{SINGLE}"), 2).field(0, "ClickedLocation", 975869058),
    ];
    if mapped {
        groups.push(Group::cache(4, NATIVE, 12));
    }
    component("MapTargetingState", groups)
}

#[test]
fn all_click_widths_and_only_the_assigned_shared_commands() {
    let point = vector([1.25, -0., -5.]);
    for (version, slots, selector) in [("11.06", 6, 2), ("13.11", 12, 3)] {
        let live = targeting(slots, selector, false);
        for n in 1..=2 {
            let points = dense(&vec![vec![(1, point.clone())]; n]);
            let body = layout(&[(0, points)]);
            let envelope = calls(slots, &[(selector, body.clone())]);
            assert_eq!(envelope.len(), if slots == 6 { 67 } else { 69 } + 232 * n);
            let mut field = opaque("MapTargetingState", u32::MAX, &envelope);
            project(
                version,
                Main,
                &live,
                SMOKE,
                std::slice::from_mut(&mut field),
            );
            let answer =
                json!({"method":MULTI,"arguments":{"WorldLocation":vec![[1.25,-0.,-5.];n]}});
            assert_eq!(json(&field), answer);
            if slots == 12 && n == 1 {
                let native = targeting(12, 3, true);
                let mut field = opaque(&format!("{NATIVE}_ClassNetCache"), 3, &body);
                assert_eq!(field.bit_count, 281);
                project(
                    "12.07",
                    Main,
                    &native,
                    SMOKE,
                    std::slice::from_mut(&mut field),
                );
                assert_eq!(json(&field), answer);
            }
            for len in 0..envelope.len() {
                let mut short = opaque("MapTargetingState", u32::MAX, &envelope[..len].to_vec());
                projector(version, Main).packet(
                    &live,
                    &[actor(SMOKE)],
                    std::slice::from_mut(&mut short),
                );
                assert!(short.value.is_none(), "accepted prefix {len}");
            }
        }
        let close = calls(slots, &[(0, vec![])]);
        let mut reserved = [opaque("MapTargetingState", u32::MAX, &close)];
        project(version, Main, &live, SMOKE, &mut reserved);
        assert!(reserved[0].value.is_none());
        if slots == 12 {
            let single = calls(slots, &[(4, layout(&[(0, point.clone())]))]);
            let mut good = [opaque("MapTargetingState", u32::MAX, &single)];
            project(version, Main, &live, SMOKE, &mut good);
            assert_eq!(good[0].bit_count, 244);
            assert_eq!(
                json(&good[0]),
                json!({"method":SINGLE,"arguments":{"ClickedLocation":[1.25,-0.,-5.]}})
            );
        }
    }
}

#[test]
fn click_parent_checks_the_child_vector_and_path_retains_the_complete_triple() {
    let path = format!("{NATIVE}_ClassNetCache");
    let tables = component(
        "MapTargetingState",
        vec![
            Group::cache(1, NATIVE, 12).field(3, MULTI, 963423239),
            Group::new(2, format!("{NATIVE}:{MULTI}"), 4)
                .field(0, "WorldLocation", 2052180909)
                .field(1, "WorldLocation", 3965480401),
        ],
    );
    let label = format!("{MULTI}.WorldLocation");
    let point = vector([1., -0., 2.]);
    let parent = object(row(
        &path,
        3,
        &label,
        2052180909,
        &dense(&[vec![(1, point.clone())]]),
    ));
    let point_label = format!("{label}[0].WorldLocation");
    let mut fields = [
        child(
            &parent,
            &point_label,
            &point,
            FieldValue::Str("(1,-0,2)".into()),
        ),
        parent.clone(),
        child(
            &parent,
            &point_label,
            &point,
            FieldValue::Str("(1,0,2)".into()),
        ),
        parent,
    ];
    project("13.11", Main, &tables, SMOKE, &mut fields);
    assert_eq!(
        json(&fields[1])["edits"][0]["members"][0]["value"],
        json!([1., -0., 2.])
    );
    assert!(fields[3].value.is_none());

    let class = "/Game/Characters/Cashew/S0/Ability_E/AIPawn_Cashew_E_SeekingTargetMissile.AIPawn_Cashew_E_SeekingTargetMissile_C";
    let label = "CurrentPathPoints";
    let live = registry(Snapshot {
        groups: vec![
            Group::new(1, class, 68)
                .field(62, label, 1988749543)
                .field(63, label, 2806934028),
        ],
        ..Default::default()
    });
    let path = |v| {
        row(
            class,
            62,
            label,
            1988749543,
            &dense(&vec![vec![(63, v)]; 5]),
        )
    };
    let mut points = [path(point), path(vector([1., f64::INFINITY, 2.]))];
    project("13.11", Main, &live, class, &mut points);
    assert_eq!(
        json(&points[0])["edits"][4]["members"][0]["value"],
        json!([1., -0., 2.])
    );
    assert!(points[1].value.is_none());
}

fn timer(name: &str) -> Registry {
    component(
        name,
        vec![
            Group::cache(1, TIMER, 3)
                .field(0, "MulticastSetNetExpireTime", 3142790753)
                .field(1, OMIT, 223095281)
                .field(2, "MulticastStopTimer", 3257744030),
            Group::new(2, format!("{TIMER}:MulticastSetNetExpireTime"), 2).field(
                0,
                "NewNetExpireTime",
                1476346269,
            ),
            Group::new(3, format!("{TIMER}:{OMIT}"), 2).field(0, "NewDuration", 4069010149),
        ],
    )
}

fn command(name: &str, slot: u32, body: BitBuf) -> FieldRecord {
    opaque(name, u32::MAX, &calls(3, &[(slot, body)]))
}

#[test]
fn zero_body_omitted_parameter_and_explicit_value_are_distinct() {
    let iris =
        "/Game/Characters/Iris/S0/Ability_E/GameObject_Iris_E_Smoke.GameObject_Iris_E_Smoke_C";
    let rift = "/Game/Characters/Rift/S0/Ability_E/GameObject_Rift_E_SmokeZone.GameObject_Rift_E_SmokeZone_C";
    let name = "ExpandTimer";
    let tables = timer(name);
    let mut explicit = [
        command(name, 0, layout(&[(0, float(30.5))])),
        command(name, 1, layout(&[(0, float(1.25))])),
        command(name, 1, layout(&[(0, float(0.))])),
        command(name, 1, layout(&[])),
    ];
    project("13.11", Main, &tables, iris, &mut explicit);
    assert_eq!(
        json(&explicit[0]),
        json!({"method":"MulticastSetNetExpireTime","arguments":{"NewNetExpireTime":30.5}})
    );
    assert_eq!(
        json(&explicit[1]),
        json!({"method":OMIT,"arguments":{"NewDuration":1.25}})
    );
    assert!(explicit[2..].iter().all(|r| r.value.is_none()));
    let mut omitted = [command(name, 1, layout(&[])), command(name, 1, vec![])];
    project("13.11", Main, &tables, rift, &mut omitted);
    assert_eq!(omitted[0].bit_count, 18);
    assert_eq!(
        json(&omitted[0]),
        json!({"method":OMIT,"omitted":true,"arguments":{}})
    );
    assert!(omitted[1].value.is_none());
    let name = "BeforePostRoundTransitionSyncTimer";
    let mut signal = [command(name, 2, vec![]), command(name, 2, layout(&[]))];
    project("13.11", Main, &timer(name), BOMB, &mut signal);
    assert_eq!(
        json(&signal[0]),
        json!({"method":"MulticastStopTimer","arguments":{}})
    );
    assert!(signal[1].value.is_none());
}

#[test]
fn trap_requires_the_supporting_state_declaration_and_the_receiver_code_domain() {
    let receiver = "TrapComp";
    let class =
        "/Game/Characters/Nox/S0/Ability_Q/GameObject_Nox_WallTrap.GameObject_Nox_WallTrap_C";
    let base = "/Script/ShooterGame.TrapComponent";
    let name = "MulticastTransitionToState";
    let cache = Group::cache(1, base, 1).field(0, name, 1108685700);
    let params = Group::new(2, format!("{base}:{name}"), 2).field(0, "NewState", 1194457553);
    let groups = vec![cache, params];
    let mut full = groups.clone();
    full.push(Group::new(3, base, 4).field(2, "AuthCurrentState", 419838340));
    let call = |n| {
        opaque(
            receiver,
            u32::MAX,
            &calls(1, &[(0, layout(&[(0, uint(n, 3))]))]),
        )
    };
    let mut unsupported = [call(3)];
    project(
        "13.11",
        Main,
        &component(receiver, groups),
        class,
        &mut unsupported,
    );
    assert!(unsupported[0].value.is_none());
    let mut run = [call(3), call(6)];
    project("13.11", Main, &component(receiver, full), class, &mut run);
    assert_eq!(
        json(&run[0]),
        json!({"method":name,"arguments":{"NewState":3}})
    );
    assert!(run[1].value.is_none());
}

#[test]
fn reset_requires_a_live_receiver_and_strict_packet_order() {
    let name = "BoostStateMachine";
    let class = "/Game/Characters/Wushu/S0/Ability_Q/Ability_Wushu_Q_CycloneBoost.Ability_Wushu_Q_CycloneBoost_C";
    let live = component(
        name,
        vec![
            Group::cache(1, "/Script/ShooterGame.EquippableStateMachineComponent", 1).field(
                0,
                "ClientResetStateMachine",
                248682106,
            ),
        ],
    );
    let field = opaque(name, u32::MAX, &calls(1, &[(0, vec![])]));
    let mut conflict = [field.clone()];
    projector("13.11", Main).packet(&live, &[actor(BOMB), actor(class)], &mut conflict);
    assert!(conflict[0].value.is_none());
    let mut reader = projector("13.11", Main);
    let mut open = actor(class);
    reader.packet(&live, &[open.clone()], &mut []);
    let mut fields = [field.clone()];
    fields[0].packet_id = 8;
    open.event = "dormant";
    open.packet_id = 8;
    reader.packet(&live, &[open], &mut fields);
    assert_eq!(
        json(&fields[0]),
        json!({"method":"ClientResetStateMachine","arguments":{}})
    );
    fields[0] = field.clone();
    fields[0].packet_id = 9;
    reader.packet(&live, &[], &mut fields);
    assert!(fields[0].value.is_none());
    for scope in [Main, Checkpoint] {
        let mut reader = projector("13.11", scope);
        let mut rows = [field.clone()];
        reader.packet(&live, &[actor(BOMB)], &mut rows);
        assert!(rows[0].value.is_none());
        reader.packet(&live, &[actor(class)], &mut rows);
        assert!(rows[0].value.is_none());
    }
}

#[test]
fn omitted_methods_require_nine_zero_bits_a_live_declaration_and_the_right_actor() {
    let clip = "/Game/Characters/Wushu/S0/Ability_X/Comp_Wushu_X_DaggerResource.Comp_Wushu_X_DaggerResource_C";
    let owner = "/Game/Characters/Wushu/S0/Ability_X/Ability_Wushu_X_Dagger_Production.Ability_Wushu_X_Dagger_Production_C";
    let patch = "/Game/Characters/Thorne/S0/Ability_4/Patch_Thorne_4_SlowField_Production.Patch_Thorne_4_SlowField_Production_C";
    let pawn = "/Game/Characters/Wushu/Wushu_PC.Wushu_PC_C";
    for (source, class, slots, name, crc) in [
        (clip, owner, 1, "Multicast Update Daggers", 3553583047),
        (patch, patch, 4, "CallPlayerMovingInSlowField", 3422081457),
        (pawn, pawn, 1, "UpdateHalosEvent", 30883245),
    ] {
        let live = |checksum| {
            component(
                "Comp_Wushu_X_DaggerResource",
                vec![Group::cache(1, source, slots).field(0, name, checksum)],
            )
        };
        let registry = live(crc);
        let omitted = |bits| {
            let mut f = row(&format!("{source}_ClassNetCache"), 0, name, 0, &bits);
            f.compatible_checksum = None;
            if source == clip {
                f.object_net_guid = Some(68);
            }
            f
        };
        let original = omitted(layout(&[]));
        let mut run = [
            original.clone(),
            omitted(uint(1, 9)),
            omitted(uint(0, 8)),
            omitted(uint(0, 10)),
            original.clone(),
        ];
        run[4].raw_bits.as_mut().unwrap()[1] |= 0x80;
        project("13.11", Main, &registry, class, &mut run);
        assert_eq!(
            json(&run[0]),
            json!({"method":name,"omitted":true,"arguments":{}})
        );
        assert!(run[1..].iter().all(|r| r.value.is_none()));
        for (version, scope, context, checksum) in [
            ("13.11", Main, BOMB, crc),
            ("13.11", Main, class, crc + 1),
            ("13.11", Checkpoint, class, crc),
        ] {
            let mut run = [original.clone()];
            project(version, scope, &live(checksum), context, &mut run);
            assert!(run[0].value.is_none());
        }
    }
}

#[test]
fn armor_life_is_a_finite_checkpoint_scalar_with_two_supporting_declarations() {
    let native = "/Script/ShooterGame.AttachedDamageSectionComponent";
    let basic = "/Game/Gear/BasicArmorAttachedDamageSection.BasicArmorAttachedDamageSection_C";
    let class = "/Game/Gear/LightArmorItem.LightArmorItem_C";
    let armor = |slots, crc| {
        component(
            "AttachedDamageSection",
            vec![
                Group::new(1, native, slots).field(2, "bAlive", 622178691),
                Group::new(2, basic, 7).field(3, "Life", crc),
            ],
        )
    };
    let live = armor(7, 962760191);
    let valid = opaque(native, 3, &float(13.25));
    let mut rows = [
        valid.clone(),
        opaque(native, 3, &float(-1.)),
        opaque(native, 3, &float(f32::NAN)),
        opaque(native, 3, &uint(13, 31)),
        opaque(native, 5, &guid(68)),
    ];
    project("13.11", Checkpoint, &live, class, &mut rows);
    assert_eq!(rows[0].value_f64(), Some(13.25));
    assert!(rows[1..].iter().all(|r| r.value.is_none()));
    for (scope, slots, crc) in [
        (Main, 7, 962760191),
        (Checkpoint, 7, 1),
        (Checkpoint, 8, 962760191),
    ] {
        let mut fields = [valid.clone()];
        project("13.11", scope, &armor(slots, crc), class, &mut fields);
        assert!(fields[0].value.is_none());
    }
}

#[test]
fn animated_zoom_is_an_unsigned_two_bit_code_and_does_not_claim_multiplier_rows() {
    let class = "/Game/Characters/Stealth/S0/Ability_E/Ability_Stealth_E_Teleport.Ability_Stealth_E_Teleport_C";
    let animated = "/Script/ShooterGame.AnimatedZoomComponent";
    let zoom = "/Script/ShooterGame.ZoomMultiplierComponent";
    let current = Group::new(1, animated, 12)
        .field(9, "CooldownOption", 4213044345)
        .field(10, "TransitionState", 3908566806);
    let live = component(
        "AnimatedZoom",
        vec![
            current.clone(),
            Group::new(2, zoom, 12).field(10, "TransitionState", 3908566806),
        ],
    );
    let code = |v, w| object(row(animated, 9, "CooldownOption", 4213044345, &uint(v, w)));
    let transition = |path| object(row(path, 10, "TransitionState", 3908566806, &uint(2, 2)));
    let mut rows = [
        code(1, 2),
        transition(animated),
        code(1, 1),
        code(2, 2),
        code(1, 2),
        transition(zoom),
    ];
    rows[4].raw_bits.as_mut().unwrap()[0] |= 4;
    project("13.11", Main, &live, class, &mut rows);
    assert_eq!(rows[0].value_i64(), Some(1));
    assert_eq!(rows[1].value_i64(), Some(2));
    assert!(rows[2..].iter().all(|r| r.value.is_none()));
    let mut unsupported = [transition(animated)];
    project(
        "13.11",
        Main,
        &component("AnimatedZoom", vec![current]),
        class,
        &mut unsupported,
    );
    assert!(unsupported[0].value.is_none());
}

#[test]
fn anonymous_context_preserves_cursor_extremes_and_rejects_spoofed_owners() {
    let name = "MapTargetingState";
    let declaration = Group::new(1, MAP, 5).field(2, "CursorWorldLocation", 3280594315);
    let live = component(name, vec![declaration.clone()]);
    let point = [-16_777_221.125, -0., f64::from_bits(1)];
    let cursor = opaque(name, 2, &vector(point));
    let mut rows = [cursor.clone(), opaque(name, 2, &vector([f64::NAN, 1., 2.]))];
    project("13.11", Checkpoint, &live, SMOKE, &mut rows);
    let xyz: Vec<u64> = rows[0]
        .value_str()
        .unwrap()
        .trim_matches(['(', ')'])
        .split(',')
        .map(|n| n.parse::<f64>().unwrap().to_bits())
        .collect();
    assert_eq!(xyz, point.map(f64::to_bits));
    assert!(rows[1].value.is_none());
    let conflict = component(
        name,
        vec![
            declaration,
            Group::new(2, NATIVE, 5).field(2, "CursorWorldLocation", 3280594315),
        ],
    );
    for (schema, class) in [(&conflict, SMOKE), (&live, BOMB)] {
        let mut rows = [cursor.clone()];
        project("13.11", Main, schema, class, &mut rows);
        assert!(rows[0].value.is_none());
    }

    let marker = "Usable_FakeRift";
    let class =
        "/Game/Characters/Rift/S0/Ability_X/GameObject_Rift_X_Markers.GameObject_Rift_X_Markers_C";
    let live = component(
        marker,
        vec![
            Group::new(1, "/Script/ShooterGame.UsableComponent", 9).field(
                1,
                "bIsActive",
                2967469237,
            ),
        ],
    );
    let mut rows = [
        opaque(marker, 1, &vec![true]),
        opaque(marker, 1, &vec![false]),
        opaque(marker, 2, &vec![true]),
    ];
    project("13.11", Main, &live, class, &mut rows);
    assert_eq!(rows[0].value_bool(), Some(true));
    assert!(rows[1..].iter().all(|r| r.value.is_none()));
}

#[test]
fn subequippable_requires_exact_reference_width_and_the_measured_q_or_x_actor() {
    let name = "Comp_Equippable_Subequippable";
    let support =
        "/Game/Characters/Components/Comp_Ability_Subequippable.Comp_Ability_Subequippable_C";
    let q =
        "/Game/Characters/Deadeye/S0/Ability_Q/Ability_Deadeye_Q_Pistol.Ability_Deadeye_Q_Pistol_C";
    let x = "/Game/Characters/Deadeye/S0/Ability_X/Ability_Deadeye_X_Giantslayer_Prototype_DanPrototype.Ability_Deadeye_X_Giantslayer_Prototype_DanPrototype_C";
    let live = component(
        name,
        vec![Group::new(1, support, 4).field(2, "Subequippable", 3069725431)],
    );
    let field = |id| opaque(name, 2, &guid(id));
    for class in [q, x] {
        let mut nonminimal = vec![];
        nonminimal.uint(1, 8).uint(0, 8);
        let mut rows = [
            field(0),
            field(640),
            field(32768),
            field(641),
            field(68),
            opaque(name, 2, &nonminimal),
        ];
        project("13.04", Main, &live, class, &mut rows);
        assert_eq!(
            rows[..3]
                .iter()
                .map(FieldRecord::value_i64)
                .collect::<Vec<_>>(),
            [Some(0), Some(640), Some(32768)]
        );
        assert!(rows[3..].iter().all(|r| r.value.is_none()));
    }
    let mut invalid = [field(0)];
    project("13.01", Main, &live, x, &mut invalid);
    assert!(invalid[0].value.is_none());
    let mut saved = [field(0), field(32768)];
    project("13.04", Checkpoint, &live, q, &mut saved);
    assert_eq!(saved[0].value_i64(), Some(0));
    assert!(saved[1].value.is_none());
}

#[test]
fn nav_mesh_cursor_and_checkpoint_timer_require_exact_stream_and_owner() {
    let nav = "/Game/Characters/States/ChooseMapLocationOnNavMesh_StateComponent.ChooseMapLocationOnNavMesh_StateComponent_C";
    let teleport = "/Game/Characters/Wraith/S0/Ability_X/Ability_Wraith_X_GlobalTeleport.Ability_Wraith_X_GlobalTeleport_C";
    let live = component(
        "ChooseTeleportSpot_StateComponent",
        vec![Group::new(1, nav, 5).field(2, "CursorWorldLocation", 3280594315)],
    );
    let mut rowset = [object(row(
        nav,
        2,
        "CursorWorldLocation",
        3280594315,
        &vector([0.5, 2., -0.]),
    ))];
    project("13.11", Main, &live, teleport, &mut rowset);
    assert_eq!(rowset[0].value_str(), Some("(0.5,2,-0)"));
    let class = "/Game/Characters/Paprika/Paprika_PC.Paprika_PC_C";
    let timers = registry(Snapshot {
        groups: vec![
            Group::new(1, TIMER, 5)
                .field(2, "TimerDuration", 1418206952)
                .field(3, "NetExpireTime", 3801553272),
        ],
        ..Default::default()
    });
    let mut rows = [
        object(row(TIMER, 2, "TimerDuration", 1418206952, &float(0.25))),
        object(row(TIMER, 3, "NetExpireTime", 3801553272, &float(12.75))),
    ];
    project("13.11", Main, &timers, class, &mut rows);
    assert!(rows.iter().all(|r| r.value.is_none()));
    project("13.11", Checkpoint, &timers, class, &mut rows);
    assert_eq!(rows[0].value_f64(), Some(0.25));
    assert_eq!(rows[1].value_f64(), Some(12.75));
}

#[test]
fn string_budget_charges_all_existing_rows_and_successful_companions_only() {
    let name = "BeforePostRoundTransitionSyncTimer";
    let tables = timer(name);
    let call = command(name, 2, vec![]);
    let mut standalone = [call.clone()];
    project("13.11", Main, &tables, BOMB, &mut standalone);
    let bytes = standalone[0].value_str().unwrap().len();
    let mut filler = call.clone();
    filler.group_path = "X".repeat(1 << 20).into();
    let mut rows = vec![filler; 63];
    rows.extend([call.clone(), call.clone()]);
    let size = |r: &FieldRecord| size_of::<FieldRecord>() + r.variable_bytes();
    let spare = (64 << 20) - rows.iter().map(size).sum::<usize>();
    rows[0].value = FieldValue::Str("a".repeat(spare - bytes));
    projector("13.11", Main).packet(&tables, &[actor(BOMB)], &mut rows);
    assert_eq!(rows[63], standalone[0]);
    assert_eq!(rows[64], call);
    assert_eq!(rows.iter().map(size).sum::<usize>(), 64 << 20);
}
