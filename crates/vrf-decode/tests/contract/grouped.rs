#![forbid(unsafe_code)]

use super::{
    calls::{args, invoke},
    support::{Plan, RELEASE, registry, row},
};
use vrf_base::Cursor;
use vrf_decode::{
    Capture, EffectArrayKind, Error, Route, Routes, Value, decode_effect_blob_json,
    wire::VoiceRequest,
};
use vrf_records::FieldValue as F;
use vrf_testkit::{
    BitBuf, BitWrite,
    effects::pair,
    replication::{dense, float, guid, layout, uint},
    schema::{Group, Guid, Name, Snapshot},
};

#[test]
fn grouping_is_explicit_and_never_recounts_an_individually_observed_parameter() {
    let receiver = "/Game/Audio/VOComponent/AudBountyHunterVOComponent.AudBountyHunterVOComponent_C_ClassNetCache";
    let name = "TriggerVOLineToTeam";
    let params = "/Game/Audio/VOComponent/BaseVOComponent.BaseVOComponent_C:TriggerVOLineToTeam";
    let arguments = [
        (0, "Event", 2578340958, guid(301)),
        (1, "Priority", 2146801015, uint(4, 3)),
        (2, "ToSelf", 733345932, vec![true]),
        (3, "ToAllies", 1572189330, vec![true]),
        (14, "RandomSeed", 421145256, uint(42, 32)),
    ];
    let mut group = Group::new(2, params, 21);
    let mut body = vec![];
    let mut fields = vec![row("Other", 0, "Before", 0, &vec![])];
    for (h, label, crc, bits) in arguments {
        group = group.field(h, label, crc);
        let mut arg = row(receiver, 2, &format!("{name}.{label}"), crc, &bits);
        arg.object_net_guid = Some(68);
        fields.push(arg);
        body.push((h, bits));
    }
    let tables = registry(Snapshot {
        groups: vec![Group::new(1, receiver, 3).field(2, name, 2373596187), group],
        guids: vec![
            Guid::new(68, 66, "AudBountyHunterVOComponent"),
            Guid::new(301, 303, "Play_Test"),
            Guid::new(303, 0, "/Game/WwiseAudio/Events/VO/Test/Play_Test"),
        ],
    });
    let (raw, n) = layout(&body).finish();
    let cursor = Cursor::with_bit_len(&raw, n.into()).unwrap();
    let grouped = Routes::grouped_rpcs();
    let partial = Routes::only(&[Route::DeclaredRpc]);
    assert!(Routes::all().contains(Route::DeclaredRpc));
    assert!(!Routes::all().groups_rpc_arguments());
    let read = |routes: Routes| {
        let mut cap = Capture::for_branch(RELEASE, routes);
        let call = cap.capture_call(receiver, 2, Some(name), &cursor).unwrap();
        for (j, (h, _)) in body.iter().enumerate() {
            cap.rpc(&tables, &fields[..j + 2], params, *h);
        }
        cap.call(&tables, &fields, 1, Some(params), call);
        cap.block(&tables, &fields);
        cap
    };
    assert!(read(partial).values().is_empty());
    let cap = read(grouped);
    let [obs] = cap.values() else { panic!() };
    assert_eq!(obs.fields, 1..6);
    let Value::DeclaredRpc(call) = obs.value.as_ref().unwrap() else {
        panic!()
    };
    let line = call.voice_line().unwrap();
    assert_eq!(
        (line.request, line.event, line.priority, line.random_seed),
        (VoiceRequest::ToTeam, 301, 4, 42)
    );
    assert_eq!(line.to_self, Some(true));
    assert_eq!(line.to_enemies, None);
    assert_eq!(cap.counts().get(Route::DeclaredRpc).consumed_bits, 53);
    let cap = read(grouped.union(Routes::only(&[Route::VoicePriority, Route::VoiceEvent])));
    let [event, priority] = cap.values() else {
        panic!()
    };
    assert_eq!(
        (event.fields.clone(), priority.fields.clone()),
        (1..2, 2..3)
    );
    assert!(matches!(event.value, Ok(Value::VoiceEvent(_))));
    assert_eq!(
        priority.value,
        Ok(Value::VoicePriority {
            request: VoiceRequest::ToTeam,
            code: 4
        })
    );
    assert_eq!(cap.counts().get(Route::DeclaredRpc).observed, 0);
}

#[test]
fn marker_without_parameters_needs_unique_absence_across_registered_groups() {
    for route in [Route::HaloAction, Route::BombBeep] {
        let mut plan = Plan::new(route);
        let mut marker = plan.field(&layout(&[]));
        marker.compatible_checksum = None;
        let fields = [marker];
        let (raw, n) = layout(&[]).finish();
        let payload = Cursor::with_bit_len(&raw, n.into()).unwrap();
        plan.snapshot.groups.truncate(1);
        let observe = |p: &Plan| {
            let mut cap = Capture::for_branch(RELEASE, Routes::only(&[route]));
            let call = cap
                .capture_call(p.source, p.root.handle, Some(p.root.name), &payload)
                .unwrap();
            cap.call(&p.live(), &fields, 0, None, call);
            cap.values()[0].value.clone()
        };
        let expected = if route == Route::HaloAction {
            Value::HaloAction(None)
        } else {
            Value::BombBeep(None)
        };
        assert_eq!(observe(&plan), Ok(expected));
        plan.snapshot
            .groups
            .push(Group::new(2, format!("Other:{}", plan.root.name), 1).field(0, "Other", 1));
        assert_eq!(observe(&plan), Err(Error::Declaration));
    }
}

fn source_name() -> BitBuf {
    let mut data = vec![];
    Name::text("DedicatedServerWorldSourceID").write_bits(&mut data);
    data
}

#[test]
fn replay_shot_binds_distinct_objects_normalized_vectors_and_ordered_tags() {
    let mut plan = Plan::new(Route::LocationPlay);
    plan.bound(68, 66, "ReplayEffect");
    plan.bound(70, 72, "FiringState");
    plan.bound(501, 503, "Flash_C");
    plan.bound(503, 0, "/Game/Test/Flash");
    plan.snapshot.groups.push(
        Group::new(3, "NetworkGameplayTagNodeIndex", 7)
            .field(1, "FiringState.NumProjectiles", 0)
            .field(2, "FiringState.RandomSeed", 0)
            .field(3, "FiringState.AttackVector.1", 0)
            .field(4, "FiringState.FiringState", 0)
            .field(5, "FiringState.FiringPlayerState", 0)
            .field(6, "FXC.EffectContext", 0),
    );
    let xyz = |x: f64| [uint(x.to_bits(), 64), uint(0, 64), uint(0, 64)].concat();
    let play = |p: &Plan, magnitude: f64, character: u32| {
        let inputs = vec![
            (0, guid(501)),
            (1, uint(123, 64)),
            (2, source_name()),
            (3, vec![false]),
            (4, vec![true]),
            (5, guid(0)),
            (
                6,
                dense(&[pair(6, 1, &float(1.)), pair(6, 2, &float(-43.))]),
            ),
            (10, dense(&[pair(10, 3, &xyz(magnitude))])),
            (
                14,
                dense(&[
                    pair(14, 4, &guid(70)),
                    pair(14, 5, &guid(74)),
                    pair(14, 6, &guid(character)),
                ]),
            ),
            (26, xyz(25.)),
            (27, vec![false; 3]),
            (28, uint(3, 3)),
            (29, float(2.)),
        ];
        let mut fields = args(p, &inputs, Some(68));
        for (row, (h, bits)) in fields.iter_mut().zip(&inputs) {
            row.value = match h {
                0 => F::I64(501),
                1 => F::I64(123),
                2 => F::Str("DedicatedServerWorldSourceID".into()),
                3 => F::Bool(false),
                4 => F::Bool(true),
                5 => F::I64(0),
                6 | 10 | 14 => {
                    let kind = match h {
                        6 => EffectArrayKind::Float,
                        10 => EffectArrayKind::Vector,
                        _ => EffectArrayKind::Object,
                    };
                    let (raw, n) = bits.finish();
                    F::Str(decode_effect_blob_json(kind, &raw, n).unwrap())
                }
                26 => F::Str(vrf_decode::FVector::from([25., 0., 0.]).to_string()),
                27 => F::Str(vrf_decode::FRotator::from([0.; 3]).to_string()),
                28 => F::I64(3),
                29 => F::F64(2.),
                _ => panic!(),
            };
        }
        invoke(
            p,
            &fields,
            &layout(&inputs),
            Some(p.build.replay_controller()),
        )
    };
    let Value::LocationPlay(call) = play(&plan, 1., 76).unwrap() else {
        panic!()
    };
    let firing = call.firing.unwrap();
    assert_eq!((firing.projectile_count, firing.random_seed), (1, -43.));
    assert_eq!(
        (
            firing.weapon_net_guid,
            firing.player_state_net_guid,
            firing.character_net_guid
        ),
        (72, 74, 76)
    );
    assert!(matches!(
        play(&plan, 1.5, 76),
        Err(Error::ContinuousEffect(_))
    ));
    assert_eq!(play(&plan, 1., 72), Err(Error::Declaration));
    plan.snapshot.groups[2].fields.get_mut(&3).unwrap().name =
        Name::text("FiringState.AttackVector.01");
    assert_eq!(play(&plan, 1., 76), Err(Error::Declaration));
}

#[test]
fn location_stop_has_its_own_receiver_and_clock() {
    let mut plan = Plan::new(Route::LocationStop);
    plan.bound(68, 66, "ReplayEffect");
    let values = vec![
        (0, uint(123, 64)),
        (1, source_name()),
        (2, vec![false]),
        (3, vec![true]),
        (4, float(-1.)),
    ];
    let mut fields = args(&plan, &values, Some(68));
    let class = Some(plan.build.replay_controller());
    for (f, v) in fields.iter_mut().zip([
        F::I64(123),
        F::Str("DedicatedServerWorldSourceID".into()),
        F::Bool(false),
        F::Bool(true),
        F::F64(-1.),
    ]) {
        f.value = v;
    }
    let bits = layout(&values);
    let result = invoke(&plan, &fields, &bits, class).unwrap();
    assert_eq!(result.dimensions(), (1, 5));
    assert_eq!(
        invoke(&plan, &fields, &bits, Some("Other")),
        Err(Error::Declaration)
    );
    fields[4].value = F::F64(1.);
    assert!(matches!(
        invoke(&plan, &fields, &bits, class),
        Err(Error::ContinuousEffect(_))
    ));
}
