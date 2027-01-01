#![forbid(unsafe_code)]

use super::{
    instances::{opaque, opening},
    support::{Plan, registry, row},
};
use serde_json::{Value, json};
use vrf_decode::{
    BuildId, Route,
    Scope::{self, Checkpoint, Main},
    wire::corpus_1311_expansion::Projector,
};
use vrf_records::{FieldRecord, FieldValue, Registry};
use vrf_testkit::{
    BitWrite,
    effects::melee_hit,
    replication::{array, calls, dense, float, guid, layout, uint},
    schema::{Group, Guid, Snapshot},
};

const REPORT: &str = "/Script/ShooterGame.CombatReportComponent";
const GAME: &str = "/Game/GameModes/Skirmish/SkirmishGameState.SkirmishGameState_C";
const PLAYER: &str = "/Game/GameModes/Skirmish/SkirmishPlayerState.SkirmishPlayerState_C";
const CACHE: &str = "/Game/GameModes/Skirmish/SkirmishGameState.SkirmishGameState_C_ClassNetCache";
const END: &str = "/Script/ShooterGame.ShooterGameState:MulticastEndRound";

fn projector(scope: Scope) -> Projector {
    Projector::new(BuildId::for_version("13.11").unwrap(), scope)
}

fn live(group: Group) -> Registry {
    registry(Snapshot {
        groups: vec![group],
        ..Snapshot::default()
    })
}

fn project(scope: Scope, reg: &Registry, rows: &mut [FieldRecord]) {
    let old = rows.to_vec();
    projector(scope).packet(reg.packet_schema(), &[], rows);
    for (mut before, after) in old.into_iter().zip(rows) {
        if before.value.is_none() {
            before.value = after.value.clone();
        }
        assert_eq!(before, *after);
    }
}

fn parsed(row: &FieldRecord) -> Value {
    serde_json::from_str(row.value_str().unwrap()).unwrap()
}

fn report() -> (Registry, Vec<FieldRecord>) {
    let group = Group::new(1, REPORT, 114)
        .field(2, "Rounds", 3363157907)
        .field(4, "Reports", 385022507)
        .field(7, "StateRemainingTime", 1166465800)
        .field(10, "Interactions", 1722537436)
        .field(26, "DealtIteractions", 2666639944)
        .field(45, "RegionalDamageInteractions", 1079137736)
        .field(48, "Damage", 1930059113)
        .field(50, "bIsKill", 3701701484)
        .field(102, "StateRemainingTime", 3273043072);
    let damage = array(4, &[(3, vec![(48, float(25.5)), (50, vec![true])])]);
    let dealt = dense(&[vec![(45, damage)]]);
    let interactions = dense(&[vec![(26, dealt)]]);
    let reports = dense(&[vec![(7, float(11.)), (10, interactions), (102, float(9.))]]);
    let rounds = array(3, &[(2, vec![(4, reports)])]);
    let mut rows = vec![
        opaque(REPORT, 7, &float(11.)),
        opaque(REPORT, 48, &float(25.5)),
        opaque(REPORT, 50, &vec![true]),
        opaque(REPORT, 102, &float(9.)),
        row(REPORT, 2, "Rounds", 3363157907, &rounds),
    ];
    let head = "Rounds[2].Reports[0]";
    let nested =
        format!("{head}.Interactions[0].DealtInteractions[0].RegionalDamageInteractions[3]");
    for r in &mut rows {
        r.object_net_guid = Some(68);
        r.field_name = Some(match r.handle {
            7 | 102 => format!("{head}.StateRemainingTime").into(),
            48 => format!("{nested}.Damage").into(),
            50 => format!("{nested}.bIsKill").into(),
            _ => "Rounds".into(),
        });
    }
    (live(group), rows)
}

#[test]
fn sparse_reports_bind_repeated_clocks_to_their_own_windows() {
    let (reg, rows) = report();
    for scope in [Main, Checkpoint] {
        let mut fields = rows.clone();
        project(scope, &reg, &mut fields);
        assert_eq!(fields[0].value_f64(), Some(11.));
        assert_eq!(fields[1].value_f64(), Some(25.5));
        assert_eq!(fields[2].value, FieldValue::Bool(true));
        assert_eq!(fields[3].value_f64(), Some(9.));
        let delta = parsed(&fields[4]);
        assert_eq!(delta["capacity"], 3);
        assert_eq!(delta["edits"][0]["index"], 2);
        let reports = &delta["edits"][0]["members"][0]["value"];
        assert_eq!(reports["edits"][0]["members"][2]["handle"], 102);
        let mut prior = rows.clone();
        prior[1].value = FieldValue::F64(25.5);
        project(scope, &reg, &mut prior);
        assert_eq!(fields, prior);
    }
}

#[test]
fn malformed_child_or_parent_refuses_the_whole_projection() {
    let (reg, rows) = report();
    for case in 0..10 {
        let mut f = rows.clone();
        match case {
            0 => f[1].raw_bits.as_mut().unwrap()[0] ^= 1,
            1 => f[2].raw_bits.as_mut().unwrap()[0] |= 2,
            2 => f[0].handle = 102,
            3 => f[3].field_name = Some("Rounds[0].Reports[0].StateRemainingTime".into()),
            4 => f[0].actor_net_guid += 2,
            5 => f[4].bit_count -= 1,
            6 => f[4].raw_bits.as_mut().unwrap().push(0),
            7 => f[4].object_net_guid = None,
            8 => f[1].compatible_checksum = Some(1930059113),
            _ => {
                f.remove(0);
            }
        }
        project(Main, &reg, &mut f);
        assert!(f.iter().all(|r| r.value.is_none()), "case {case}");
    }
}

#[test]
fn scalar_identity_includes_build_group_checksum_handle_and_width() {
    let reg = live(
        Group::new(1, PLAYER, 215)
            .field(39, "B", 379198054)
            .field(208, "B", 943211507)
            .field(60, "bHideCrosshair", 1445466749),
    );
    let mut f = [
        row(PLAYER, 39, "B", 379198054, &uint(254, 8)),
        row(PLAYER, 208, "B", 943211507, &uint(u32::MAX.into(), 32)),
        row(PLAYER, 60, "bHideCrosshair", 1445466749, &vec![false]),
        row(PLAYER, 208, "B", 943211507, &uint(5, 8)),
        row(PLAYER, 39, "B", 943211507, &uint(9, 32)),
        row(PLAYER, 60, "bHideCrosshair", 1445466749, &uint(1, 2)),
        row(PLAYER, 60, "bHideCrosshair", 1445466749, &vec![true]),
    ];
    f[6].value = FieldValue::I64(7);
    for label in ["13.10", "china-13.11"] {
        let mut other = f.clone();
        Projector::new(BuildId::for_version(label).unwrap(), Main).packet(
            reg.packet_schema(),
            &[],
            &mut other,
        );
        assert_eq!(other, f);
    }
    project(Checkpoint, &reg, &mut f);
    assert_eq!(f[0].value_i64(), Some(254));
    assert_eq!(f[1].value_i64(), Some(i64::from(u32::MAX)));
    assert_eq!(f[2].value, FieldValue::Bool(false));
    assert!(f[3..6].iter().all(|r| r.value.is_none()));
    assert_eq!(f[6].value_i64(), Some(7));
}

#[test]
fn skirmish_sparse_references_require_minimal_guid_and_exact_end() {
    let reg = live(
        Group::new(1, GAME, 130)
            .field(16, "PlayerArray", 301884067)
            .field(17, "PlayerArray", 2556172603),
    );
    let good = array(4, &[(2, vec![(17, guid(204))])]);
    let mut suffix = good.clone();
    suffix.bit(false);
    let long = array(1, &[(0, vec![(17, uint(3, 16))])]);
    let mut f = [good, suffix, long].map(|v| row(GAME, 16, "PlayerArray", 301884067, &v));
    project(Main, &reg, &mut f);
    assert_eq!(
        parsed(&f[0]),
        json!({"capacity":4,"edits":[{"index":2,"members":[{"handle":17,"name":"PlayerArray","value":204}]}]})
    );
    assert!(f[1..].iter().all(|r| r.value.is_none()));
}

#[test]
fn end_round_uses_the_parameter_slot_and_the_receiving_cache_bound() {
    let make = |slots, crc| {
        registry(Snapshot {
            groups: vec![
                Group::new(1, CACHE, slots).field(11, "MulticastEndRound", crc),
                Group::new(2, END, 6)
                    .field(2, "TeamsOnMatchPoint", 3749552011)
                    .field(3, "TeamsOnMatchPoint", 3383395063),
            ],
            ..Snapshot::default()
        })
    };
    let bits = dense(&[vec![(3, uint(2, 32))]]);
    let field = row(
        CACHE,
        11,
        "MulticastEndRound.TeamsOnMatchPoint",
        3749552011,
        &bits,
    );
    for (scope, slots, crc, ok) in [
        (Main, 33, 838897005, true),
        (Checkpoint, 33, 838897005, false),
        (Main, 36, 838897005, false),
        (Main, 33, 2, false),
    ] {
        let mut f = [field.clone()];
        project(scope, &make(slots, crc), &mut f);
        assert_eq!(f[0].value_str().is_some(), ok);
    }
}

#[test]
fn mission_status_is_bound_to_the_adjacent_counter() {
    const MISSION: &str = "/Game/Missions/Contracts/Season26-6_Weeklies/Week12/Season26-6_Week12_KillEnemies_Mission.Season26-6_Week12_KillEnemies_Mission_C";
    for crc in [3423010364, 1] {
        let reg = live(
            Group::new(1, MISSION, 19)
                .field(15, "Status", 2280432031)
                .field(16, "Counter", crc),
        );
        let mut fields = [
            row(MISSION, 15, "Status", 2280432031, &uint(2, 8)),
            row(MISSION, 16, "Counter", 3423010364, &uint(7, 32)),
        ];
        project(Main, &reg, &mut fields);
        assert_eq!(fields[0].value_i64(), (crc != 1).then_some(2));
        assert_eq!(fields[1].value_i64(), (crc != 1).then_some(7));
    }
}

#[test]
fn placed_audio_requires_its_live_level_and_actor_lifetime() {
    const AUDIO: &str = "/Game/Audio/Core/AmbientAudio.AmbientAudio_C";
    const INSTANCE: &str = "AmbientAudio_Port_BSite_Tunnel";
    let make = |level| {
        registry(Snapshot {
            groups: vec![
                Group::new(1, AUDIO, 19)
                    .field(3, "216", 4109980037)
                    .field(12, "215", 1710918439)
                    .field(14, "BoundToGamePhase", 520326154),
            ],
            guids: vec![
                Guid::new(101, 103, INSTANCE),
                Guid::new(103, 105, "PersistentLevel"),
                Guid::new(105, 0, level),
            ],
        })
    };
    let mut field = opaque(INSTANCE, 14, &vec![true]);
    field.actor_net_guid = 101;
    let mut open = opening(&field, None);
    open.packet_id -= 1;
    let reg = make("Port_Audio");
    let mut reader = projector(Main);
    reader.packet(reg.packet_schema(), &[open.clone()], &mut []);
    let mut rows = [field.clone()];
    reader.packet(reg.packet_schema(), &[], &mut rows);
    assert_eq!(rows[0].value, FieldValue::Bool(true));
    let mut close = open.clone();
    close.packet_id = 8;
    close.event = "dormant";
    reader.packet(reg.packet_schema(), &[close], &mut []);
    field.packet_id = 9;
    let mut stale = [field.clone()];
    reader.packet(reg.packet_schema(), &[], &mut stale);
    projector(Checkpoint).packet(reg.packet_schema(), &[], &mut stale);
    projector(Main).packet(make("Foxtrot_Audio").packet_schema(), &[open], &mut stale);
    assert!(stale[0].value.is_none());
}

#[test]
fn numbered_melee_bone_preserves_name_and_number_without_trailing_bits() {
    let mut plan = Plan::new(Route::MeleeImpact);
    for group in &mut plan.snapshot.groups {
        group.slots = if group.path == plan.source { 2 } else { 3 };
    }
    plan.bound(68, 66, "MeleeAttackState3");
    let mut bits = melee_hit(0x69, Some("arm"));
    let number = bits.len() - 40;
    bits[number + 1] = true;
    let mut extra = bits.clone();
    extra.bit(false);
    let mut f = [bits, extra].map(|v| {
        let mut r = plan.arg(0, &v);
        r.object_net_guid = Some(68);
        r
    });
    project(Main, &plan.live(), &mut f);
    assert_eq!(parsed(&f[0])["bone_name"], json!({"text":"arm","number":2}));
    assert!(f[1].value.is_none());
}

#[test]
fn timer_envelope_checks_selector_length_and_nested_argument() {
    const CLASS: &str = "/Game/Characters/Grenadier/S0/Ability_4/Projectile_C_Grenadier_Flash.Projectile_C_Grenadier_Flash_C";
    const TIMER: &str = "/Script/ShooterGame.SyncedTimerComponent_ClassNetCache";
    const PARAM: &str = "/Script/ShooterGame.SyncedTimerComponent:MulticastSetNetExpireTime";
    let reg = registry(Snapshot {
        groups: vec![
            Group::new(1, TIMER, 3).field(0, "MulticastSetNetExpireTime", 3142790753),
            Group::new(2, PARAM, 2).field(0, "NewNetExpireTime", 1476346269),
        ],
        guids: vec![Guid::new(68, 66, "BounceExplosionTimer")],
    });
    let body = layout(&[(0, float(2.5))]);
    let good = calls(3, &[(0, body.clone())]);
    let mut extra = good.clone();
    extra.bit(false);
    let mut fields = [
        good,
        extra,
        calls(3, &[(1, body)]),
        calls(3, &[(0, layout(&[(0, float(f32::NAN))]))]),
    ]
    .map(|bits| {
        let mut f = opaque("BounceExplosionTimer", u32::MAX, &bits);
        f.object_net_guid = Some(68);
        f
    });
    projector(Main).packet(
        reg.packet_schema(),
        &[opening(&fields[0], Some(CLASS))],
        &mut fields,
    );
    assert_eq!(
        parsed(&fields[0]),
        json!({"method":"MulticastSetNetExpireTime","arguments":{"NewNetExpireTime":2.5}})
    );
    assert!(fields[1..].iter().all(|f| f.value.is_none()));
}

#[test]
fn report_projection_is_atomic_at_the_packet_text_limit() {
    let (reg, rows) = report();
    // Account for the same shared path in each logical row. This exceeds
    // the allocation budget without allocating a very large test buffer.
    let mut filler = opaque("padding", 0, &vec![true]);
    filler.group_path = "x".repeat(1 << 16).into();
    filler.value = FieldValue::Bool(true);
    let mut full = vec![filler; vrf_decode::wire::PACKET_LIMIT >> 16];
    full.extend(rows.clone());
    project(Main, &reg, &mut full);
    assert_eq!(&full[full.len() - rows.len()..], rows);
}

#[test]
fn conflicting_pot_declarations_refuse_even_a_well_framed_call() {
    const POT: &str = "/Game/VFX/Blueprint/BP_Pot_3.BP_Pot_3_C";
    const OTHER: &str = "/Game/VFX/Blueprint/BP_Pot_1.BP_Pot_1_C";
    const BREAK: &str = "/Game/VFX/Blueprint/BP_Pot_3.BP_Pot_3_C_ClassNetCache";
    let make = |crc| {
        registry(Snapshot {
            groups: vec![
                Group::new(1, POT, 15)
                    .field(1, "bHidden", 4123802426)
                    .field(3, "216", 4109980037)
                    .field(12, "215", 1710918439),
                Group::new(2, OTHER, 15).field(3, "216", crc),
                Group::new(3, BREAK, 1).field(0, "Break", 814547396),
            ],
            guids: vec![
                Guid::new(101, 103, "BP_Pot_30"),
                Guid::new(103, 105, "PersistentLevel"),
                Guid::new(105, 0, "Duality_Art_Mid"),
            ],
        })
    };
    let run = |crc, scope| {
        let mut rows = [
            opaque("BP_Pot_30", 1, &vec![false]),
            opaque("BP_Pot_30", 3, &uint(1, 3)),
            opaque("BP_Pot_30", 12, &uint(3, 3)),
            opaque("BP_Pot_30", 12, &uint(3, 4)),
            opaque("BP_Pot_30", u32::MAX, &calls(1, &[(0, vec![])])),
            opaque("BP_Pot_30", u32::MAX, &uint(0, 10)),
        ];
        for f in &mut rows {
            f.actor_net_guid = 101;
        }
        projector(scope).packet(
            make(crc).packet_schema(),
            &[opening(&rows[0], None)],
            &mut rows,
        );
        rows
    };
    let rows = run(4109980037, Main);
    assert_eq!(rows[0].value, FieldValue::Bool(false));
    assert_eq!(rows[1].value_i64(), Some(1));
    assert_eq!(rows[2].value_i64(), Some(3));
    assert!(rows[3].value.is_none() && rows[5].value.is_none());
    assert_eq!(parsed(&rows[4]), json!({"method":"Break","arguments":{}}));
    assert!(run(1, Main).iter().all(|f| f.value.is_none()));
    assert!(run(4109980037, Checkpoint)[4].value.is_none());
}

#[test]
fn invalid_click_supports_the_cache_and_whole_call_boundaries() {
    const OWNER: &str = "/Game/Characters/Smonk/S0/Ability_E/MapTargetSmoke/Ability_Smonk_E_MapTargetSmokeV2.Ability_Smonk_E_MapTargetSmokeV2_C";
    const CACHE: &str = "/Game/Characters/States/StateComponent_RangeLimited_MultiMapTargeting.StateComponent_RangeLimited_MultiMapTargeting_C_ClassNetCache";
    const NATIVE: &str = "/Script/ShooterGame.MapTargetingStateComponent_ClassNetCache";
    const PARAM: &str = "/Script/ShooterGame.MapTargetingStateComponent:MulticastInvalidMapClick";
    let reg = registry(Snapshot {
        groups: vec![
            Group::new(1, CACHE, 12).field(2, "MulticastInvalidMapClick", 1804959646),
            Group::new(2, PARAM, 2).field(0, "WorldLocation", 1895380861),
            Group::new(3, NATIVE, 12),
        ],
        guids: vec![Guid::new(68, 66, "MapTargetingState")],
    });
    let xyz = [1.0_f64, -2.5, 3.0]
        .into_iter()
        .flat_map(|n| uint(n.to_bits(), 64))
        .collect();
    let args = layout(&[(0, xyz)]);
    let good = calls(12, &[(2, args.clone())]);
    let mut suffix = good.clone();
    suffix.bit(false);
    let mut rows = [
        opaque(NATIVE, 2, &args),
        opaque("MapTargetingState", u32::MAX, &good),
        opaque("MapTargetingState", u32::MAX, &suffix),
        opaque(NATIVE, 2, &good),
        opaque("MapTargetingState", u32::MAX, &args),
    ];
    for row in &mut rows {
        row.object_net_guid = Some(68);
    }
    projector(Main).packet(
        reg.packet_schema(),
        &[opening(&rows[0], Some(OWNER))],
        &mut rows,
    );
    assert_eq!(
        parsed(&rows[0]),
        json!({"method":"MulticastInvalidMapClick","arguments":{"WorldLocation":[1.0,-2.5,3.0]}})
    );
    assert_eq!(rows[1].value, rows[0].value);
    assert!(rows[2..].iter().all(|r| r.value.is_none()));
}

#[test]
fn unnamed_channel_event_retains_only_the_wire_selector_and_empty_body() {
    const CLASS: &str = "/Game/Characters/Gumshoe/S0/Ability_4/Ability_Gumshoe_4_TripWire.Ability_Gumshoe_4_TripWire_C";
    const TIMER: &str = "/Script/ShooterGame.SyncedTimerComponent_ClassNetCache";
    let make = |outer| {
        registry(Snapshot {
            groups: vec![
                Group::new(1, CLASS, 61),
                Group::new(2, TIMER, 3).field(2, "MulticastStopTimer", 3257744030),
            ],
            guids: vec![Guid::new(68, outer, "ChannelTimeState")],
        })
    };
    let fields = [(2, vec![]), (0, vec![]), (2, vec![false])].map(|call| {
        let mut f = opaque("ChannelTimeState", u32::MAX, &calls(3, &[call]));
        f.object_net_guid = Some(68);
        f
    });
    for outer in [66, 70] {
        let mut rows = fields.clone();
        projector(Main).packet(
            make(outer).packet_schema(),
            &[opening(&rows[0], Some(CLASS))],
            &mut rows,
        );
        if outer == 66 {
            assert_eq!(
                parsed(&rows[0]),
                json!({"handle":2,"body_bit_count":0,"arguments":{}})
            );
        } else {
            assert!(rows[0].value.is_none());
        }
        assert!(rows[1..].iter().all(|r| r.value.is_none()));
    }
}

#[test]
fn empty_effect_vectors_require_their_bound_parent_and_matching_window() {
    const EFFECTS: &str = "/Script/ShooterGame.EffectManagerComponent";
    let reg = registry(Snapshot {
        groups: vec![
            Group::new(1, EFFECTS, 37)
                .field(2, "ServerActiveEffects", 3301618856)
                .field(13, "VectorValues", 3133045507),
        ],
        guids: vec![Guid::new(68, 66, "EffectManager")],
    });
    let clear = array(0, &[]);
    let parent = array(2, &[(1, vec![(13, clear.clone())])]);
    let mut child = opaque(EFFECTS, 13, &clear);
    child.field_name = Some("ServerActiveEffects[1].VectorValues".into());
    let mut rows = [
        child,
        row(EFFECTS, 2, "ServerActiveEffects", 3301618856, &parent),
    ];
    for row in &mut rows {
        row.object_net_guid = Some(68);
    }
    let mut detached = [rows[0].clone()];
    project(Main, &reg, &mut detached);
    assert!(detached[0].value.is_none());
    let mut changed = rows.clone();
    changed[0].raw_bits.as_mut().unwrap()[0] = 2;
    project(Main, &reg, &mut changed);
    assert!(changed.iter().all(|row| row.value.is_none()));
    project(Main, &reg, &mut rows);
    assert_eq!(parsed(&rows[0]), json!([]));
    assert_eq!(
        parsed(&rows[1])["edits"][0]["members"][0]["value"],
        json!({"capacity":0,"edits":[]})
    );
}

#[test]
fn inherited_component_requires_the_registered_name_and_outer() {
    const COMPONENT: &str =
        "/Game/Characters/Paprika/Paprika_RangedUsableComponent.Paprika_RangedUsableComponent_C";
    let make = |outer, name| {
        registry(Snapshot {
            groups: vec![Group::new(1, COMPONENT, 5).field(3, "CooldownTimer", 3592444098)],
            guids: vec![Guid::new(68, outer, name)],
        })
    };
    let name = "Paprika_RangedUsableComponent";
    for (outer, label, ok) in [(66, name, true), (70, name, false), (66, "Other", false)] {
        let mut field = row(COMPONENT, 3, "CooldownTimer", 3592444098, &guid(512));
        field.object_net_guid = Some(68);
        let mut rows = [field];
        project(Main, &make(outer, label), &mut rows);
        assert_eq!(rows[0].value_i64(), ok.then_some(512));
    }
}
