#![forbid(unsafe_code)]

//! Exercise the public reader against independently encoded packet declarations.
//! All declarations are selected by the typed table order and scope masks.

use super::support::{registry, row};
use vrf_data::reflection::{
    ANALYTICS, ARRAYS, Binding, Body, HandleModifier, Kind, METHODS, Method, PROPERTIES,
    ParameterGroup, ParameterKind,
};
use vrf_decode::{
    BuildId, Scope,
    reflection::{AbilityCommand, Decoder, MethodCall, Name},
};
use vrf_records::{FieldRecord, FieldValue, Registry};
use vrf_testkit::{
    BitBuf, BitWrite,
    replication::{array, guid, layout, uint},
    schema::{Group, Guid, Snapshot},
};

fn sample(kind: Kind) -> BitBuf {
    use Kind::*;
    let mut b = BitBuf::new();
    match kind {
        Flag => b.bit(false),
        Code(width) => b.uint(1, width.into()),
        F32 => b.f32(1.25),
        F64 => b.f64(2.5),
        I32 | U32 | Word => b.u32(7),
        I64 | U64 => b.u64(87),
        NetGuid | Packed => b.int_packed(14),
        Name => b.bit(true).int_packed(24),
        AttributePath => b.i32(1).bit(false).fstring("Amount").i32(0).int_packed(5),
        TaggedString => b.bit(true).fstring("Amount"),
        String => b.fstring("Amount"),
        Subject | UniqueSubject => {
            if kind == UniqueSubject {
                b.u8(248).fstring("Riot");
            }
            let digits = [8, 4, 4, 4, 12].map(|n| "0".repeat(n)).join("-");
            b.fstring(&digits)
        }
        Text => b.u32(0).u8(255).i32(0),
        Vector | Triple => b.f64(-4.).f64(6.).f64(8.),
        Quantized(_) => b.quantized_vector([6, -2, 11], true),
        Rotation => b.rotator([Some(4), None, Some(109)], 16),
        Normal => b.u16(32768).u16(32768).u16(65535),
    };
    b
}

fn binding_input(b: &Binding) -> (Registry, FieldRecord) {
    let mut outer = Group::new(1, b.receiver, b.slots);
    let mut snapshot = Snapshot::default();
    if let Some(arg) = b.argument {
        let (function, param) = b.name.split_once('.').unwrap();
        outer = outer.field(b.handle, function, arg.function_checksum);
        snapshot
            .groups
            .push(Group::new(2, arg.group, arg.slots).field(
                arg.handle,
                param,
                b.compatible_checksum,
            ));
    } else {
        outer = outer.field(b.handle, b.name, b.compatible_checksum);
    }
    if let Some(counter) = b.counter() {
        outer = outer.field(counter.handle(), counter.name(), counter.crc());
    }
    snapshot.groups.push(outer);
    let payload = b.kind().map_or_else(|| array(0, &[]), sample);
    let mut field = row(
        b.receiver,
        b.handle,
        b.name,
        b.compatible_checksum,
        &payload,
    );
    field.object_net_guid = b.component.then_some(68);
    (registry(snapshot), field)
}

#[test]
fn scalar_projection_requires_the_entire_canonical_string() {
    for (kind, text) in [
        (Kind::Name, "24"),
        (Kind::Vector, "(-4,6,8)"),
        (Kind::Triple, "(-4,6,8)"),
        (Kind::Text, r#"{"flags":0,"history":255,"kind":"empty"}"#),
    ] {
        let binding = PROPERTIES
            .iter()
            .find(|b| {
                b.kind() == Some(kind)
                    && !b.name.ends_with('*')
                    && (kind != Kind::Triple || b.name == "MulticastAddSmokeScreenPoint.249")
            })
            .unwrap();
        let (registry, mut field) = binding_input(binding);
        let (build, scope) = BuildId::ALL
            .into_iter()
            .flat_map(|build| Scope::ALL.into_iter().map(move |scope| (build, scope)))
            .find(|&(build, scope)| binding.coverage.contains(build, scope))
            .unwrap();
        let reader = Decoder::from(build);
        for expected in [text.to_owned(), text[1..].to_owned(), format!("{text}x")] {
            let valid = expected == text;
            field.value = FieldValue::Str(expected);
            let result = reader
                .scalar(registry.packet_schema(), &field, scope)
                .unwrap();
            if valid {
                assert_eq!(result.unwrap().binding, binding);
            } else {
                assert_eq!(
                    result.unwrap_err(),
                    vrf_decode::reflection::Error::Projection
                );
            }
        }
    }
}

#[test]
fn every_measured_binding_observes_the_live_receiver_and_owner() {
    let mut accepted = [0; 3];
    let mut templates = 0;
    for (i, bindings) in [PROPERTIES, ARRAYS, ANALYTICS].into_iter().enumerate() {
        for binding in bindings {
            let (registry, field) = binding_input(binding);
            let mut wrong_owner = field.clone();
            wrong_owner.actor_net_guid = 0;
            let schema = registry.packet_schema();
            for build in BuildId::ALL {
                let reader = Decoder::from(build);
                for scope in Scope::ALL {
                    if !binding.coverage.contains(build, scope) {
                        continue;
                    }
                    let check = |r: &FieldRecord| match i {
                        0 => reader.scalar(schema, r, scope).unwrap().map(|v| v.binding),
                        1 => reader.array(schema, r, scope).unwrap().map(|v| {
                            assert!(v.delta.edits.is_empty());
                            v.binding
                        }),
                        _ => reader.analytics(schema, r, scope).unwrap().map(|values| {
                            assert_eq!(values.len(), 1);
                            assert_eq!(values[0].compatible_checksum, binding.compatible_checksum);
                            assert_eq!(
                                (values[0].bit_offset, values[0].bit_count),
                                (0, r.bit_count)
                            );
                            binding
                        }),
                    };
                    if binding.name.ends_with('*') {
                        assert!(check(&field).is_err());
                        templates += 1;
                    } else {
                        assert_eq!(
                            check(&field),
                            Ok(binding),
                            "{build:?} {scope:?} {binding:?}"
                        );
                        accepted[i] += 1;
                    }
                    assert!(check(&wrong_owner).is_err());
                }
            }
        }
    }
    assert!(templates > 0);
    assert!(accepted.into_iter().all(|n| n > 0));
}

fn support(snapshot: &mut Snapshot, modifier: HandleModifier, group: ParameterGroup) {
    snapshot.guids.push(Guid::new(68, 66, modifier.component()));
    let ghost = HandleModifier::GhostInput;
    for base in [ghost.parameters(), ghost.agreeing().unwrap()] {
        if base != group {
            let index = snapshot.groups.len() as u32 + 3;
            snapshot.groups.push(
                Group::new(index, base.path, base.slots)
                    .field(0, "CallingPlayer", 1_044_773_357)
                    .field(1, "NewValue", 2_686_166_430),
            );
        }
    }
}

fn text_choice() -> BitBuf {
    let mut b = BitBuf::new();
    b.u32(0)
        .u8(11)
        .bit(false)
        .fstring("Choices")
        .i32(0)
        .fstring(&"z".repeat(60));
    assert_eq!(b.len(), 689);
    b
}

struct Input {
    rows: Vec<FieldRecord>,
    live: Registry,
    payload: BitBuf,
    template: bool,
}

fn invoke(decoder: Decoder, m: &Method) -> Input {
    let mut snapshot = Snapshot {
        groups: vec![Group::new(1, m.receiver, m.slots).field(
            m.handle,
            m.name,
            m.compatible_checksum,
        )],
        ..Snapshot::default()
    };
    let mut rows = Vec::new();
    let mut template = false;
    let make_row = |name: &str, checksum, bits: &BitBuf| {
        let mut field = row(m.receiver, m.handle, name, checksum, bits);
        field.object_net_guid = m.component.then_some(68);
        field
    };
    let payload = if let Some(group) = m.parameters {
        let mut params = Group::new(2, group.path, group.slots);
        let mut wire = Vec::new();
        let modifier = decoder.catalog(Scope::Main).handle_modifier(m.receiver);
        if let Some(source) = modifier {
            support(&mut snapshot, source, group);
            if source == HandleModifier::GhostInput {
                params = params.field(1, "NewValue", 2_686_166_430);
            }
        }
        for h in m.handles() {
            let spec = decoder.parameter_binding(m, h, Scope::Main).unwrap();
            params = params.field(h, spec.name, spec.compatible_checksum);
            let body = match spec.kind {
                ParameterKind::Enum(3) if m.name == "MulticastTransitionToState" => uint(4, 3),
                ParameterKind::Enum(w) => uint(1, w.into()),
                ParameterKind::Scalar(Kind::I32) if spec.name == "DaggersRemaining" => uint(5, 32),
                ParameterKind::Scalar(Kind::Flag) if spec.name == "PlayerMovingInSlowField" => {
                    vec![true]
                }
                ParameterKind::Scalar(Kind::NetGuid) if spec.name == "AttributeOwner" => guid(5),
                ParameterKind::Scalar(Kind::Text) if modifier.is_some() => text_choice(),
                ParameterKind::Scalar(kind) => sample(kind),
                ParameterKind::Array => array(0, &[]),
            };
            template |= spec.name.ends_with('*');
            let label = format!("{}.{}", m.name, spec.name);
            let mut field = make_row(&label, spec.compatible_checksum, &body);
            if modifier.is_some() {
                field.compatible_checksum = None;
                field.field_name = Some(format!("{}._h{h}", m.name).into());
            }
            rows.push(field);
            wire.push((h, body));
        }
        snapshot.groups.push(params);
        layout(&wire)
    } else {
        let marker = match m.body {
            Body::Omitted => layout(&[]),
            Body::ZeroBits => Vec::new(),
            Body::Parameters => panic!("missing argument declaration"),
        };
        let mut field = make_row(m.name, 0, &marker);
        field.compatible_checksum = None;
        if marker.is_empty() {
            field.raw_bits = None;
        }
        rows.push(field);
        marker
    };
    Input {
        rows,
        live: registry(snapshot),
        payload,
        template,
    }
}

fn verify_views(call: &MethodCall) {
    let name = call.method.name;
    use AbilityCommand as A;
    let transmitted = call.method.body == Body::Parameters;
    let expected = match name {
        "MulticastSetNetExpireTime" => Some(A::SetNetExpireTime(1.25)),
        "MulticastSetTimerDuration" => Some(A::SetTimerDuration(Some(1.25))),
        "MulticastStopTimer" => Some(A::StopTimer),
        "ClientResetStateMachine" => Some(A::ResetStateMachine),
        "MulticastTransitionToState" => Some(A::TransitionToState(4)),
        "CallPlayerMovingInSlowField" => {
            Some(A::PlayerMovingInSlowField(transmitted.then_some(true)))
        }
        "Multicast Update Daggers" => Some(A::UpdateDaggers(transmitted.then_some(5))),
        "Trigger Zone Warning" => Some(A::TriggerZoneWarning {
            distance_remaining: 2.5,
        }),
        "Reset Segment" => Some(A::ResetSegment {
            new_location: [-4., 6., 8.].into(),
        }),
        _ => None,
    };
    assert_eq!(call.ability_command(), expected, "{name}");
    assert_eq!(
        call.voice_line().is_some(),
        matches!(name, "TriggerVOLineToTeam" | "TriggerVOLineToAll")
    );
    assert_eq!(
        call.placement().is_some(),
        matches!(
            name,
            "MulticastAddAnchor" | "MulticastAddSmokeScreenPoint" | "MulticastAddTunnelPoint"
        )
    );
    assert_eq!(
        call.bomb_event().is_some(),
        name.starts_with("Bomb") && name.ends_with("RPC")
    );
    assert_eq!(call.alarm().is_some(), name == "SoundTheAlarm");
    assert_eq!(call.orb_pickup().is_some(), name == "OrbPickedUpRPC");
    assert_eq!(
        call.map_locations().is_some(),
        matches!(
            name,
            "MulticastRespondToValidSingleMapClick" | "MulticastRespondToValidMapClick"
        )
    );
    assert_eq!(
        call.force_cleanup().is_some(),
        name == "NetMulticastEnforceEndOfLifeCleanup"
    );
    let life = matches!(
        name,
        "MulticastReceivePlayerDownedEvent_Base"
            | "MulticastReceivePlayerDownedEvent_Point"
            | "MulticastReceivePlayerTemporaryDeathEvent_Base"
            | "MulticastReceivePlayerTemporaryDeathEvent_Point"
    );
    assert_eq!(call.life_notification().is_some(), life);
    if let Some(notice) = call.life_notification() {
        assert_eq!(
            notice.second_equippable.is_some(),
            call.named("EquippableUsed").count() == 2
        );
        assert_eq!(notice.point.is_some(), name.ends_with("_Point"));
    }
    let effect = matches!(
        name,
        "ReplayPlayOneShotEffectAtLocation"
            | "ClientPlayOneShotEffectAtLocation"
            | "MulticastPlayOneShotEffect"
            | "MulticastPlayOneShotEffectFromClient"
            | "MulticastPlayContinuousEffect"
            | "MulticastPlayContinuousEffectFromClient"
            | "MulticastUpdateContinuousEffect"
            | "ReplayRecordOneShotEffect"
            | "ReplayRecordContinuousEffect"
    );
    assert_eq!(call.effect().is_some(), effect);
    if let Some(command) = call.effect() {
        assert_eq!(
            command.timestamp.is_some(),
            name.starts_with("ReplayRecord")
        );
        assert_eq!(command.manager.is_some(), name.ends_with("FromClient"));
        if let Some(key) = command.id {
            assert_eq!(key.source_id, &Name::Index(24));
            assert_eq!(key.effect_id, 87);
        }
    }
    match name {
        "Multicast_OnInPerilAttributeChanged" => {
            assert_eq!(call.in_peril().unwrap().name, "Amount")
        }
        "ClientNotifyValueChanged" => assert!(call.modifier_change().is_some()),
        "MulticastItemPickedUp" => assert!(call.item_pickup().is_some()),
        "MulticastEnterPlayspace" => assert!(call.playspace().is_some()),
        "MulticastNotifyKilledEnemy" => assert!(call.kill_notice().is_some()),
        "ClientResetRemoteMovementPrediction" => assert!(call.prediction_reset().is_some()),
        "NetMulticastUpdateNodeGrid" => assert!(call.node_grid().is_some()),
        "NetMulticastApplyForceModule" | "NetMulticastRemoveForceModule" => {
            assert!(call.force_module().is_some())
        }
        "NetMulticastMakeGunRequest"
        | "NetMulticastCancelGunRequest"
        | "NetMulticastFulfillGunRequest" => assert!(call.gun_request().is_some()),
        "ClientGamePhaseBegin"
        | "ClientGamePhaseEnded"
        | "MulticastSetPhase"
        | "OnPhaseChangeEvent" => assert_eq!(call.phase_code(), Some(1)),
        _ => {}
    }
}

#[test]
fn every_measured_method_shape_selects_one_mask_and_preserves_offsets() {
    let mut accepted = 0;
    let mut templates = 0;
    for m in METHODS {
        for build in BuildId::ALL {
            assert!(!m.coverage.contains(build, Scope::Checkpoint));
            if !m.coverage.contains(build, Scope::Main) {
                continue;
            }
            let reader = Decoder::from(build);
            let input = invoke(reader, m);
            let (raw, bits) = input.payload.finish();
            let decoded = reader.method_call(&input.live, Scope::Main, &input.rows, &raw, bits);
            if input.template {
                assert!(decoded.is_err());
                templates += 1;
                continue;
            }
            let call = decoded.unwrap_or_else(|e| panic!("{build:?} {m:?} {e}"));
            accepted += 1;
            assert_eq!(call.method, m);
            assert_eq!(call.payload_bits, bits);
            assert!(m.handles().eq(call.arguments.iter().map(|p| p.handle)));
            assert_eq!(
                call.parameter_bits,
                call.arguments.iter().map(|p| p.bit_count).sum::<u32>()
            );
            for param in &call.arguments {
                let field = &input.rows[param.row_index];
                let start = param.bit_offset as usize;
                let end = start + param.bit_count as usize;
                let (raw, _) = input.payload[start..end].to_vec().finish();
                assert_eq!(field.raw_bits.as_deref(), Some(raw.as_slice()));
                assert_eq!(field.bit_count, param.bit_count);
                assert!(
                    reader
                        .parameter_binding(m, param.handle, Scope::Checkpoint)
                        .is_none()
                );
            }
            verify_views(&call);
        }
    }
    assert_eq!(METHODS.len(), 2949);
    assert!(templates > 0 && accepted > METHODS.len());
}
