#![forbid(unsafe_code)]

use super::support::{Plan, registry, row};
use serde_json::{Value, json};
use vrf_decode::{
    BuildId, Route,
    Scope::{self, Checkpoint, Main},
    wire::{UNPARSED_REP_LAYOUT_TAIL_FIELD_NAME, tables::Projector},
};
use vrf_records::{
    ActorRecord, FieldRecord, FieldValue, Registry,
    UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME as WHOLE,
};
use vrf_testkit::{
    BitWrite,
    replication::{array, calls, dense, guid, layout, members, uint},
    schema::{Group, Guid, Snapshot},
};

fn project(version: &str, scope: Scope, live: &Registry, fields: &mut [FieldRecord]) {
    let before = fields.to_vec();
    let mut projector = Projector::new(BuildId::for_version(version).unwrap(), scope);
    projector.packet(live, &[], fields);
    for (mut old, new) in before.into_iter().zip(fields) {
        if old.value.is_none() {
            old.value = new.value.clone();
        }
        assert_eq!(old, *new, "only initially empty value columns may change");
    }
}

fn json_value(row: &FieldRecord) -> Value {
    serde_json::from_str(row.value_str().unwrap()).unwrap()
}

#[test]
fn exact_channel_code_requires_live_layout_scope_owner_and_clean_padding() {
    let path = "/Script/ShooterGame.FiniteSpeedMovementComponent";
    let crc = 43859490;
    let declaration = |slots| {
        registry(Snapshot {
            groups: vec![Group::new(1, path, slots).field(3, "TraceChannel", crc)],
            ..Default::default()
        })
    };
    let live = declaration(13);
    let mut field = row(path, 3, "TraceChannel", crc, &uint(2, 6));
    field.object_net_guid = Some(68);
    let mut batch = vec![field.clone(); 8];
    batch[1].raw_bits.as_mut().unwrap()[0] |= 0x80;
    batch[2].bit_count = 5;
    batch[3].object_net_guid = None;
    batch[4].compatible_checksum = Some(crc + 1);
    batch[5].handle += 1;
    batch[6].raw_bits.as_mut().unwrap().push(0);
    batch[7].value = FieldValue::I64(71);
    project("13.11", Main, &live, &mut batch);
    assert_eq!(batch[0].value_i64(), Some(2));
    assert!(batch[1..7].iter().all(|f| f.value.is_none()));
    assert_eq!(batch[7].value_i64(), Some(71));
    for (version, scope, slots) in [
        ("13.11", Checkpoint, 13),
        ("13.00", Main, 13),
        ("13.11", Main, 14),
    ] {
        project(
            version,
            scope,
            &declaration(slots),
            std::slice::from_mut(&mut field),
        );
        assert!(field.value.is_none());
    }
}

#[test]
fn omitted_method_is_an_exact_nine_bit_call() {
    let cache = "/Game/Characters/Mage/S0/Ability_X/GameObject_Mage_X_TidalWave_Chunk.GameObject_Mage_X_TidalWave_Chunk_C_ClassNetCache";
    let method = "AuthMulticastPlayOutro";
    let live = registry(Snapshot {
        groups: vec![Group::new(1, cache, 2).field(0, method, 1538964295)],
        ..Default::default()
    });
    let mut field = row(cache, 0, method, 0, &layout(&[]));
    field.compatible_checksum = None;
    let mut batch = vec![field; 5];
    batch[1].bit_count += 1;
    batch[2].raw_bits.as_mut().unwrap()[1] = 1;
    batch[3].raw_bits.as_mut().unwrap()[1] = 2;
    batch[4].compatible_checksum = Some(1538964295);
    project("12.00", Main, &live, &mut batch);
    assert_eq!(
        json_value(&batch[0]),
        json!({"method": method, "body": "omitted", "arguments":[]})
    );
    assert!(batch[1..].iter().all(|f| f.value.is_none()));
}

#[test]
fn indexed_assists_need_the_same_window_parent_and_source_in_both_streams() {
    let path = "/Script/ShooterGame.PlayerMatchStatsComponent";
    let live = registry(Snapshot {
        groups: vec![
            Group::new(1, path, 18)
                .field(2, "KillData", 1493759848)
                .field(6, "AssistingPlayers", 1689463717)
                .field(7, "AssistingPlayers", 1417448159),
        ],
        ..Default::default()
    });
    let child_bits = dense(&[vec![(7, guid(302))]]);
    let parent_bits = array(4, &[(2, vec![(6, child_bits.clone())])]);
    let mut child = row(path, 6, "KillData[2].AssistingPlayers", 0, &child_bits);
    child.compatible_checksum = None;
    let parent = row(path, 2, "KillData", 1493759848, &parent_bits);
    for scope in [Main, Checkpoint] {
        for case in 0..6 {
            let mut batch = [child.clone(), parent.clone()];
            for r in &mut batch {
                r.object_net_guid = Some(68);
            }
            match case {
                1 => batch[0].field_name = Some("KillData[3].AssistingPlayers".into()),
                2 => batch[0].channel_index += 1,
                3 => batch[0].raw_bits.as_mut().unwrap()[4] ^= 2,
                4 => batch[1].compatible_checksum = Some(1493759849),
                5 => batch[1].bit_count -= 1,
                _ => {}
            }
            project("13.11", scope, &live, &mut batch);
            if case == 0 {
                let outer = json_value(&batch[1]);
                let inner = json_value(&batch[0]);
                assert_eq!(outer["capacity"], 4);
                assert_eq!(outer["edits"][0]["index"], 2);
                assert_eq!(outer["edits"][0]["members"][0]["value"], inner);
                assert_eq!(inner["edits"][0]["members"][0]["value"], 302);
            } else {
                assert!(batch[0].value.is_none());
            }
        }
    }
}

#[test]
fn unknown_nested_enum_code_keeps_the_entire_array_raw() {
    let path = "/Script/ShooterGame.PlayerMatchStatsComponent";
    let live = registry(Snapshot {
        groups: vec![
            Group::new(1, path, 18)
                .field(2, "KillData", 1493759848)
                .field(11, "DamageRegion", 3229265809),
        ],
        ..Default::default()
    });
    let make = |code| {
        let bits = dense(&[vec![(11, uint(code, 8))]]);
        let mut entry = row(path, 2, "KillData", 1493759848, &bits);
        entry.object_net_guid = Some(68);
        entry
    };
    let mut batch = [make(1), make(255)];
    project("13.11", Main, &live, &mut batch);
    assert_eq!(json_value(&batch[0])["edits"][0]["members"][0]["value"], 1);
    assert!(batch[1].value.is_none());
}

#[test]
fn transform_triples_keep_signed_zero_in_vector_text() {
    let actor = "/Game/Characters/Mage/S0/Ability_Q/GameObject_Mage_Q_WallManager.GameObject_Mage_Q_WallManager_C";
    let cache = format!("{actor}_ClassNetCache");
    let live = registry(Snapshot {
        groups: vec![
            Group::new(1, &cache, 2).field(1, "MulticastAddAnchor", 256808577),
            Group::new(2, format!("{actor}:MulticastAddAnchor"), 4).field(0, "249", 177696787),
        ],
        ..Default::default()
    });
    let make = |z: f64| {
        let mut bits = uint((-0.0_f64).to_bits(), 64);
        bits.bits(0, 64).bits(z.to_bits(), 64);
        row(&cache, 1, "MulticastAddAnchor.249", 177696787, &bits)
    };
    let mut batch = [make(0.25), make(f64::NAN), make(1e7)];
    project("13.11", Main, &live, &mut batch);
    assert_eq!(batch[0].value_str(), Some("(-0,0,0.25)"));
    assert!(batch[1..].iter().all(|r| r.value.is_none()));
}

#[test]
fn paired_timer_requires_both_arguments_on_the_same_component() {
    let mut plan = Plan::for_version("12.04", Route::RiftStartTimer);
    plan.bound(68, 66, "Comp_Rift_X_RiftTracker");
    for group in &mut plan.snapshot.groups {
        group.slots = if group.path == plan.source { 2 } else { 3 };
    }
    let input = [
        plan.arg(0, &uint(81.25f64.to_bits(), 64)),
        plan.arg(1, &uint(4.5f64.to_bits(), 64)),
    ];
    for case in 0..4 {
        let mut batch = input.clone();
        batch[0].object_net_guid = Some(68);
        batch[1].object_net_guid = Some(68);
        match case {
            1 => batch[1].object_net_guid = Some(70),
            2 => batch[1].raw_bits = Some(f64::INFINITY.to_le_bytes().to_vec().into()),
            3 => batch.swap(0, 1),
            _ => {}
        }
        project("12.04", Main, &plan.live(), &mut batch);
        if case == 0 {
            assert_eq!(batch[0].value_f64(), Some(81.25));
            assert_eq!(batch[1].value_f64(), Some(4.5));
        } else {
            assert!(batch.iter().all(|r| r.value.is_none()));
        }
    }
}

#[test]
fn ambient_audio_requires_a_live_instance_and_an_exact_envelope() {
    let name = "AmbAud_Bonsai_ASewer_Drips";
    let cache = "/Game/Audio/Core/AmbientAudio.AmbientAudio_C_ClassNetCache";
    let args = "/Game/Audio/Core/AmbientAudio.AmbientAudio_C:MulticastPlayAmbientAudio";
    let live = registry(Snapshot {
        groups: vec![
            Group::new(1, cache, 1).field(0, "MulticastPlayAmbientAudio", 3961977633),
            Group::new(2, args, 3).field(0, "RandomInt", 1312762680),
        ],
        guids: vec![
            Guid::new(101, 103, name),
            Guid::new(103, 105, "PersistentLevel"),
            Guid::new(105, 0, "Bonsai_Audio"),
        ],
    });
    let bits = calls(1, &[(0, layout(&[(0, uint(1 << 20, 32))]))]);
    assert_eq!(bits.len(), 66);
    let mut input = row(name, u32::MAX, WHOLE, 0, &bits);
    input.actor_net_guid = 101;
    input.compatible_checksum = None;
    let mut projector = Projector::new(BuildId::for_version("11.08").unwrap(), Main);
    let mut open = ActorRecord {
        event: "open",
        actor_net_guid: 101,
        channel_index: input.channel_index,
        packet_id: input.packet_id - 1,
        ..Default::default()
    };
    projector.packet(&live, std::slice::from_ref(&open), &mut []);
    let mut batch = vec![input.clone(); 3];
    batch[1].bit_count -= 1;
    batch[2].actor_net_guid += 2;
    open.event = "close";
    open.packet_id += 1;
    projector.packet(&live, &[open], &mut batch);
    assert_eq!(batch[0].raw_bits, input.raw_bits);
    let call = json_value(&batch[0]);
    assert_eq!(call["method"], "MulticastPlayAmbientAudio");
    assert_eq!(
        call["arguments"][0],
        json!({"handle":0,"name":"RandomInt","value":1048576})
    );
    assert!(batch[1..].iter().all(|f| f.value.is_none()));
    input.packet_id += 1;
    projector.packet(&live, &[], std::slice::from_mut(&mut input));
    assert!(input.value.is_none());
}

#[test]
fn announcer_requires_registered_event_and_empty_switch_strings() {
    let name = "AttackerAnnouncer";
    let cache = "/Game/Audio/VOComponent/CharacterVOComponents/AnnouncerVOComponent.AnnouncerVOComponent_C_ClassNetCache";
    let args = "/Game/Audio/VOComponent/BaseVOComponent.BaseVOComponent_C:TriggerVOLineToAll";
    let mut parameters = Plan::new(Route::AllSwitches)
        .snapshot
        .groups
        .into_iter()
        .find(|g| g.path == args)
        .unwrap();
    parameters.slots = 21;
    let live = registry(Snapshot {
        groups: vec![
            Group::new(1, cache, 3).field(1, "TriggerVOLineToAll", 1677810941),
            parameters
                .field(0, "Event", 2578340958)
                .field(1, "Priority", 2146801015)
                .field(2, "ToSelf", 733345932)
                .field(3, "ToAllies", 1572189330)
                .field(4, "ToEnemies", 58381699)
                .field(6, "QueueTimeout", 2140361407)
                .field(14, "RandomSeed", 421145256),
        ],
        guids: vec![
            Guid::new(68, 66, name),
            Guid::new(301, 303, "Play_VO_Announcer_Test"),
            Guid::new(303, 0, "/Game/Audio/Play_VO_Announcer_Test"),
            Guid::new(305, 303, "Play_VO_Announcer_Other"),
        ],
    });
    let make = |event, word| {
        let switches = dense(&[vec![(9, uint(0, 32)), (10, uint(word, 32))]]);
        let body = layout(&[
            (0, guid(event)),
            (1, uint(3, 3)),
            (2, uint(1, 1)),
            (3, uint(1, 1)),
            (4, uint(1, 1)),
            (6, uint(5_f64.to_bits(), 64)),
            (8, switches),
            (14, uint(47, 32)),
        ]);
        let bits = calls(3, &[(1, body)]);
        assert_eq!(bits.len(), 408);
        let mut field = row(name, u32::MAX, WHOLE, 0, &bits);
        field.object_net_guid = Some(68);
        field.compatible_checksum = None;
        field
    };
    let mut batch = [make(301, 0), make(305, 0), make(301, 1)];
    let actor = ActorRecord {
        event: "open",
        actor_net_guid: 66,
        channel_index: batch[0].channel_index,
        packet_id: batch[0].packet_id,
        class_path: Some("/Game/GameModes/Bomb/BombGameState.BombGameState_C".into()),
        ..Default::default()
    };
    let mut projector = Projector::new(BuildId::for_version("13.11").unwrap(), Main);
    projector.packet(&live, &[actor], &mut batch);
    let output = json_value(&batch[0]);
    assert_eq!(output["method"], "TriggerVOLineToAll");
    let arguments = &output["arguments"];
    assert_eq!(arguments[0]["value"], 301);
    assert_eq!(arguments[1]["value"], 3);
    assert_eq!(arguments[5]["value"], 5);
    assert_eq!(arguments[7]["value"], 47);
    let switches = &arguments[6]["value"]["edits"][0]["members"];
    assert_eq!(switches[0]["value"], "");
    assert_eq!(switches[1]["value"], "");
    assert!(batch[1..].iter().all(|r| r.value.is_none()));
}

#[test]
fn sparse_ground_changes_and_aliases_retain_the_source_names() {
    let ground = "/Script/DynamicVolume.GroundVolumeComponent";
    let cache = "/Script/DynamicVolume.GroundVolumeComponent_ClassNetCache";
    let live = registry(Snapshot {
        groups: vec![
            Group::new(1, ground, 46)
                .field(24, "bIsActive", 518428974)
                .field(25, "Status", 2380676387),
            Group::new(2, cache, 2).field(0, "FragmentInfo", 2225407835),
            Group::new(3, "/Script/ShooterGame.ModeComponent", 4).field(3, "NumModes", 2831944953),
        ],
        guids: vec![
            Guid::new(68, 66, "GroundVolume"),
            Guid::new(70, 66, "BurstMode"),
        ],
    });
    let mut payload = vec![true];
    for n in [10, 9, 0, 1, 35] {
        payload.uint(n, 32);
    }
    members(&mut payload, &[(24, vec![true]), (25, uint(3, 3))]);
    let mut tail = row(
        ground,
        0,
        UNPARSED_REP_LAYOUT_TAIL_FIELD_NAME,
        0,
        &calls(2, &[(0, payload)]),
    );
    tail.object_net_guid = Some(68);
    tail.compatible_checksum = None;
    let mut alias = row("BurstMode", 3, "", 0, &uint(2, 32));
    alias.field_name = None;
    alias.compatible_checksum = None;
    alias.object_net_guid = Some(70);
    let mut batch = [tail, alias];
    project("13.11", Main, &live, &mut batch);
    let change = &json_value(&batch[0])[0]["changes"][0];
    assert_eq!(change["active"], true);
    assert_eq!(change["status"], 3);
    assert_eq!(change["replication_id"], 35);
    assert_eq!(batch[1].value_i64(), Some(2));
    assert!(batch[1].field_name.is_none());
}

#[test]
fn voice_event_requires_the_registered_component_and_package() {
    let receiver = "/Game/Audio/VOComponent/AudBountyHunterVOComponent.AudBountyHunterVOComponent_C_ClassNetCache";
    let params = "/Game/Audio/VOComponent/BaseVOComponent.BaseVOComponent_C:TriggerVOLineToTeam";
    let live = registry(Snapshot {
        groups: vec![
            Group::new(1, receiver, 3).field(2, "TriggerVOLineToTeam", 2373596187),
            Group::new(2, params, 21)
                .field(0, "Event", 2578340958)
                .field(1, "Priority", 2146801015),
        ],
        guids: vec![
            Guid::new(68, 66, "AudBountyHunterVOComponent"),
            Guid::new(301, 303, "Play_Test"),
            Guid::new(303, 0, "/Game/WwiseAudio/Events/VO/Test/Play_Test"),
            Guid::new(305, 303, "Play_Other"),
        ],
    });
    let event = |id| {
        row(
            receiver,
            2,
            "TriggerVOLineToTeam.Event",
            2578340958,
            &guid(id),
        )
    };
    let mut batch = [
        event(301),
        event(305),
        event(307),
        event(301),
        row(
            receiver,
            2,
            "TriggerVOLineToTeam.Priority",
            2146801015,
            &uint(4, 3),
        ),
    ];
    for record in &mut batch {
        record.object_net_guid = Some(68);
    }
    batch[3].object_net_guid = Some(70);
    project("13.11", Main, &live, &mut batch);
    assert_eq!(batch[0].value_i64(), Some(301));
    assert!(batch[1..4].iter().all(|r| r.value.is_none()));
    assert_eq!(batch[4].value_i64(), Some(4));
}

#[test]
fn connection_updates_validate_subject_framing_without_projecting_identifiers() {
    let path = "/Game/GameModes/Common/BaseReplayPlayerState.BaseReplayPlayerState_C";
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
    let synthetic = [8, 4, 4, 4, 12].map(|len| "a".repeat(len)).join("-");
    let mut id = Vec::new();
    id.u8(248).fstring("Riot").fstring(&synthetic);
    let frame = |bits| {
        row(
            path,
            29,
            root,
            1349268968,
            &dense(&[vec![(30, bits), (31, vec![false]), (32, uint(2, 3))]]),
        )
    };
    let mut batch = [frame(id.clone()), frame(id[..id.len() - 1].to_vec())];
    project("13.11", Checkpoint, &live, &mut batch);
    let value = json_value(&batch[0]);
    let members = &value["edits"][0]["members"];
    assert_eq!(members[0]["value"], json!({"redacted":true}));
    assert_eq!(members[1]["value"], false);
    assert_eq!(members[2]["value"], 2);
    assert!(!batch[0].value_str().unwrap().contains(&synthetic));
    assert!(batch[1].value.is_none());
}

#[test]
fn handles_do_not_wrap_and_static_references_require_a_package_map_entry() {
    let actor = "/Game/Characters/Breach/S0/Ability_E/GameObject_Breach_E_SweetSpotFissure.GameObject_Breach_E_SweetSpotFissure_C";
    let live = registry(Snapshot {
        groups: vec![Group::new(1, actor, 18).field(15, "Handle", 2629161380)],
        ..Default::default()
    });
    let handle = |value| row(actor, 15, "Handle", 2629161380, &uint(value, 64));
    let mut batch = [handle(1 << 36 | 15), handle(1 << 63)];
    project("11.06", Main, &live, &mut batch);
    assert_eq!(batch[0].value_i64(), Some(1 << 36 | 15));
    assert!(batch[1].value.is_none());

    let component =
        "/Game/Characters/Paprika/Paprika_RangedUsableComponent.Paprika_RangedUsableComponent_C";
    let live = registry(Snapshot {
        groups: vec![Group::new(1, component, 5).field(3, "CooldownTimer", 3592444098)],
        ..Default::default()
    });
    let reference = |value| {
        let mut field = row(component, 3, "CooldownTimer", 3592444098, &guid(value));
        field.object_net_guid = Some(302);
        field
    };
    let mut batch = [reference(300), reference(301), reference(302), reference(0)];
    project("13.11", Checkpoint, &live, &mut batch);
    assert_eq!(batch[0].value_i64(), Some(300));
    assert!(batch[1..].iter().all(|r| r.value.is_none()));
}
