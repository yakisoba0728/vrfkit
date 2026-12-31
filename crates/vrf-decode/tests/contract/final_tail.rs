#![forbid(unsafe_code)]

use super::support::{Plan, registry, row};
use serde_json::{Value, json};
use vrf_decode::{
    BuildId, Catalog, Route,
    Scope::{self, Checkpoint, Main},
    wire::final_tail,
};
use vrf_records::{ActorRecord, FieldRecord, FieldValue, Registry};
use vrf_testkit::{
    BitBuf, BitWrite,
    effects::active,
    replication::{array, dense, guid, uint},
    schema::{Group, Guid, Snapshot},
};

const GAME: &str = "/Game/GameModes/Bomb/BombGameState.BombGameState_C";
const CACHE: &str = "/Game/GameModes/Bomb/BombGameState.BombGameState_C_ClassNetCache";
const POINT: &str = "MulticastReceivePlayerTemporaryDeathEvent_Point";
const BASE: &str = "MulticastReceivePlayerTemporaryDeathEvent_Base";

fn apply(
    version: &str,
    scope: Scope,
    reg: &Registry,
    actors: &[ActorRecord],
    rows: &mut [FieldRecord],
) {
    let original = rows.to_vec();
    let catalog = Catalog::new(BuildId::for_version(version).unwrap(), scope);
    final_tail::project(catalog, reg.packet_schema(), actors, rows);
    for (mut old, new) in original.into_iter().zip(rows) {
        if old.value.is_none() {
            old.value = new.value.clone();
        }
        assert!(old == *new, "only a vacant companion may change");
    }
}

fn text(r: &FieldRecord) -> Value {
    serde_json::from_str(r.value_str().unwrap()).unwrap()
}

fn component(mut r: FieldRecord) -> FieldRecord {
    r.object_net_guid = Some(68);
    r
}

#[test]
fn sparse_actor_edits_preserve_null_and_unresolved_references_without_linking_them() {
    let path = "/Script/ShooterGame.FiniteSpeedMovementComponent";
    let label = "RequestedIgnoreActors";
    let reg = registry(Snapshot {
        groups: vec![
            Group::new(1, path, 13)
                .field(4, label, 1063739204)
                .field(5, label, 3344674359),
        ],
        guids: vec![Guid::new(68, 66, "FiniteSpeedMovement")],
    });
    let make = |bits: &BitBuf| component(row(path, 4, label, 1063739204, bits));
    let edits = array(
        6,
        &[(1, vec![(5, guid(0))]), (5, vec![(5, guid(u32::MAX))])],
    );
    let mut longer = edits.clone();
    longer.push(false);
    let mut rows = [
        make(&edits),
        make(&longer),
        make(&dense(&[vec![(5, uint(1, 16))]])),
        make(&dense(&[vec![(5, guid(2)), (5, guid(4))]])),
        make(&array(
            3,
            &[(2, vec![(5, guid(2))]), (1, vec![(5, guid(4))])],
        )),
        make(&edits),
        make(&edits),
        make(&edits),
    ];
    rows[5].object_net_guid = Some(70);
    rows[6].compatible_checksum = Some(0);
    rows[7].value = FieldValue::I64(8);
    apply("13.11", Checkpoint, &reg, &[], &mut rows);
    assert!(rows[0].value.is_none());
    apply("13.11", Main, &reg, &[], &mut rows);
    assert_eq!(
        text(&rows[0]),
        json!({"capacity":6, "edits":[
            {"index":1,"members":[{"handle":5,"name":label,"value":0}]},
            {"index":5,"members":[{"handle":5,"name":label,"value":u32::MAX}]}
        ]})
    );
    assert!(rows[1..7].iter().all(|r| r.value.is_none()));
}

#[test]
fn slow_time_requires_the_measured_slot_and_member_spelling() {
    let reg = registry(Snapshot {
        groups: vec![
            Group::new(1, GAME, 142)
                .field(118, "SlowTimeRequests", 3189510968)
                .field(119, "TimeSlowGoal", 3168352887),
        ],
        ..Default::default()
    });
    let make = |data: &BitBuf| row(GAME, 118, "SlowTimeRequests", 3189510968, data);
    let mut rows = [make(&dense(&[])), make(&dense(&[vec![(119, uint(0, 32))]]))];
    apply("12.00", Main, &reg, &[], &mut rows);
    assert!(rows.iter().all(|r| r.value.is_none()));
    apply("13.11", Main, &reg, &[], &mut rows);
    assert_eq!(text(&rows[0]), json!({"capacity":0,"edits":[]}));
    assert!(rows[1].value.is_none());
}

#[test]
fn packet_budget_counts_records_and_prior_text_and_never_commits_a_prefix() {
    let label = "SlowTimeRequests";
    let reg = registry(Snapshot {
        groups: vec![Group::new(1, GAME, 142).field(118, label, 3189510968)],
        ..Default::default()
    });
    let empty = row(GAME, 118, label, 3189510968, &dense(&[]));
    let text = r#"{"capacity":0,"edits":[]}"#;
    let mut filler = row("", 0, "", 0, &vec![]);
    filler.group_path = "x".repeat(64 << 10).into();
    let first = 1016;
    let mut rows = vec![filler; first];
    rows[0].value = FieldValue::Str("prior".into());
    rows[0].group_path = "".into();
    rows.push(empty.clone());
    rows.push(empty);
    let used = rows.len() * size_of::<FieldRecord>()
        + rows.iter().map(FieldRecord::variable_bytes).sum::<usize>();
    // Reuse shared paths to exercise the full packet limit cheaply.
    rows[0].group_path = "x".repeat((64 << 20) - used - text.len()).into();
    apply("13.11", Main, &reg, &[], &mut rows);
    assert_eq!(rows[first].value_str(), Some(text));
    assert!(rows[first + 1].value.is_none());
    apply("13.11", Main, &reg, &[], &mut rows);
    assert!(rows[first + 1].value.is_none());
}

#[test]
fn assists_require_the_live_base_parameter_and_the_correct_layout() {
    let cache = "/Script/ShooterGame.DamageableComponent_ClassNetCache";
    let group = "/Script/ShooterGame.DamageableComponent:MulticastNotifyDamage_Base";
    let name = "MulticastNotifyDamage_Base.AssistsList";
    let live = |param, checksum| {
        registry(Snapshot {
            groups: vec![
                Group::new(1, cache, 6).field(0, "MulticastNotifyDamage_Base", 3601293819),
                Group::new(2, group, 36)
                    .field(25, param, 785905880)
                    .field(26, "AssistType", 3629164937)
                    .field(27, "Assister", checksum),
            ],
            guids: vec![Guid::new(68, 66, "DamageHandlerComponent")],
        })
    };
    let make = |kind, who| {
        let b = dense(&[vec![(26, uint(kind, 5)), (27, guid(who))]]);
        component(row(cache, 0, name, 785905880, &b))
    };
    let mut rows = [make(3, 140), make(0, 140), make(3, 141), make(3, 140)];
    *rows[3].raw_bits.as_mut().unwrap().last_mut().unwrap() |= 0x80;
    for reg in [
        live("bEquippableUsedInFocusMode", 2565130596),
        live("AssistsList", 1),
    ] {
        apply("11.08", Main, &reg, &[], &mut rows);
        assert!(rows.iter().all(|r| r.value.is_none()));
    }
    let reg = live("AssistsList", 2565130596);
    apply("13.11", Main, &reg, &[], &mut rows);
    assert!(rows.iter().all(|r| r.value.is_none()));
    apply("11.08", Main, &reg, &[], &mut rows);
    assert_eq!(
        text(&rows[0]),
        json!({"capacity":1,"edits":[{"index":0,"members":[
            {"handle":26,"name":"AssistType","value":3},{"handle":27,"name":"Assister","value":140}
        ]}]})
    );
    assert!(rows[1..].iter().all(|r| r.value.is_none()));
}

#[test]
fn subject_framing_emits_only_the_redaction_marker_in_both_streams() {
    let path = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C";
    let name = "BloomlineFlourishID";
    let reg = registry(Snapshot {
        groups: vec![Group::new(1, path, 215).field(27, name, 4121379640)],
        ..Default::default()
    });
    let mut b = vec![];
    b.i32(37);
    for i in 0..36 {
        b.u8(if matches!(i, 8 | 13 | 18 | 23) {
            b'-'
        } else {
            b'0'
        });
    }
    b.u8(0);
    for scope in [Main, Checkpoint] {
        let mut rows = vec![row(path, 27, name, 4121379640, &b); 7];
        rows[1].raw_bits.as_mut().unwrap()[0] -= 1;
        rows[2].raw_bits.as_mut().unwrap()[40] = 1;
        rows[3].raw_bits.as_mut().unwrap()[4] = 0;
        rows[4].raw_bits.as_mut().unwrap()[12] = b'0';
        rows[5].raw_bits.as_mut().unwrap().push(0);
        rows[5].bit_count += 8;
        rows[6].bit_count -= 1;
        apply("13.11", scope, &reg, &[], &mut rows);
        assert_eq!(rows[0].value_str(), Some(r#"{"redacted":true}"#));
        assert!(rows[1..].iter().all(|r| r.value.is_none()));
    }
}

#[test]
fn anonymous_component_properties_are_one_corroborated_opening_run() {
    let support = "/Script/ShooterGame.AresAbilitySystemComponent";
    let reg = registry(Snapshot {
        groups: vec![
            Group::new(1, support, 63)
                .field(11, "OwnerActor", 3069409379)
                .field(12, "AvatarActor", 1829222345)
                .field(54, "SpawnedAttributes", 3532347751)
                .field(55, "SpawnedAttributes", 3229084341)
                .field(61, "CachedAttributeSet", 3597239476),
        ],
        guids: vec![Guid::new(68, 200, "AbilitySystemComp")],
    });
    let make = |h, bits| {
        let mut r = component(row("AbilitySystemComp", h, "", 0, &bits));
        r.actor_net_guid = 200;
        r.compatible_checksum = None;
        r.field_name = None;
        r
    };
    let open = ActorRecord {
        event: "open",
        packet_id: 7,
        channel_index: 4,
        actor_net_guid: 200,
        time_ms: 4500,
        class_path: Some(
            "/Game/Characters/Nox/S0/Ability_Q/GameObject_Nox_Wall.GameObject_Nox_Wall_C".into(),
        ),
        ..Default::default()
    };
    for case in 0..8 {
        let mut actors = vec![open.clone()];
        let mut rows = [
            make(11, guid(200)),
            make(12, guid(200)),
            make(54, dense(&[vec![(55, guid(304))]])),
            make(61, guid(304)),
        ];
        match case {
            1 => actors[0].packet_id -= 1,
            2 => actors[0].class_path = None,
            3 => rows[1] = make(12, guid(302)),
            4 => rows[3] = make(61, guid(306)),
            5 => rows[2].channel_index += 1,
            6 => rows[1].value = FieldValue::I64(100),
            7 => actors.push(open.clone()),
            _ => {}
        }
        apply("12.08", Main, &reg, &actors, &mut rows);
        if case == 0 {
            assert_eq!(rows[0].value_i64(), Some(200));
            assert_eq!(rows[1].value_i64(), Some(200));
            assert_eq!(rows[3].value_i64(), Some(304));
            assert_eq!(
                text(&rows[2]),
                json!({"capacity":1, "edits":[{"index":0, "members":[
                    {"handle":55, "name":"SpawnedAttributes", "value":304}
                ]}]})
            );
        } else {
            assert!(rows[0].value.is_none() && rows[2].value.is_none() && rows[3].value.is_none());
        }
    }
}

#[test]
fn indexed_vectors_require_the_exact_parent_window_and_leave_parent_values_alone() {
    let mut plan = Plan::new(Route::ActiveEffects);
    plan.bound(68, 66, "EffectManager");
    plan.bound(501, 503, "TestAsset_C");
    plan.bound(503, 0, "/Game/Synthetic/TestAsset");
    plan.snapshot.groups[0].slots = 37;
    plan.snapshot.groups.push(
        Group::new(2, "NetworkGameplayTagNodeIndex", 6)
            .field(3, "FiringState.AmmoRemaining", 0)
            .field(4, "FXC.Direction", 0)
            .field(5, "FXC.Object", 0),
    );
    let reg = plan.live();
    for case in 0..6 {
        let mut fields = active(false, false);
        let vectors = &mut fields.iter_mut().find(|v| v.0 == 13).unwrap().1;
        if case == 1 {
            *vectors = dense(&[]);
        }
        let mut child = component(row(
            plan.source,
            13,
            "ServerActiveEffects[0].VectorValues",
            0,
            vectors,
        ));
        child.compatible_checksum = None;
        let mut parent = component(plan.field(&dense(&[fields])));
        match case {
            0 => parent.value = FieldValue::Str("prior".into()),
            2 => child.field_name = Some("ServerActiveEffects[1].VectorValues".into()),
            3 => child.raw_bits.as_mut().unwrap()[5] ^= 1,
            4 => parent.packet_id += 1,
            5 => parent.bit_count -= 1,
            _ => {}
        }
        let scope = if case == 1 { Checkpoint } else { Main };
        let mut rows = [child, parent];
        apply("13.11", scope, &reg, &[], &mut rows);
        match case {
            0 => {
                assert_eq!(rows[1].value_str(), Some("prior"));
                assert_eq!(
                    text(&rows[0]),
                    json!([{"tag":4,"value":{"x":0.125,"y":-0.0,"z":-1.5}}])
                );
            }
            1 => assert_eq!(rows[0].value_str(), Some("[]")),
            _ => assert!(rows[0].value.is_none()),
        }
    }
}

fn game_schema() -> Registry {
    let params = |name| format!("/Script/ShooterGame.ShooterGameState:{name}");
    registry(Snapshot {
        groups: vec![
            Group::new(1, CACHE, 36)
                .field(21, BASE, 3867273617)
                .field(22, POINT, 2563080754),
            Group::new(2, params(POINT), 40)
                .field(6, "EventInstigator", 1742375094)
                .field(7, "DamageCauser", 723458155),
            Group::new(3, params(BASE), 32).field(8, "DamageOrigin", 3682093735),
        ],
        ..Default::default()
    })
}

#[test]
fn point_arguments_are_minimal_unsigned_integers_with_no_target_requirement() {
    let first = |b| {
        row(
            CACHE,
            22,
            &format!("{POINT}.EventInstigator"),
            1742375094,
            &b,
        )
    };
    let second = |b| row(CACHE, 22, &format!("{POINT}.DamageCauser"), 723458155, &b);
    let mut rows = [
        first(guid(u32::MAX)),
        second(guid(123456)),
        first(uint(3, 16)),
        second(uint(4, 16)),
        first(guid(25)),
        second(guid(130)),
    ];
    rows[4].handle = 21;
    rows[5].object_net_guid = Some(68);
    apply("13.11", Main, &game_schema(), &[], &mut rows);
    assert_eq!(rows[0].value_i64(), Some(u32::MAX.into()));
    assert_eq!(rows[1].value_i64(), Some(123456));
    assert!(rows[2..].iter().all(|r| r.value.is_none()));
}

#[test]
fn packed_damage_origin_preserves_large_coordinates_and_checks_width_and_padding() {
    let make = |y, width, scale| {
        let mut b = vec![];
        b.vector_with_width([0, y, 0], width, scale);
        row(CACHE, 21, &format!("{BASE}.DamageOrigin"), 3682093735, &b)
    };
    let mut rows = [
        make(0, 1, true),
        make(-(1 << 44) - 1, 46, true),
        make(0, 2, true),
        make(0, 1, false),
        make(0, 1, true),
    ];
    rows[4].raw_bits.as_mut().unwrap()[1] |= 0x80;
    apply("13.11", Main, &game_schema(), &[], &mut rows);
    assert_eq!(rows[0].value_str(), Some("(0,0,0)"));
    assert_eq!(rows[1].value_str(), Some("(0,-175921860444.17,0)"));
    assert!(rows[2..].iter().all(|r| r.value.is_none()));
}

#[test]
fn patch_points_preserve_negative_zero_and_every_nonfinite_word_in_valid_json() {
    let path = "/Game/Characters/AggroBot/S0/Ability_4/Patch_Aggrobot_C_ExplodeyPatch.Patch_Aggrobot_C_ExplodeyPatch_C";
    let name = "Patch Locations_0";
    let reg = registry(Snapshot {
        groups: vec![
            Group::new(1, path, 36)
                .field(32, name, 3532098156)
                .field(33, name, 813012124),
        ],
        ..Default::default()
    });
    let mut finite = vec![];
    finite.f64(-0.).f64(0.125).f64(2.);
    let mut mixed = vec![];
    mixed.u64(0xfff0000000000037).f64(f64::INFINITY).f64(-7.5);
    let b = array(8, &[(0, vec![(33, finite)]), (7, vec![(33, mixed)])]);
    let mut rows = [
        row(path, 32, name, 3532098156, &b),
        row(
            path,
            32,
            name,
            3532098156,
            &dense(&[vec![(33, vec![false; 191])]]),
        ),
    ];
    apply("13.11", Main, &reg, &[], &mut rows);
    let a = text(&rows[0]);
    let first = &a["edits"][0]["members"][0]["value"];
    assert!(first[0].as_f64().unwrap().is_sign_negative());
    assert_eq!(first, &json!([-0.0, 0.125, 2.0]));
    assert_eq!(
        a["edits"][1]["members"][0]["value"],
        json!([
            {"nonfinite_bits":"0xfff0000000000037"}, {"nonfinite_bits":"0x7ff0000000000000"}, -7.5
        ])
    );
    assert!(rows[1].value.is_none());
}
