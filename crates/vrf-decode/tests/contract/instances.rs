#![forbid(unsafe_code)]

use super::support::{Plan, RELEASE, registry, row};
use vrf_data::reflection::{INSTANCE_BINDINGS, INSTANCE_METHODS};
use vrf_decode::{
    Packet, Route,
    Scope::{Checkpoint, Main},
    reflection::{Body, Decoder, Error, PreservedValue, RoleProof, RoleSource, Value},
    replicated,
};
use vrf_records::{
    ActorRecord, FieldRecord, UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME as WHOLE,
};
use vrf_testkit::{
    BitBuf, gameplay_effects as fx,
    replication::{array, calls, dense, guid, layout, uint},
    schema::{Group, Guid, Snapshot},
};

fn decoder() -> Decoder {
    Decoder::for_branch(RELEASE).unwrap()
}

pub(super) fn opaque(path: &str, h: u32, raw: &BitBuf) -> FieldRecord {
    let mut field = row(path, h, "", 0, raw);
    field.field_name = (h == u32::MAX).then(|| WHOLE.into());
    field.compatible_checksum = None;
    field
}

pub(super) fn opening(row: &FieldRecord, class: Option<&str>) -> ActorRecord {
    ActorRecord {
        time_ms: row.time_ms,
        packet_id: row.packet_id,
        channel_index: row.channel_index,
        actor_net_guid: row.actor_net_guid,
        event: "open",
        class_path: class.map(Into::into),
        ..Default::default()
    }
}

#[test]
fn unfiltered_candidate_indexes_remain_valid_in_source_order() {
    assert!(INSTANCE_BINDINGS.is_sorted_by_key(|b| b.group.instance.name));
    assert!(INSTANCE_METHODS.is_sorted_by_key(|m| m.instance.name));
    for x in INSTANCE_BINDINGS {
        let f = opaque(x.group.instance.name, x.handle, &vec![]);
        let missing =
            decoder().instance_property(vrf_records::PacketSchema::empty(), &f, Main, None);
        assert_eq!(missing, Some(Err(Error::Declaration)));
    }
    for m in INSTANCE_METHODS {
        let f = opaque(m.instance.name, u32::MAX, &vec![false]);
        let missing = decoder().instance_call(vrf_records::PacketSchema::empty(), &f, Main, None);
        assert_eq!(missing, Some(Err(Error::Declaration)));
    }
}

#[test]
fn registered_level_distinguishes_empty_omitted_and_explicit_calls() {
    let plate = "RespawningWallPlate2_2";
    let cache =
        "/Game/Interactable/WallPlates/RespawningWallPlate.RespawningWallPlate_C_ClassNetCache";
    let params = "/Game/Interactable/RespawningDestructible.RespawningDestructible_C:OnDie";
    let tables = registry(Snapshot {
        groups: vec![
            Group::new(1, cache, 3).field(1, "OnDie", 2178076575).field(
                2,
                "RoundBeginBroadcast",
                3486129426,
            ),
            Group::new(2, params, 2).field(0, "DamageCauser", 60302591),
        ],
        guids: vec![
            Guid::new(101, 103, plate),
            Guid::new(103, 105, "PersistentLevel"),
            Guid::new(105, 0, "Triad_Gameplay"),
        ],
    });
    let schema = tables.packet_schema();
    let mut fields = Vec::new();
    for (h, args, kind) in [
        (2, vec![], Body::ZeroBits),
        (1, layout(&[]), Body::Omitted),
        (1, layout(&[(0, guid(302))]), Body::Parameters),
    ] {
        let n = args.len() as u32;
        let mut field = opaque(plate, u32::MAX, &calls(3, &[(h, args)]));
        field.actor_net_guid = 101;
        let open = opening(&field, None);
        let call = decoder()
            .instance_call(schema, &field, Main, Some(&open))
            .unwrap()
            .unwrap();
        assert_eq!(call.method.body, kind);
        assert_eq!(call.body_bit_count, n);
        assert_eq!(call.body_bit_offset + n, field.bit_count);
        if kind == Body::Parameters {
            assert_eq!(call.scalar(0), Some(&Value::NetGuid(302)));
            let p = call.argument(0).unwrap();
            assert_eq!(p.bit_offset, call.body_bit_offset + 17);
            assert_eq!(p.bit_count, 16);
        } else {
            assert!(call.arguments.is_empty());
        }
        fields.push(field);
    }
    let open = opening(&fields[0], None);
    let mut invalid = fields[1].clone();
    invalid.group_path = "Unknown".into();
    fields.push(invalid);
    let packet = Packet::new(schema, &fields, std::slice::from_ref(&open));
    let windows = decoder().instances(Main).preserved_packet(packet).unwrap();
    assert_eq!(windows.len(), 4);
    assert_eq!(windows[3].value, Err(Error::Declaration));
    assert!(
        matches!(&windows[2].value.as_ref().unwrap().value, PreservedValue::Rpc(call) if call.arguments.len()==1)
    );
}

#[test]
fn close_applies_after_the_packet_and_reordered_batches_are_rejected() {
    let group = "PreventDeathDamageSection";
    let class = "/Game/Characters/Phoenix/Phoenix_PC.Phoenix_PC_C";
    let setup = Snapshot {
        groups: vec![
            Group::new(
                1,
                "/Script/ShooterGame.AttachedDamageSectionComponent_ClassNetCache",
                3,
            )
            .field(2, "MulticastNotifySetLife", 34054743),
            Group::new(
                2,
                "/Script/ShooterGame.DamageSectionComponent:MulticastNotifySetLife",
                3,
            )
            .field(1, "bNewAlive", 3653658445),
        ],
        guids: vec![Guid::new(68, 66, group)],
    };
    let make = |alive| {
        let mut field = opaque(
            group,
            u32::MAX,
            &calls(3, &[(2, layout(&[(1, vec![alive])]))]),
        );
        field.object_net_guid = Some(68);
        field
    };
    let good = make(true);
    let mut first = opening(&good, Some(class));
    let mut end = first.clone();
    first.packet_id -= 1;
    end.event = "dormant";
    let reg = registry(setup);
    let schema = reg.packet_schema();
    let mut stream = decoder().instances(Main);
    stream.packet(Packet::new(schema, &[], &[first])).unwrap();
    let batch = stream
        .packet(Packet::new(schema, &[good.clone(), make(false)], &[end]))
        .unwrap();
    assert_eq!(batch.calls.len(), 2);
    assert_eq!(
        batch.calls[0].value.as_ref().unwrap().life(),
        Some((None, true))
    );
    assert_eq!(
        batch.calls[1].value,
        Err(Error::Wire(replicated::Error::Value))
    );
    let mut after = good;
    after.packet_id += 1;
    let fields = [after];
    let packet = Packet::new(schema, &fields, &[]);
    assert_eq!(
        stream.packet(packet).unwrap().calls[0].value,
        Err(Error::Declaration)
    );
    assert_eq!(stream.packet(packet), Err(Error::Order));
    let mut other = decoder().instances(Main);
    let mut shifted = fields[0].clone();
    shifted.packet_id += 1;
    assert_eq!(
        other.packet(Packet::new(schema, &[fields[0].clone(), shifted], &[])),
        Err(Error::Order)
    );
}

#[test]
fn native_hole_carries_the_body_and_demands_dense_verified_vectors() {
    let path = "/Script/ShooterGame.MapTargetingStateComponent_ClassNetCache";
    let class = "/Game/Characters/Smonk/S0/Ability_E/MapTargetSmoke/Ability_Smonk_E_MapTargetSmokeV2.Ability_Smonk_E_MapTargetSmokeV2_C";
    let receiver = "/Game/Characters/States/StateComponent_RangeLimited_MultiMapTargeting.StateComponent_RangeLimited_MultiMapTargeting_C_ClassNetCache";
    let params = "/Script/ShooterGame.MapTargetingStateComponent:MulticastRespondToValidMapClick";
    let setup = Snapshot {
        groups: vec![
            Group::new(1, path, 12).field(9, "Other", 1),
            Group::new(2, receiver, 12)
                .field(3, "MulticastRespondToValidMapClick", 963423239)
                .field(0, "ClientMapClosed", 1788383080),
            Group::new(3, params, 4)
                .field(0, "WorldLocation", 2052180909)
                .field(1, "WorldLocation", 3965480401),
        ],
        guids: vec![Guid::new(68, 66, "MapTargetingState")],
    };
    let tables = registry(setup);
    let point = [1_f64, 2., 3.].map(|v| uint(v.to_bits(), 64)).concat();
    let read = |h, body: Option<BitBuf>| {
        let mut f = opaque(path, h, &body.clone().unwrap_or_default());
        if body.is_none() {
            f.raw_bits = None
        }
        f.object_net_guid = Some(68);
        let open = opening(&f, Some(class));
        decoder()
            .instance_call(tables.packet_schema(), &f, Main, Some(&open))
            .unwrap()
    };
    let clear = read(0, None).unwrap();
    assert_eq!(clear.body_bit_count, 0);
    let click = |n| layout(&[(0, array(n, &[(0, vec![(1, point.clone())])]))]);
    let accepted = read(3, Some(click(1))).unwrap();
    assert_eq!(accepted.body_bit_offset, 0);
    assert_eq!(accepted.body_bit_count, 281);
    assert_eq!(
        accepted.map_locations().unwrap()[0].to_array(),
        [1., 2., 3.]
    );
    assert_eq!(
        read(3, Some(click(2))),
        Err(Error::Wire(replicated::Error::Value))
    );
    assert_eq!(read(9, Some(click(1))), Err(Error::Declaration));
}

#[test]
fn properties_check_the_referenced_object_and_live_support_before_writing() {
    let path = "/Script/DynamicVolume.GroundVolumeComponent";
    let class = "/Game/Characters/AggroBot/S0/Ability_4/Patch_Aggrobot_C_ExplodeyPatch.Patch_Aggrobot_C_ExplodeyPatch_C";
    let setup = Snapshot {
        groups: vec![
            Group::new(1, path, 46)
                .field(4, "AttachChildren", 810359350)
                .field(5, "AttachChildren", 204961225),
        ],
        guids: vec![
            Guid::new(68, 66, "PatchVolume"),
            Guid::new(201, 68, "CapsuleComponent_0"),
            Guid::new(203, 66, "CapsuleComponent_0"),
        ],
    };
    let tables = registry(setup);
    let read = |id, scope| {
        let mut f = opaque("PatchVolume", 4, &dense(&[vec![(5, guid(id))]]));
        f.object_net_guid = Some(68);
        let open = opening(&f, Some(class));
        decoder()
            .instance_property(tables.packet_schema(), &f, scope, Some(&open))
            .unwrap()
    };
    let write = read(201, Main).unwrap();
    assert_eq!(write.binding.group.support, path);
    assert_eq!(write.array().unwrap().leaf_counts(), (1, 0));
    assert_eq!(read(203, Main), Err(Error::Wire(replicated::Error::Value)));
    assert_eq!(read(201, Checkpoint), Err(Error::Scope));
}

#[test]
fn original_effect_window_is_counted_once_with_its_header() {
    let mut plan = Plan::new(Route::GameplayEffects);
    plan.bound(68, 66, "AbilitiesAndBuffsComponent");
    plan.bound(301, 0, "Effect");
    plan.bound(191, 0, "Attribute");
    let body = fx::body(&fx::fields());
    let mut whole = opaque("AbilitiesAndBuffsComponent", u32::MAX, &fx::tail(1, &body));
    whole.object_net_guid = Some(68);
    let mut part = opaque("AbilitiesAndBuffsComponent", 1, &body);
    part.field_name = Some("_cnc_h1".into());
    part.object_net_guid = Some(68);
    let bits = whole.bit_count;
    let values = decoder()
        .instances(Main)
        .preserved_packet(Packet::new(
            plan.live().packet_schema(),
            &[part, whole],
            &[],
        ))
        .unwrap();
    assert_eq!(values.len(), 1);
    assert_eq!(values[0].row_index, 1);
    let window = values[0].value.as_ref().unwrap();
    assert_eq!(window.bit_count, bits);
    assert!(!window.tail);
    assert!(matches!(
        window.value,
        PreservedValue::GameplayEffects { .. }
    ));
}

#[test]
fn role_evidence_keeps_unbound_meshes_even_with_a_unique_wire_link() {
    let support = "/Game/Environment/Plummet/Blueprints/RespawningPlummetShootable.RespawningPlummetShootable_C";
    let name = |leaf: &str, id: u32| format!("{leaf}_UAID_{id:018X}_{id:010}");
    let owner = name("RespawningPlummetShootable", 111);
    let mut setup = Snapshot {
        groups: vec![
            Group::new(1, support, 20)
                .field(3, "216", 4109980037)
                .field(12, "215", 1710918439)
                .field(16, "Wires", 2412573141)
                .field(17, "Wires", 2457482947),
        ],
        guids: vec![
            Guid::new(111, 113, &owner),
            Guid::new(113, 115, "PersistentLevel"),
            Guid::new(115, 117, "Plummet_Gameplay"),
            Guid::new(117, 0, "/Game/Maps/Plummet/Plummet_Gameplay"),
        ],
    };
    let items = [201, 203, 205].map(|id| {
        setup
            .guids
            .push(Guid::new(id, 113, name("StaticMeshActor", id)));
        vec![(17, guid(id))]
    });
    let mut wires = opaque(&owner, 16, &dense(&items));
    wires.actor_net_guid = 111;
    let mut mesh = opaque(&name("StaticMeshActor", 201), 3, &uint(1, 3));
    mesh.actor_net_guid = 201;
    mesh.channel_index = 9;
    let mut control = opaque(&owner, 12, &uint(3, 3));
    control.actor_net_guid = 111;
    let mut invalid = opaque(&owner, 3, &uint(7, 3));
    invalid.actor_net_guid = 111;
    let tables = registry(setup);
    let actors = [opening(&wires, None), opening(&mesh, None)];
    let schema = tables.packet_schema();
    assert!(
        decoder()
            .instance_property(schema, &mesh, Main, Some(&actors[1]))
            .is_none()
    );
    let mut reader = decoder().roles(Main);
    reader
        .packet(Packet::new(
            schema,
            &[mesh, wires, control, invalid],
            &actors,
        ))
        .unwrap();
    let counts = reader.finish();
    assert_eq!(counts.wire_windows, 1);
    assert_eq!(counts.wire_references, 3);
    assert_eq!(counts.wire_links, [0, 1, 0]);
    assert_eq!(
        counts.writes[&(RoleSource::Plummet, RoleProof::Unbound, 3)],
        1
    );
    assert_eq!(
        counts.writes[&(RoleSource::Control, RoleProof::Accepted, 12)],
        1
    );
    assert_eq!(counts.writes[&(RoleSource::Control, RoleProof::Code, 3)], 1);
}
