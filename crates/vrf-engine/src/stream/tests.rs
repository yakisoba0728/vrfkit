#![forbid(unsafe_code)]

use super::*;
use vrf_base::Cursor;
use vrf_records::FieldValue;
use vrf_testkit::{
    frame::Frame,
    schema::{Group, Guid, Snapshot},
};

fn registry(snapshot: Snapshot) -> Registry {
    let frame = Frame::new(1.).schema(&snapshot).encode();
    let mut bits = Cursor::new(&frame);
    bits.take(64).unwrap();
    let mut registry = Registry::new();
    registry.apply(&mut bits).unwrap();
    registry
}

#[test]
fn only_table_streams_initialize_the_packet_readers() {
    for mode in [
        Mode::Records,
        Mode::Diagnostics(true),
        Mode::Diagnostics(false),
        Mode::Framing,
        Mode::Tables,
    ] {
        let stream = Stream::new(
            Transform::from_build(BuildId::for_version("13.02").unwrap()),
            0,
            ReadOptions::default(),
            mode,
            Registry::new(),
            None,
            0,
        );
        assert_eq!(stream.tables.is_some(), mode == Mode::Tables);
    }
}

#[test]
fn shared_rift_binding_survives_actor_only_opens_and_expires_on_a_typed_close() {
    let build = BuildId::for_version("13.02").unwrap();
    let name = "Usable_FakeRift";
    let binding = vrf_decode::reflection::Decoder::from(build)
        .instance_bindings(name, 1, Scope::Main)
        .next()
        .unwrap();
    let registry = registry(Snapshot {
        groups: vec![Group::new(1, binding.group.support, 9).field(1, "bIsActive", 2967469237)],
        guids: vec![Guid::new(68, 66, name)],
    });
    let mut actor = ActorRecord {
        channel_index: 4,
        actor_net_guid: 66,
        event: "open",
        class_path: Some(binding.group.instance.context.into()),
        ..Default::default()
    };
    let marker = |packet_id, value| FieldRecord {
        time_ms: 1,
        packet_id,
        channel_index: 4,
        actor_net_guid: 66,
        object_net_guid: Some(68),
        group_path: name.into(),
        handle: 1,
        field_name: None,
        compatible_checksum: None,
        bit_count: 1,
        raw_bits: Some(vec![1].into()),
        value,
    };

    let mut tables = TableProjectors::new(build, Scope::Main);
    tables.packet(&registry, std::slice::from_ref(&actor), &mut []);
    let occupied = marker(1, FieldValue::I64(7));
    let mut rows = [marker(1, FieldValue::None), occupied.clone()];
    tables.packet(&registry, &[], &mut rows);
    assert_eq!(rows, [marker(1, FieldValue::Bool(true)), occupied]);

    actor.event = "dormant";
    actor.packet_id = 2;
    let mut closed = [marker(2, FieldValue::Bool(false))];
    tables.packet(&registry, &[actor], &mut closed);
    assert_eq!(closed[0], marker(2, FieldValue::Bool(false)));
    let mut late = [marker(3, FieldValue::None)];
    tables.packet(&registry, &[], &mut late);
    assert_eq!(late[0], marker(3, FieldValue::None));
}

#[test]
fn world_timer_requires_an_open_in_this_checkpoint_and_expires_on_close() {
    let build = BuildId::for_version("13.04").unwrap();
    let name = "BeforePostRoundTransitionSyncTimer";
    let registry = registry(Snapshot {
        groups: vec![
            Group::new(1, "/Script/ShooterGame.SyncedTimerComponent", 5).field(
                3,
                "NetExpireTime",
                3801553272,
            ),
        ],
        guids: vec![Guid::new(68, 66, name)],
    });
    let mut actor = ActorRecord {
        channel_index: 4,
        actor_net_guid: 66,
        event: "open",
        class_path: Some("/Game/GameModes/Bomb/BombGameState.BombGameState_C".into()),
        ..Default::default()
    };
    let timer = |packet_id, value| FieldRecord {
        time_ms: 1,
        packet_id,
        channel_index: 4,
        actor_net_guid: 66,
        object_net_guid: Some(68),
        group_path: name.into(),
        handle: 3,
        field_name: None,
        compatible_checksum: None,
        bit_count: 32,
        raw_bits: Some(f32::MIN.to_le_bytes().to_vec().into()),
        value,
    };

    let mut checkpoint = TableProjectors::new(build, Scope::Checkpoint);
    checkpoint.packet(&registry, std::slice::from_ref(&actor), &mut []);
    let occupied = timer(1, FieldValue::I64(7));
    let mut rows = [timer(1, FieldValue::None), occupied.clone()];
    let mut other = TableProjectors::new(build, Scope::Checkpoint);
    other.packet(&registry, &[], &mut rows);
    assert_eq!(rows, [timer(1, FieldValue::None), occupied.clone()]);
    checkpoint.packet(&registry, &[], &mut rows);
    assert_eq!(rows, [timer(1, FieldValue::F64(f32::MIN.into())), occupied]);

    actor.event = "close";
    actor.packet_id = 2;
    checkpoint.packet(&registry, &[actor], &mut []);
    let mut late = [timer(3, FieldValue::None)];
    checkpoint.packet(&registry, &[], &mut late);
    assert_eq!(late, [timer(3, FieldValue::None)]);
}

#[test]
fn match_and_combat_companions_share_the_last_bytes_of_a_packet() {
    use vrf_decode::wire::PACKET_LIMIT;

    let build = BuildId::for_version("13.01").unwrap();
    let controller =
        "/Game/Characters/_Core/BaseReplayController.BaseReplayController_C_ClassNetCache";
    let destructible =
        "/Game/Interactable/RespawningDestructible.RespawningDestructible_C_ClassNetCache";
    let registry = registry(Snapshot {
        groups: vec![
            Group::new(1, controller, 138).field(27, "ClientOnWinningTeam", 3240549190),
            Group::new(2, destructible, 2).field(0, "OnDie", 2178076575),
        ],
        ..Default::default()
    });
    let omitted = |path: &str, handle, name: &str| FieldRecord {
        time_ms: 1,
        packet_id: 7,
        channel_index: 4,
        actor_net_guid: 66,
        object_net_guid: None,
        group_path: path.into(),
        handle,
        field_name: Some(name.into()),
        compatible_checksum: None,
        bit_count: 9,
        raw_bits: Some(vec![0, 0].into()),
        value: FieldValue::None,
    };
    let team = omitted(controller, 27, "ClientOnWinningTeam");
    let death = omitted(destructible, 0, "OnDie");
    let team_text = r#"{"method":"ClientOnWinningTeam","body":"omitted","arguments":[]}"#;
    let death_text = r#"{"method":"OnDie","omitted":true,"arguments":{}}"#;

    // Repeated paths are charged once per row, even when sharing an Arc.
    let mut padding = omitted("", 0, "");
    padding.value = FieldValue::Str("prior".into());
    padding.group_path = "x".repeat(64 << 10).into();
    let mut rows = vec![padding; 1016];
    let first = rows.len();
    rows.extend([team, death]);
    rows[0].group_path = "".into();
    let used =
        size_of_val(rows.as_slice()) + rows.iter().map(FieldRecord::variable_bytes).sum::<usize>();
    for short in [0, 1] {
        let available = team_text.len() + death_text.len() - short;
        rows[0].group_path = "x".repeat(PACKET_LIMIT - used - available).into();
        let mut packet = rows.clone();
        TableProjectors::new(build, Scope::Main).packet(&registry, &[], &mut packet);
        assert!(packet[..first] == rows[..first]);
        let mut expected = rows[first..].to_vec();
        expected[0].value = FieldValue::Str(team_text.into());
        if short == 0 {
            expected[1].value = FieldValue::Str(death_text.into());
        }
        assert_eq!(packet[first..], expected);
    }
}
