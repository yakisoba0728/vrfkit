#![forbid(unsafe_code)]

use super::{
    instances::{opaque, opening},
    support::registry,
};
use serde_json::{Value, json};
use vrf_decode::{
    BuildId,
    Scope::{self, Checkpoint, Main},
    wire::corpus_world_instances::Projector,
};
use vrf_records::{FieldRecord, FieldValue, Registry};
use vrf_testkit::{
    BitBuf, BitWrite,
    replication::{array, calls, dense, float, guid, layout, uint},
    schema::{Group, Guid, Snapshot},
};

const MESH: &str = "StaticMeshActor_UAID_00000000000000000A_0000000001";
const SHOOTABLE: &str = "RespawningPlummetShootable3_UAID_00000000000000000B_0000000002";
const CLASS: &str =
    "/Game/Environment/Plummet/Blueprints/RespawningPlummetShootable.RespawningPlummetShootable_C";
const JOURNAL: &str = "/Game/GameObjects/InteractiveObjects/BP_Journal.BP_Journal_C";
const TABLET: &str = "/Game/GameObjects/InteractiveObjects/BP_Journal_Tablet.BP_Journal_Tablet_C";
const BOMB: &str = "/Game/GameModes/Bomb/BombDestination.BombDestination_C";
const TIMER: &str = "/Script/ShooterGame.SyncedTimerComponent";
const HAT: &str = "/Game/Characters/Gumshoe/S0/Ability_X/GameObject_Gumshoe_X_InterrogateHat.GameObject_Gumshoe_X_InterrogateHat_C";

fn projector(version: &str, scope: Scope) -> Projector {
    Projector::new(BuildId::for_version(version).unwrap(), scope)
}

fn placed(name: &str, handle: u32, bits: &BitBuf) -> FieldRecord {
    let mut r = opaque(name, handle, bits);
    r.actor_net_guid = 101;
    r
}

fn level(name: &str, world: &str, groups: Vec<Group>) -> Snapshot {
    let map = world.split('_').next().unwrap();
    Snapshot {
        groups,
        guids: vec![
            Guid::new(101, 103, name),
            Guid::new(103, 105, "PersistentLevel"),
            Guid::new(105, 107, world),
            Guid::new(107, 0, format!("/Game/Maps/{map}/{world}")),
        ],
    }
}

fn project(
    version: &str,
    scope: Scope,
    reg: &Registry,
    rows: &mut [FieldRecord],
    class: Option<&str>,
) {
    let before = rows.to_vec();
    projector(version, scope).packet(reg.packet_schema(), &[opening(&rows[0], class)], rows);
    for (mut original, after) in before.into_iter().zip(rows) {
        if original.value.is_none() {
            original.value = after.value.clone();
        }
        assert_eq!(original, *after);
    }
}

fn parsed(r: &FieldRecord) -> Value {
    serde_json::from_str(r.value_str().unwrap()).unwrap()
}

fn roles(g: Group) -> Group {
    g.field(3, "216", 4109980037).field(12, "215", 1710918439)
}

fn shootable() -> Group {
    roles(Group::new(1, CLASS, 20))
        .field(16, "Wires", 2412573141)
        .field(17, "Wires", 2457482947)
}

#[test]
fn paired_role_evidence_is_atomic_and_placement_specific() {
    for (version, name, world, group) in [
        ("13.05", MESH, "Plummet_Gameplay", shootable()),
        (
            "11.08",
            "LiveStory_Email_3",
            "Rook_LiveStory_Permanent",
            roles(Group::new(1, JOURNAL, 19)),
        ),
    ] {
        let setup = level(name, world, vec![group]);
        let reg = registry(setup.clone());
        let pair = [placed(name, 3, &uint(1, 3)), placed(name, 12, &uint(3, 3))];
        for scope in [Main, Checkpoint] {
            let mut rows = pair.clone();
            project(version, scope, &reg, &mut rows, None);
            assert_eq!(rows[0].value, FieldValue::I64(1));
            assert_eq!(rows[1].value, FieldValue::I64(3));
        }
        for fault in 0..9 {
            let mut setup = setup.clone();
            let mut rows = pair.clone();
            match fault {
                0 => setup.guids[3] = Guid::new(107, 0, "/Game/Maps/Other"),
                1 => setup.guids[1] = Guid::new(103, 105, "Other"),
                2 => {
                    setup.groups[0].fields.remove(&12);
                }
                3 => rows[1].channel_index += 1,
                4 => rows[1].value = FieldValue::I64(3),
                5 => rows[0].raw_bits.as_mut().unwrap()[0] = 9,
                6 => rows[1].raw_bits.as_mut().unwrap()[0] = 2,
                7 => rows[0].bit_count = 4,
                _ => setup
                    .groups
                    .push(Group::new(2, name, 15).field(3, "Other", 1)),
            }
            let old = rows.clone();
            project(version, Main, &registry(setup), &mut rows, None);
            assert_eq!(rows, old);
        }
    }
}

#[test]
fn sparse_tablet_and_dense_wires_retain_the_transmitted_edits() {
    let mut setup = level(SHOOTABLE, "Plummet_Gameplay", vec![shootable()]);
    let items = [201, 203, 205].map(|id| {
        setup.guids.push(Guid::new(
            id,
            103,
            format!("StaticMeshActor_UAID_{id:018X}_{id:010}"),
        ));
        vec![(17, guid(id))]
    });
    let mut rows = [placed(SHOOTABLE, 16, &dense(&items))];
    for other in [Guid::new(201, 103, "Other"), Guid::new(201, 109, MESH)] {
        let mut wrong = setup.clone();
        wrong.guids[4] = other;
        project("13.05", Checkpoint, &registry(wrong), &mut rows, None);
        assert!(rows[0].value.is_none());
    }
    project("13.05", Checkpoint, &registry(setup), &mut rows, None);
    let value = parsed(&rows[0]);
    assert_eq!(value["capacity"], 3);
    for (i, id) in [201, 203, 205].into_iter().enumerate() {
        assert_eq!(
            value["edits"][i],
            json!({"index":i,"members":[{"handle":17,"name":"Wires","value":id}]})
        );
    }

    let name = "BP_Journal_Tablet_C_6";
    let group = roles(Group::new(1, TABLET, 19))
        .field(15, "StopInteractionGameObjects", 490596029)
        .field(16, "StopInteractionGameObjects", 3499056887);
    let mut setup = level(name, "Plummet_LiveStory_Permanent", vec![group]);
    let mut resize = array(2, &[]);
    resize.int_packed(0);
    let mut rows = [
        array(0, &[]),
        resize,
        array(2, &[(1, vec![(16, guid(202))])]),
    ]
    .map(|bits| placed(name, 15, &bits));
    let raw = rows.clone();
    project("13.04", Main, &registry(setup.clone()), &mut rows, None);
    assert_eq!(parsed(&rows[0]), json!({"capacity":0,"edits":[]}));
    assert_eq!(parsed(&rows[1]), json!({"capacity":2,"edits":[]}));
    assert_eq!(
        parsed(&rows[2]),
        json!({"capacity":2,"edits":[{"index":1,"members":[{"handle":16,"name":"StopInteractionGameObjects","value":202}]}]})
    );
    setup.groups[0].fields.remove(&16);
    let mut denied = raw.clone();
    project("13.04", Main, &registry(setup.clone()), &mut denied, None);
    assert_eq!(denied[0], rows[0]);
    assert_eq!(denied[1..], raw[1..]);
    setup.groups[0] = setup.groups[0].clone().field(16, "Other", 1);
    let mut conflict = raw.clone();
    project("13.04", Main, &registry(setup), &mut conflict, None);
    assert_eq!(conflict, raw);
}

#[test]
fn variable_selector_and_multibyte_body_check_exact_declarations() {
    let name = "BombDestination2_1";
    let method = "MulticastActivateBombSiteEffects";
    let setup = level(
        name,
        "Plummet_Mode_BombMode",
        vec![
            Group::cache(1, BOMB, 3).field(1, method, 3193933256).field(
                2,
                "MulticastCleanupActiveEffects",
                3632722687,
            ),
            Group::new(2, format!("{BOMB}:{method}"), 2).field(0, "BombLocation", 1543508200),
        ],
    );
    let mut point = BitBuf::new();
    point.f64(1.5).f64(-0.0).f64(128.25);
    let body = layout(&[(0, point)]);
    let mut rows = [
        placed(name, u32::MAX, &calls(3, &[(1, body)])),
        placed(name, u32::MAX, &calls(3, &[(2, vec![])])),
    ];
    let raw = rows.clone();
    project("13.11", Main, &registry(setup.clone()), &mut rows, None);
    assert_eq!(
        rows[0].value_str(),
        Some(
            r#"{"method":"MulticastActivateBombSiteEffects","arguments":{"BombLocation":[1.5,-0.0,128.25]}}"#
        )
    );
    assert_eq!(
        parsed(&rows[1]),
        json!({"method":"MulticastCleanupActiveEffects","arguments":{}})
    );
    for fault in 0..9 {
        let mut setup = setup.clone();
        let mut rows = [raw[0].clone()];
        let r = &mut rows[0];
        match fault {
            0 => setup.groups[0].slots += 1,
            1 => setup.groups[1].slots += 1,
            2 => setup.groups[0] = Group::cache(1, BOMB, 3).field(1, method, 1),
            3 => {
                setup.groups[1] =
                    Group::new(2, format!("{BOMB}:{method}"), 2).field(0, "BombLocation", 1)
            }
            4 => r.raw_bits.as_mut().unwrap()[0] ^= 8,
            5 => r.bit_count -= 1,
            6 => r.handle = 1,
            7 => r.value = FieldValue::Bool(false),
            _ => r.compatible_checksum = Some(1),
        }
        let old = rows.clone();
        project("13.11", Main, &registry(setup), &mut rows, None);
        assert_eq!(rows, old);
    }
}

#[test]
fn damage_reference_and_phase_are_explicit_not_inferred_from_length() {
    let params = "/Game/Interactable/RespawningDestructible.RespawningDestructible_C:OnDie";
    let mut groups = vec![
        Group::cache(1, CLASS, 4)
            .field(0, "MulticastRoundBegin", 3153099415)
            .field(1, "OnPhaseChangeEvent", 314737066)
            .field(2, "OnDie", 2178076575)
            .field(3, "RoundBeginBroadcast", 3486129426),
        Group::new(2, params, 2).field(0, "DamageCauser", 60302591),
        Group::new(3, format!("{CLASS}:OnPhaseChangeEvent"), 2).field(0, "NewPhase", 3954716686),
    ];
    for (i, key) in vrf_data::reflection::PHASE_SUPPORT.iter().enumerate() {
        groups.push(Group::new(i as u32 + 4, key.group(), 2).field(0, key.name(), key.crc()));
    }
    let reg = registry(level(SHOOTABLE, "Plummet_Gameplay", groups));
    let mut rows = [
        (0, vec![]),
        (1, layout(&[(0, uint(3, 8))])),
        (2, layout(&[(0, guid(18000))])),
        (3, vec![]),
        (2, layout(&[(0, guid(201))])),
        (1, layout(&[(0, uint(7, 8))])),
    ]
    .map(|entry| placed(SHOOTABLE, u32::MAX, &calls(4, &[entry])));
    project("13.05", Main, &reg, &mut rows, None);
    assert_eq!(
        parsed(&rows[0]),
        json!({"method":"MulticastRoundBegin","arguments":{}})
    );
    assert_eq!(
        parsed(&rows[1]),
        json!({"method":"OnPhaseChangeEvent","arguments":{"NewPhase":3}})
    );
    assert_eq!(
        parsed(&rows[2]),
        json!({"method":"OnDie","arguments":{"DamageCauser":18000}})
    );
    assert_eq!(
        parsed(&rows[3]),
        json!({"method":"RoundBeginBroadcast","arguments":{}})
    );
    assert!(rows[4..].iter().all(|r| r.value.is_none()));
}

#[test]
fn signals_use_their_declared_cache_bounds() {
    for (version, name, world, class, slots, h, method, crc) in [
        (
            "13.05",
            "MyButton_C_UAID_00000000000000000C_0000000003",
            "Plummet_Art_PreroundSequences",
            "/Game/Environment/Plummet/Blueprints/GymControlPanel.GymControlPanel_C",
            2,
            1,
            "StopSequence",
            527431051,
        ),
        (
            "11.06",
            "Switch_BlackMarket_3",
            "Foxtrot_Gameplay",
            "/Game/Interactable/Switch_BlackMarket_2.Switch_BlackMarket_2_C",
            6,
            5,
            "ToggleLightOn",
            3904026802,
        ),
        (
            "11.06",
            "TimedDoorEvac5_0",
            "Foxtrot_Art_A_Tunnel",
            "/Game/Interactable/TimedDoorEvac.TimedDoorEvac_C",
            1,
            0,
            "MulticastRoundBegin",
            3153099415,
        ),
    ] {
        let reg = registry(level(
            name,
            world,
            vec![Group::cache(1, class, slots).field(h, method, crc)],
        ));
        let mut padded = calls(slots, &[(h, vec![])]);
        padded.push(false);
        let mut overlong = BitBuf::new();
        overlong
            .serialized_int(h, slots.max(2))
            .uint(1, 8)
            .uint(0, 8);
        let mut rows = [
            calls(slots, &[(h, vec![])]),
            padded,
            overlong,
            calls(slots, &[(h, layout(&[]))]),
        ]
        .map(|b| placed(name, u32::MAX, &b));
        project(version, Checkpoint, &reg, &mut rows, None);
        assert!(rows.iter().all(|r| r.value.is_none()));
        project(version, Main, &reg, &mut rows, None);
        assert_eq!(parsed(&rows[0]), json!({"method":method,"arguments":{}}));
        assert!(rows[1..].iter().all(|r| r.value.is_none()));
    }
}

fn component(name: &str, h: u32, bits: &BitBuf) -> FieldRecord {
    let mut r = opaque(name, h, bits);
    r.object_net_guid = Some(68);
    r
}

#[test]
fn eqs_failure_requires_the_registered_component_and_owner() {
    for (name, owner) in [
        (
            "DisappearAndEQS",
            "/Game/Characters/Wraith/S0/Ability_X/Ability_Wraith_X_GlobalTeleport.Ability_Wraith_X_GlobalTeleport_C",
        ),
        (
            "StartTeleportAndCheckDestination_TeleportExecute",
            "/Game/Characters/Wraith/S0/Ability_E/Ability_Wraith_E_ShortTeleport.Ability_Wraith_E_ShortTeleport_C",
        ),
    ] {
        let reg = registry(Snapshot {
            groups: vec![
                Group::cache(1, "/Script/ShooterGame.EQSStateComponent", 5).field(
                    0,
                    "MulticastFailState",
                    2032300828,
                ),
            ],
            guids: vec![Guid::new(68, 66, name)],
        });
        let mut rows = [component(name, u32::MAX, &calls(5, &[(0, vec![])]))];
        project("13.05", Main, &reg, &mut rows, Some("Other"));
        project("13.11", Main, &reg, &mut rows, Some(owner));
        assert!(rows[0].value.is_none());
        project("13.05", Main, &reg, &mut rows, Some(owner));
        assert_eq!(
            parsed(&rows[0]),
            json!({"method":"MulticastFailState","arguments":{}})
        );
    }
}

#[test]
fn actor_only_packets_and_same_packet_close_bound_timer_lifetime() {
    let name = "HatTravelDelay";
    let reg = registry(Snapshot {
        groups: vec![Group::new(1, TIMER, 5).field(3, "NetExpireTime", 3801553272)],
        guids: vec![Guid::new(68, 66, name)],
    });
    let schema = reg.packet_schema();
    let mut r = component(name, 3, &float(0.1));
    let mut open = opening(&r, Some(HAT));
    open.packet_id -= 1;
    let mut close = opening(&r, None);
    close.event = "dormant";
    let mut reader = projector("11.06", Main);
    reader.packet(schema, &[open.clone()], &mut []);
    let mut fields = [
        r.clone(),
        component(name, 3, &float(f32::INFINITY)),
        component(name, 3, &float(f32::NAN)),
    ];
    reader.packet(schema, &[close], &mut fields);
    assert_eq!(fields[0].value, FieldValue::F64(0.1f32.into()));
    assert!(fields[1..].iter().all(|r| r.value.is_none()));
    r.packet_id += 1;
    reader.packet(schema, &[], std::slice::from_mut(&mut r));
    assert!(r.value.is_none());
    reader.packet(schema, &[open], &mut []);
    r.packet_id += 1;
    reader.packet(
        schema,
        &[opening(&r, Some(HAT))],
        std::slice::from_mut(&mut r),
    );
    assert!(r.value.is_none());
}

#[test]
fn cooldown_boolean_and_timestamp_keep_their_scalar_columns() {
    let class = "/Game/Characters/Components/Comp_Ability_CooldownComponent.Comp_Ability_CooldownComponent_C";
    let owner = "/Game/Characters/Nox/S0/Ability_Q/Ability_Nox_Wall.Ability_Nox_Wall_C";
    let name = "AbilityCooldownComp";
    let reg = registry(Snapshot {
        groups: vec![
            Group::new(1, class, 7)
                .field(3, "StartTimeStamp", 1629969259)
                .field(4, "CooldownActive", 1670815227)
                .field(5, "CooldownPausedDuringPreRound", 774256419),
        ],
        guids: vec![Guid::new(68, 66, name)],
    });
    let mut rows = [
        component(name, 3, &uint(1.25f64.to_bits(), 64)),
        component(name, 4, &vec![false]),
        component(name, 5, &vec![true]),
        component(name, 4, &uint(1, 2)),
    ];
    project("13.05", Checkpoint, &reg, &mut rows, Some(owner));
    assert_eq!(rows[0].value, FieldValue::F64(1.25));
    assert_eq!(rows[1].value, FieldValue::Bool(false));
    assert_eq!(rows[2].value, FieldValue::Bool(true));
    assert!(rows[3].value.is_none());

    let reg = registry(Snapshot {
        groups: vec![Group::new(1, class, 9).field(7, "DEPRECATED_CooldownSeconds", 948235221)],
        guids: vec![Guid::new(68, 66, name)],
    });
    let mut old = [component(name, 7, &uint(20f64.to_bits(), 64))];
    project("13.05", Main, &reg, &mut old, Some(owner));
    assert!(old[0].value.is_none());
    project("11.07", Main, &reg, &mut old, Some(owner));
    assert_eq!(old[0].value, FieldValue::F64(20.0));
}

#[test]
fn targeting_requires_native_hole_and_the_derived_location() {
    let owner = "/Game/Characters/Smonk/S0/Ability_E/MapTargetSmoke/Ability_Smonk_E_MapTargetSmokeV2.Ability_Smonk_E_MapTargetSmokeV2_C";
    let native = "/Script/ShooterGame.MapTargetingStateComponent";
    let class = "/Game/Characters/States/StateComponent_RangeLimited_MultiMapTargeting.StateComponent_RangeLimited_MultiMapTargeting_C";
    let setup = Snapshot {
        groups: vec![
            Group::new(1, native, 5),
            Group::new(2, class, 5).field(2, "CursorWorldLocation", 3280594315),
        ],
        guids: vec![Guid::new(68, 66, "MapTargetingState")],
    };
    let mut bits = BitBuf::new();
    bits.f64(-0.).f64(1.).f64(2.5);
    let mut rows = [component(native, 2, &bits)];
    let mut bad = setup.clone();
    bad.groups[0] = Group::new(1, native, 5).field(2, "Other", 1);
    project("13.11", Checkpoint, &registry(bad), &mut rows, Some(owner));
    assert!(rows[0].value.is_none());
    project(
        "13.11",
        Checkpoint,
        &registry(setup),
        &mut rows,
        Some(owner),
    );
    assert_eq!(rows[0].value_str(), Some("(-0,1,2.5)"));
}

#[test]
fn remaining_budget_includes_earlier_field_values() {
    let name = "TimedDoorEvac5_0";
    let class = "/Game/Interactable/TimedDoorEvac.TimedDoorEvac_C";
    let reg = registry(level(
        name,
        "Foxtrot_Art_A_Tunnel",
        vec![Group::cache(1, class, 1).field(0, "MulticastRoundBegin", 3153099415)],
    ));
    let r = placed(name, u32::MAX, &calls(1, &[(0, vec![])]));
    let mut rows = [r.clone(), r.clone(), r];
    let charge =
        std::mem::size_of_val(&rows) + rows.iter().map(FieldRecord::variable_bytes).sum::<usize>();
    let command = r#"{"method":"MulticastRoundBegin","arguments":{}}"#;
    let fill = vrf_decode::wire::PACKET_LIMIT - charge - command.len();
    rows[0].value = FieldValue::Str("a".repeat(fill));
    projector("11.06", Main).packet(reg.packet_schema(), &[opening(&rows[0], None)], &mut rows);
    assert_eq!(rows[0].value_str().unwrap().len(), fill);
    assert_eq!(rows[1].value_str(), Some(command));
    assert!(rows[2].value.is_none());
}

#[test]
fn checkpoint_timer_preserves_the_finite_lower_bound() {
    let name = "BeforePostRoundTransitionSyncTimer";
    let owner = "/Game/GameModes/Bomb/BombGameState.BombGameState_C";
    let reg = registry(Snapshot {
        groups: vec![Group::new(1, TIMER, 5).field(3, "NetExpireTime", 3801553272)],
        guids: vec![Guid::new(68, 66, name)],
    });
    let mut rows = [component(name, 3, &float(f32::MIN))];
    project("13.04", Main, &reg, &mut rows, Some(owner));
    assert!(rows[0].value.is_none());
    project("13.04", Checkpoint, &reg, &mut rows, Some(owner));
    assert_eq!(rows[0].value, FieldValue::F64(f64::from(f32::MIN)));
}
