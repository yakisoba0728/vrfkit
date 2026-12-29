use super::super::{table, tests::payload};
use super::*;
use crate::FieldValue;
use crate::gameplay::tests::{group_sized, set_field};
use crate::wire::reflection::{BombEvent, EffectPose, Name};
use crate::wire::tests::field;
use crate::wire::{Capture, Route, Routes, Value as WireValue};
use std::collections::BTreeSet;
use vrf_schema::{NetGuidCache, NetworkGuid};
use vrf_testkit::{BitWrite, BitWriter};

fn pick(name: &str, body: Body) -> &'static Method {
    let d = Decoder::for_version("13.11").unwrap();
    registry::all()
        .find(|m| m.name == name && m.body == body && m.coverage.contains(d, Scope::Main))
        .unwrap()
}

struct Fixture {
    decoder: Decoder,
    cache: NetGuidCache,
    method: &'static Method,
    rows: Vec<FieldRecord>,
    bits: BitWriter,
}

impl Fixture {
    fn new(method: &'static Method, decoder: Decoder) -> Self {
        let mut cache = NetGuidCache::new();
        group_sized(
            &mut cache,
            1,
            method.receiver,
            method.slots,
            [(method.handle, method.name, method.compatible_checksum)],
        );
        let mut bits = BitWriter::new();
        let mut rows = Vec::new();
        let source = |name: &str, c, raw: &[u8]| {
            let mut row = field(method.receiver, method.handle, name, c, raw);
            if !method.component {
                row.object_net_guid = None;
            }
            row
        };
        if let Some(group) = method.parameters {
            group_sized(&mut cache, 2, group.path, group.slots, []);
            let placeholders = modifiers::handle_only(decoder, method.receiver);
            if placeholders {
                let selected = method.receiver == modifiers::CHANGE;
                let leaf = if selected {
                    "CharacterChangeModifier"
                } else {
                    "GhostInputModifier"
                };
                cache
                    .set_net_guid_path(6, leaf, Some(NetworkGuid(4)))
                    .unwrap();
                for (index, base) in [(3, "BaseBoolModifier"), (4, "BaseBoolInputModifier")] {
                    let path = format!(
                        "/Game/GameModes/Modifiers/{base}.{base}_C:ClientNotifyValueChanged"
                    );
                    if path != group.path {
                        group_sized(
                            &mut cache,
                            index,
                            path,
                            3,
                            [
                                (0, "CallingPlayer", 1044773357),
                                (1, "NewValue", 2686166430),
                            ],
                        );
                    }
                }
                if !selected && method.handles().count() == 1 {
                    set_field(&mut cache, 2, 1, "NewValue", 2686166430);
                }
            }
            bits.bit(false);
            for h in method.handles() {
                let spec = registry::argument(decoder, Scope::Main, group, h).unwrap();
                set_field(&mut cache, 2, h, spec.name, spec.crc);
                let (raw, width) = match spec.kind {
                    ParameterKind::Array => (vec![0; 2], 16),
                    ParameterKind::Scalar(Kind::String) if spec.name == "AttributeName" => {
                        BitWriter::new().fstring("Test").finish()
                    }
                    ParameterKind::Scalar(Kind::NetGuid) if spec.name == "AttributeOwner" => {
                        BitWriter::new().int_packed(3).finish()
                    }
                    ParameterKind::Scalar(Kind::NetGuid) if placeholders => {
                        BitWriter::new().int_packed(8).finish()
                    }
                    ParameterKind::Scalar(Kind::Text) if placeholders => BitWriter::new()
                        .u32(0)
                        .u8(11)
                        .bit(false)
                        .fstring("Table")
                        .i32(0)
                        .fstring(&"K".repeat(62))
                        .finish(),
                    ParameterKind::Scalar(kind) => payload(kind),
                    ParameterKind::Enum(w) => payload(Kind::Code(w)),
                };
                let mut row = source(&format!("{}.{}", method.name, spec.name), spec.crc, &raw);
                if placeholders {
                    row.compatible_checksum = None;
                    row.field_name = Some(format!("{}._h{h}", method.name).into());
                }
                row.bit_count = width;
                rows.push(row);
                bits.int_packed(h + 1).int_packed(width);
                for i in 0..width {
                    bits.bit(raw[(i / 8) as usize] & (1 << (i % 8)) != 0);
                }
            }
            bits.int_packed(0);
        } else {
            let mut row = source(method.name, 0, &[0, 0]);
            row.compatible_checksum = None;
            if method.body == Body::ZeroBits {
                row.raw_bits = None;
                row.bit_count = 0;
            } else {
                bits.bit(false).int_packed(0);
                row.bit_count = 9;
            }
            rows.push(row);
        }
        Self {
            decoder,
            cache,
            method,
            rows,
            bits,
        }
    }

    fn read(&self) -> Result<MethodCall, Error> {
        let (raw, bits) = self.bits.finish();
        self.decoder.method_call(
            PacketSchema(&self.cache),
            Scope::Main,
            &self.rows,
            &raw,
            bits,
        )
    }

    fn capture(&self, routes: Routes) -> Capture {
        let mut capture = Capture::new("++Ares-Core+release-13.11", routes);
        let (raw, bits) = self.bits.finish();
        let window = BitReader::with_bit_len(&raw, bits.into()).unwrap();
        let m = self.method;
        let call = capture.capture_call(m.receiver, m.handle, Some(m.name), &window);
        let group = m.parameters.unwrap().path;
        for (i, h) in m.handles().enumerate() {
            capture.rpc(&self.cache, &self.rows[..=i], group, h);
        }
        if let Some(call) = call {
            capture.call(&self.cache, &self.rows, 0, Some(group), call);
        }
        capture.block(&self.cache, &self.rows);
        capture
    }

    fn current(name: &str, body: Body) -> Self {
        Self::new(pick(name, body), Decoder::for_version("13.11").unwrap())
    }
}

#[test]
fn all_archived_method_shapes_are_unambiguous_in_their_measured_builds() {
    let mut names = BTreeSet::new();
    let mut identities = BTreeSet::new();
    let mut shapes = BTreeSet::new();
    let mut methods = 0;
    let mut refused_templates = 0;
    for m in registry::all() {
        methods += 1;
        names.insert(m.name);
        identities.insert((m.receiver, m.name, m.handle));
        for version in table::VERSIONS {
            let d = Decoder::for_version(version).unwrap();
            assert!(!m.coverage.contains(d, Scope::Checkpoint));
            if !m.coverage.contains(d, Scope::Main) {
                continue;
            }
            assert!(shapes.insert((version, m.receiver, m.handle, m.body as u8, m.handles)));
            let data = Fixture::new(m, d);
            if data
                .rows
                .iter()
                .any(|r| r.field_name.as_deref().unwrap().ends_with('*'))
            {
                assert!(data.read().is_err());
                refused_templates += 1;
                continue;
            }
            let call = data
                .read()
                .unwrap_or_else(|e| panic!("{version} {} {} {e}", m.receiver, m.name));
            assert_eq!(call.method, m);
            check_commands(version, &call);
            for arg in &call.arguments {
                let spec = d.parameter_binding(m, arg.handle, Scope::Main).unwrap();
                assert_eq!(spec.name, arg.name);
                assert_eq!(spec.compatible_checksum, arg.compatible_checksum);
                assert_eq!(spec.kind, arg.kind);
                assert!(
                    d.parameter_binding(m, arg.handle, Scope::Checkpoint)
                        .is_none()
                );
            }
            assert!(d.parameter_binding(m, 64, Scope::Main).is_none());
            match m.name {
                "MulticastAddTunnelPoint"
                | "MulticastAddAnchor"
                | "MulticastAddSmokeScreenPoint" => {
                    assert_eq!(
                        call.placement().unwrap().projectile.is_some(),
                        call.argument(3).is_some()
                    );
                }
                "Multicast_OnInPerilAttributeChanged" => {
                    let attribute = call.in_peril().unwrap();
                    assert_eq!((attribute.name, attribute.owner), ("Test", 3));
                    assert_ne!(attribute.old.is_some(), attribute.new.is_some());
                }
                "NetMulticastMakeGunRequest"
                | "NetMulticastFulfillGunRequest"
                | "NetMulticastCancelGunRequest" => {
                    assert_eq!(
                        call.gun_request().unwrap().fulfilling_player.is_some(),
                        call.argument(2).is_some()
                    );
                }
                "MulticastItemPickedUp" => assert_eq!(
                    call.item_pickup().unwrap().current_was_dropped.is_some(),
                    call.argument(1).is_some()
                ),
                "MulticastEnterPlayspace" => assert!(call.playspace().is_some()),
                "MulticastNotifyKilledEnemy" => assert!(call.kill_notice().is_some()),
                "ClientNotifyValueChanged" => assert!(call.modifier_change().is_some()),
                "ClientResetRemoteMovementPrediction" => {
                    assert_eq!(
                        call.prediction_reset().unwrap().is_possess.is_some(),
                        m.body == Body::Parameters
                    );
                }
                "NetMulticastUpdateNodeGrid" => assert_eq!(
                    call.node_grid().unwrap().nodes.is_some(),
                    call.argument(7).is_some()
                ),
                "NetMulticastApplyForceModule" | "NetMulticastRemoveForceModule" => {
                    assert!(call.force_module().is_some())
                }
                "ClientGamePhaseBegin"
                | "ClientGamePhaseEnded"
                | "MulticastSetPhase"
                | "OnPhaseChangeEvent" => assert_eq!(call.phase_code(), Some(1)),
                _ => assert!(call.placement().is_none()),
            }
            assert!(call.arguments.iter().map(|a| a.handle).eq(m.handles()));
            assert_eq!(call.payload_bits as usize, data.bits.len());
            assert_eq!(
                call.parameter_bits,
                call.arguments.iter().map(|a| a.bit_count).sum::<u32>()
            );
        }
    }
    assert_eq!((names.len(), identities.len(), methods), (291, 1047, 2949));
    assert!(refused_templates > 0);
}

fn check_commands(version: &str, call: &MethodCall) {
    let n = call.method.name;
    let voice = call.voice_line();
    assert_eq!(
        voice.is_some(),
        matches!(n, "TriggerVOLineToAll" | "TriggerVOLineToTeam")
    );
    if let Some(v) = voice {
        assert_eq!(v.priority, 1);
        assert_eq!(v.to_enemies.is_some(), n == "TriggerVOLineToAll");
        assert_eq!(
            v.switches.is_some(),
            call.arguments
                .iter()
                .any(|a| a.name.ends_with("SwitchArray"))
        );
    }
    let life = call.life_notification();
    assert_eq!(
        life.is_some(),
        matches!(
            n,
            "MulticastReceivePlayerTemporaryDeathEvent_Base"
                | "MulticastReceivePlayerTemporaryDeathEvent_Point"
                | "MulticastReceivePlayerDownedEvent_Base"
                | "MulticastReceivePlayerDownedEvent_Point"
        )
    );
    if let Some(v) = life {
        assert_eq!(v.point.is_some(), n.ends_with("_Point"));
        assert_eq!(v.equippable, 0);
        assert_eq!(
            v.second_equippable,
            (call.named("EquippableUsed").count() == 2).then_some(0)
        );
        assert_eq!(v.changes, call.array_named("LifeChangeEvents"));
        assert_eq!(
            matches!(
                v.participants,
                crate::wire::reflection::LifeParticipants::Characters { .. }
            ),
            call.unique_argument("DownedCharacter").is_some()
        );
    }
    assert_eq!(
        call.force_cleanup().is_some(),
        n == "NetMulticastEnforceEndOfLifeCleanup"
    );
    let supplied = call
        .arguments
        .iter()
        .any(|arg| matches!(arg.compatible_checksum, 1483554659 | 3137896242));
    assert_eq!(call.damage_response(), supplied.then_some(0));
    let effect = call.effect();
    let selected = matches!(
        n,
        "MulticastPlayContinuousEffect"
            | "MulticastPlayContinuousEffectFromClient"
            | "MulticastPlayOneShotEffect"
            | "MulticastPlayOneShotEffectFromClient"
            | "ReplayPlayOneShotEffectAtLocation"
            | "ClientPlayOneShotEffectAtLocation"
            | "ReplayRecordContinuousEffect"
            | "ReplayRecordOneShotEffect"
            | "MulticastUpdateContinuousEffect"
    );
    assert_eq!(effect.is_some(), selected);
    if let Some(e) = effect {
        assert_eq!(e.method, n);
        assert_eq!(e.manager.is_some(), n.ends_with("FromClient"));
        assert_eq!(e.timestamp.is_some(), n.starts_with("ReplayRecord"));
        assert_eq!(e.container.is_some(), e.pose.is_some());
        assert_eq!(e.pose.is_none(), n == "MulticastUpdateContinuousEffect");
        assert_eq!(
            matches!(e.pose, Some(EffectPose::Transform { .. })),
            n.starts_with("MulticastPlay")
        );
        assert_eq!(
            e.id.is_some(),
            n.starts_with("Multicast") && n.contains("Continuous")
        );
        if let Some(key) = e.id {
            assert_eq!(key.source_id, &Name::Index(11));
            assert_eq!(key.effect_id, 1);
            assert!(!key.local && !key.transient);
            let source = call.unique_argument("SourceID").unwrap();
            let effect = call.unique_argument("EffectID").unwrap();
            assert_eq!(source.handle < effect.handle, version < "12.05");
        }
        assert_eq!(
            e.floats.is_some(),
            call.unique_argument("FloatValues").is_some()
        );
        assert!(
            e.floats
                .is_none_or(|a| a.effect_floats().unwrap().len() == 0)
        );
        assert!(
            e.vectors
                .is_none_or(|a| a.effect_vectors().unwrap().len() == 0)
        );
        assert!(
            e.objects
                .is_none_or(|a| a.effect_objects().unwrap().len() == 0)
        );
    }
    assert_eq!(call.alarm().is_some(), n == "SoundTheAlarm");
    assert_eq!(call.orb_pickup().is_some(), n == "OrbPickedUpRPC");
    assert_eq!(
        call.map_locations().is_some(),
        matches!(
            n,
            "MulticastRespondToValidMapClick" | "MulticastRespondToValidSingleMapClick"
        )
    );
    assert_eq!(
        call.bomb_event().is_some(),
        n.starts_with("Bomb") && n.ends_with("RPC")
    );
}

#[test]
fn ambiguous_coordinates_and_absent_sites_have_no_default() {
    let grid = Fixture::current("NetMulticastUpdateNodeGrid", Body::Parameters)
        .read()
        .unwrap();
    for name in ["X", "Y"] {
        assert_eq!(grid.named(name).count(), 2);
        assert!(grid.unique_argument(name).is_none());
        assert!(grid.scalar_named(name).is_none());
        assert!(grid.array_named(name).is_none());
    }
    let cancel = Fixture::current("BombPlantCancelRPC", Body::Omitted)
        .read()
        .unwrap();
    assert_eq!(
        cancel.bomb_event(),
        Some(BombEvent::PlantCancel { site: None })
    );
    let cancel = Fixture::current("BombPlantCancelRPC", Body::Parameters)
        .read()
        .unwrap();
    assert_eq!(
        cancel.bomb_event(),
        Some(BombEvent::PlantCancel { site: Some(1) })
    );
    let stop = Fixture::current("BombDefuseStopRPC", Body::ZeroBits)
        .read()
        .unwrap();
    assert_eq!(stop.bomb_event(), Some(BombEvent::DefuseStop));
    assert!(stop.effect().is_none());
    assert!(stop.orb_pickup().is_none());
}

#[test]
fn inherited_modifier_arguments_require_all_agreeing_live_declarations() {
    let decoder = Decoder::for_version("13.01").unwrap();
    for receiver in [modifiers::GHOST, modifiers::CHANGE] {
        for method in decoder.method_bindings(receiver, 0, Scope::Main) {
            let mut fixture = Fixture::new(method, decoder);
            let call = fixture.read().unwrap();
            let ArgumentSource::Handles { agreeing } = call.argument_source else {
                panic!()
            };
            assert_eq!(agreeing.is_some(), receiver == modifiers::GHOST);
            assert!(fixture.rows.iter().all(|r| r.compatible_checksum.is_none()));
            match call.modifier_change().unwrap() {
                ModifierChange::Boolean {
                    calling_player,
                    new_value,
                } => {
                    assert_eq!(calling_player, 8);
                    assert_eq!(new_value, (method.handles().count() == 2).then_some(false));
                }
                ModifierChange::Choice {
                    selected_display_name,
                    ..
                } => {
                    assert!(matches!(
                        selected_display_name,
                        vrf_decode::FTextTree::StringTable { .. }
                    ));
                    assert_eq!(call.argument(1).unwrap().bit_count, 689);
                }
            }
            fixture.rows[0].compatible_checksum = Some(1_044_773_357);
            assert!(fixture.read().is_err());
            fixture.rows[0].compatible_checksum = None;
            fixture.rows[0].field_name = Some("ClientNotifyValueChanged._h1".into());
            assert_eq!(fixture.read(), Err(Error::Declaration));
            fixture.rows[0].field_name = Some("ClientNotifyValueChanged._h0".into());
            set_field(&mut fixture.cache, 3, 1, "Other", 2_686_166_430);
            assert_eq!(fixture.read(), Err(Error::Declaration));
            set_field(&mut fixture.cache, 3, 1, "NewValue", 2_686_166_430);
            group_sized(
                &mut fixture.cache,
                5,
                "/Script/Other:ClientNotifyValueChanged",
                3,
                [],
            );
            assert_eq!(fixture.read(), Err(Error::Declaration));
        }
    }
}

#[test]
fn original_boundaries_do_not_join_adjacent_calls_or_accept_trailing_headers() {
    let mut f = Fixture::current("MulticastAddTunnelPoint", Body::Parameters);
    let c = f.read().unwrap();
    assert_eq!(c.parameter_bits, 576);
    assert_eq!(c.payload_bits, 657);
    assert_eq!(c.argument(0).unwrap().bit_offset, 25);
    assert_eq!(c.named("Translation").next().unwrap().row_index, 1);
    assert!(matches!(
        c.argument(0).unwrap().value,
        ParameterValue::Scalar(Value::Triple(_))
    ));
    assert!(c.argument(3).is_none());
    let (raw, count) = f.bits.finish();
    let schema = PacketSchema(&f.cache);
    assert!(
        f.decoder
            .method_call(schema, Scope::Checkpoint, &f.rows, &raw, count)
            .is_err()
    );
    assert!(
        f.decoder
            .method_call(schema, Scope::Main, &f.rows[1..], &raw, count)
            .is_err()
    );
    assert!(
        f.decoder
            .method_call(schema, Scope::Main, &f.rows[..2], &raw, count)
            .is_err()
    );
    let mut padded = raw;
    *padded.last_mut().unwrap() |= 128;
    assert!(
        f.decoder
            .method_call(schema, Scope::Main, &f.rows, &padded, count)
            .is_err()
    );
    f.bits.bit(false);
    assert!(f.read().is_err());
    f.bits.pop();
    f.bits[0] = true;
    assert!(f.read().is_err());
    f.bits[0] = false;
    f.bits
        .splice(1..9, BitWriter::new().u8(3).u8(0).iter().copied());
    assert!(f.read().is_err());
}

#[test]
fn declaration_owner_coordinate_and_projection_changes_reject_the_entire_call() {
    let mut f = Fixture::current("MulticastAddTunnelPoint", Body::Parameters);
    let original = f.rows[1].clone();
    for change in [
        FieldRecord {
            channel_index: 5,
            ..original.clone()
        },
        FieldRecord {
            time_ms: 2,
            ..original.clone()
        },
        FieldRecord {
            packet_id: 0,
            ..original.clone()
        },
        FieldRecord {
            actor_net_guid: 0,
            ..original.clone()
        },
        FieldRecord {
            object_net_guid: Some(8),
            ..original.clone()
        },
        FieldRecord {
            handle: 99,
            ..original.clone()
        },
        FieldRecord {
            compatible_checksum: None,
            ..original.clone()
        },
        FieldRecord {
            raw_bits: None,
            ..original.clone()
        },
        FieldRecord {
            value: FieldValue::I64(0),
            ..original.clone()
        },
    ] {
        f.rows[1] = change;
        assert!(f.read().is_err());
    }
    f.rows[1] = original;
    f.rows[1].raw_bits.as_mut().unwrap()[0] = 2;
    assert!(f.read().is_err());
    f.rows[1].raw_bits.as_mut().unwrap()[0] = 0;
    assert!(f.read().is_ok());
    set_field(&mut f.cache, 2, 1, "Translation", 1558103965);
    assert!(f.read().is_err());
    set_field(&mut f.cache, 2, 1, "Translation", 1558103964);
    set_field(
        &mut f.cache,
        1,
        f.method.handle,
        f.method.name,
        f.method.compatible_checksum ^ 1,
    );
    assert!(f.read().is_err());
}

#[test]
fn the_new_route_is_independent_and_counts_explicit_arguments_only() {
    assert_eq!(Route::Resurrect as usize, 54);
    assert_eq!(Route::DeclaredRpc as usize, 55);
    assert_eq!(Route::SUPPORTED[55], Route::DeclaredRpc);
    let mut capture = Capture::new(
        "++Ares-Core+release-13.11",
        Routes::only(&[Route::DeclaredRpc]),
    );
    let off = Capture::new(
        "++Ares-Core+release-13.11",
        Routes::only(&[Route::VoiceEvent]),
    );
    let mut bits_consumed = 0;
    let mut parameters = 0;
    for (name, body) in [
        ("MulticastAddTunnelPoint", Body::Parameters),
        ("ClientResetRemoteMovementPrediction", Body::Omitted),
        ("MulticastOnItemMovedToPersistentData", Body::ZeroBits),
    ] {
        let mut f = Fixture::current(name, body);
        let m = f.method;
        let (raw, bits) = f.bits.finish();
        let window = BitReader::with_bit_len(&raw, bits.into()).unwrap();
        let cap = |c: &Capture| c.capture_call(m.receiver, m.handle, Some(name), &window);
        assert!(cap(&off).is_none());
        let call = cap(&capture).unwrap();
        capture.call(&f.cache, &f.rows, 0, m.parameters.map(|g| g.path), call);
        assert_eq!(capture.rows.len(), 1);
        let Ok(WireValue::DeclaredRpc(v)) = &capture.rows[0].value else {
            panic!("verified call")
        };
        assert_eq!(v.method, m);
        bits_consumed += u64::from(v.parameter_bits);
        parameters += v.arguments.len() as u64;
        capture.clear_packet();
        if body != Body::Parameters {
            f.rows[0].value = FieldValue::Bool(false);
            assert!(f.read().is_err());
        }
    }
    let counts = capture.counts.get(Route::DeclaredRpc);
    assert_eq!(
        (counts.observed, counts.decoded, counts.elements),
        (3, 3, 3)
    );
    assert_eq!(
        (counts.leaves, counts.consumed_bits),
        (parameters, bits_consumed)
    );
}

#[test]
fn grouped_requests_preserve_each_individual_route_and_never_overlap() {
    let grouped = Routes::grouped_rpcs();
    let ordinary = Routes::only(&[Route::DeclaredRpc]);
    assert!(grouped.groups_rpc_arguments());
    assert!(!ordinary.groups_rpc_arguments());
    assert!(!Routes::ALL.groups_rpc_arguments());
    assert_eq!(grouped.len(), 1);
    assert!(grouped.iter().eq(ordinary.iter()));
    for (name, individual) in [
        ("TriggerVOLineToTeam", Route::VoicePriority),
        ("TriggerVOLineToAll", Route::VoicePriority),
        ("NetMulticastEnforceEndOfLifeCleanup", Route::ForceCleanup),
        (
            "MulticastReceivePlayerTemporaryDeathEvent_Point",
            Route::TemporaryDeathPoint,
        ),
        (
            "MulticastReceivePlayerDownedEvent_Point",
            Route::DownedPoint,
        ),
    ] {
        let f = Fixture::current(name, Body::Parameters);
        assert!(f.capture(ordinary).rows.is_empty());
        let whole = f.capture(grouped);
        assert_eq!(whole.rows.len(), 1);
        assert_eq!(whole.rows[0].fields, 0..f.rows.len());
        assert_eq!(
            whole.rows[0].value,
            Ok(WireValue::DeclaredRpc(Box::new(f.read().unwrap())))
        );
        let single = Routes::only(&[individual]);
        let base = f.capture(single);
        assert_eq!(base.rows.len(), 1);
        assert_eq!(base.rows[0].route, individual);
        for routes in [
            single.union(grouped),
            grouped.union(single),
            ordinary.union(single),
        ] {
            let combined = f.capture(routes);
            assert_eq!(combined.rows, base.rows);
            assert_eq!(combined.counts.get(Route::DeclaredRpc).observed, 0);
        }
    }
}

#[test]
fn a_sparse_temporary_death_omits_the_section_route_but_keeps_the_original_call() {
    let decoder = Decoder::for_version("13.11").unwrap();
    let method = registry::all()
        .find(|m| {
            m.name == "MulticastReceivePlayerTemporaryDeathEvent_Base"
                && m.receiver.contains("BombGameState")
                && m.coverage.contains(decoder, Scope::Main)
                && !m.handles().any(|h| h == 12)
        })
        .unwrap();
    let mut f = Fixture::new(method, decoder);
    let call = f.read().unwrap();
    let notice = call.life_notification().unwrap();
    assert!(notice.changes.is_none());
    assert!(notice.second_equippable.is_none());
    assert_eq!(notice.recovers_instantly, Some(false));
    let all = f.capture(Routes::ALL);
    assert_eq!(all.rows.len(), 1);
    assert_eq!(all.rows[0].route, Route::DeclaredRpc);
    assert_eq!(all.rows, f.capture(Routes::grouped_rpcs()).rows);
    assert_eq!(
        all.rows,
        f.capture(Routes::only(&[Route::DeclaredRpc])).rows
    );
    let arg = call.unique_argument("DamageType").unwrap();
    set_field(
        &mut f.cache,
        2,
        arg.handle,
        "DamageType",
        arg.compatible_checksum ^ 1,
    );
    assert!(f.read().is_err());
}

#[test]
fn repeated_argument_names_keep_both_handles() {
    let f = Fixture::current("NetMulticastUpdateNodeGrid", Body::Parameters);
    let v = f.read().unwrap();
    assert!(v.named("X").map(|arg| arg.handle).eq([0, 2]));
    assert!(v.named("Y").map(|arg| arg.handle).eq([1, 3]));
    assert!(v.argument(14).is_none());
}

#[test]
fn map_click_expansion_is_checked_but_never_counted_twice() {
    let mut f = Fixture::current("MulticastRespondToValidMapClick", Body::Parameters);
    set_field(&mut f.cache, 2, 1, "WorldLocation", 3965480401);
    let mut array = BitWriter::new();
    array
        .int_packed(1)
        .int_packed(1)
        .int_packed(2)
        .int_packed(192)
        .bytes(&[0; 24])
        .int_packed(0)
        .int_packed(0);
    let (raw, width) = array.finish();
    f.bits.clear();
    f.bits
        .bit(false)
        .int_packed(1)
        .int_packed(width)
        .extend_bits(&array)
        .int_packed(0);
    let parent = &mut f.rows[0];
    parent.raw_bits = Some(raw.as_slice().into());
    parent.bit_count = width;
    let mut child = parent.clone();
    child.bit_count = 192;
    child.raw_bits = Some((&[0; 24][..]).into());
    child.compatible_checksum = None;
    child.field_name =
        Some("MulticastRespondToValidMapClick.WorldLocation[0].WorldLocation".into());
    child.value = FieldValue::Str("(0,0,0)".into());
    f.rows.insert(0, child);
    let call = f.read().unwrap();
    assert_eq!(
        (
            call.arguments.len(),
            call.arguments[0].row_index,
            call.parameter_bits
        ),
        (1, 1, width)
    );
    assert_eq!(call.array(0).unwrap().delta.capacity, 1);
    f.rows[0].raw_bits.as_mut().unwrap()[0] = 1;
    assert!(f.read().is_err());
    f.rows[0].raw_bits.as_mut().unwrap()[0] = 0;
    f.rows[0].value = FieldValue::Str("(0,1,0)".into());
    assert!(f.read().is_err());
}

#[path = "../tests/dormant.rs"]
mod dormant;

#[test]
fn gun_state_labels_need_original_invocations_and_consistent_gun_and_payer() {
    use crate::wire::reflection::analytics::{Metric, RequestCounts, RequestMethod};
    let mut counts = RequestCounts::default();
    for (name, method, asset, payer, code) in [
        (
            "NetMulticastCancelGunRequest",
            RequestMethod::Cancel,
            0,
            None,
            0,
        ),
        (
            "NetMulticastMakeGunRequest",
            RequestMethod::Make,
            9,
            None,
            1,
        ),
        (
            "NetMulticastFulfillGunRequest",
            RequestMethod::Fulfill,
            9,
            Some(8),
            1,
        ),
    ] {
        let mut probes = vec![
            (asset, payer, code, true),
            (asset, payer, 1 - code, false),
            (asset, payer, 2, false),
            (asset, payer, 3, false),
            (if asset == 0 { 9 } else { 0 }, payer, code, false),
        ];
        if payer.is_some() {
            probes.push((asset, Some(0), code, false));
        }
        for (asset, payer, raw, consistent) in probes {
            let mut f = Fixture::current(name, Body::Parameters);
            f.rows[0].raw_bits.as_mut().unwrap()[0] = asset << 1;
            f.rows[1].raw_bits.as_mut().unwrap()[0] = raw;
            let mut frame = BitWriter::new();
            frame
                .bit(false)
                .int_packed(1)
                .int_packed(8)
                .int_packed(asset.into())
                .int_packed(2)
                .int_packed(2)
                .bits(raw.into(), 2);
            if let Some(player) = payer {
                f.rows[2].raw_bits.as_mut().unwrap()[0] = player << 1;
                frame.int_packed(3).int_packed(8).int_packed(player.into());
            }
            frame.int_packed(0);
            f.bits = frame;
            let sample = f
                .decoder
                .analytics(PacketSchema(&f.cache), &f.rows[1], Scope::Main)
                .unwrap()
                .unwrap();
            assert_eq!(
                (sample[0].metric, sample[0].raw, sample[0].label),
                (Metric::RequestState, raw.into(), None)
            );
            let call = f.read().unwrap();
            let observed = counts.observe(&call).unwrap();
            let expected = consistent.then_some(if asset == 0 {
                "requested_gun_cleared"
            } else {
                "requested_gun_present"
            });
            assert_eq!(
                (observed.method, observed.raw, observed.label),
                (method, raw, expected)
            );
            assert_eq!(
                counts.observations[&(method, raw, asset != 0, payer.is_some())],
                1
            );
            f.bits.bit(false);
            assert!(f.read().is_err());
            f.rows[1].compatible_checksum = Some(324659959);
            assert!(
                f.decoder
                    .analytics(PacketSchema(&f.cache), &f.rows[1], Scope::Checkpoint)
                    .is_none()
            );
        }
    }
    assert_eq!(counts.observations.values().sum::<u64>(), 16);
}
