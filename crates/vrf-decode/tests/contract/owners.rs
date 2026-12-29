#![forbid(unsafe_code)]

//! Owners, source declarations and holes remain significant even for
//! an empty or default-valued update.

use super::{
    calls::{args, invoke},
    support::{Plan, registry, row},
};
use vrf_decode::{BuildId, Capture, Error, FVector, Route, Routes, Scope, Value, WireInput};
use vrf_records::{FieldRecord, FieldValue, Registry};
use vrf_testkit::{
    BitBuf, BitWrite,
    replication::*,
    schema::{ExportField, Group, Guid, Name, Snapshot},
};

fn property(
    build: BuildId,
    scope: Scope,
    reg: &Registry,
    field: &FieldRecord,
) -> Result<Value, Error> {
    let mut cap = Capture::new(build, scope, Routes::all());
    cap.observe(WireInput::Block(std::slice::from_ref(field)), reg)
        .unwrap();
    let [obs] = cap.values() else {
        panic!("expected a single candidate")
    };
    obs.value.clone()
}

fn component(mut r: FieldRecord) -> FieldRecord {
    r.object_net_guid = Some(68);
    r
}

#[test]
fn actor_context_keeps_sparse_writes_only_on_the_main_stream() {
    for version in ["11.06", "11.07", "13.11", "china-13.11"] {
        let mut plan = Plan::for_version(version, Route::ActorList);
        let at = plan.root.handle;
        assert_eq!(at, u32::from(version != "11.06"));
        let write = |cap: u32, id| {
            component(plan.field(&array(cap, &[(cap - 1, vec![(at + 1, guid(id))])])))
        };
        let complete = write(1, 223);
        let sparse = write(3, 0);
        let dynamic = write(1, 224);
        let clear = component(plan.field(&array(0, &[])));
        let main =
            |plan: &Plan, r: &FieldRecord| property(plan.build, Scope::Main, &plan.live(), r);
        assert_eq!(main(&plan, &complete), Err(Error::Declaration));
        plan.bound(223, 0, "StaticAsset");
        let reg = plan.live();
        for scope in Scope::ALL {
            let read = |r| property(plan.build, scope, &reg, r);
            let Ok(Value::ActorList(list)) = read(&complete) else {
                panic!()
            };
            assert_eq!(list.writes(), [(0, 223)]);
            assert!(read(&clear).is_ok() && read(&dynamic).is_ok());
            assert_eq!(read(&sparse).is_ok(), scope == Scope::Main);
        }
        plan.bound(224, 66, "Other");
        assert_eq!(main(&plan, &dynamic), Err(Error::Declaration));
        plan.snapshot.groups[0].fields.remove(&(at + 1));
        assert_eq!(main(&plan, &clear), Err(Error::Declaration));
    }
}

#[test]
fn projectile_ignore_lists_check_all_receiver_alternatives_and_outer_links() {
    let paths = [
        (
            "/Script/ShooterGame.FiniteSpeedMovementComponent",
            "FiniteSpeedMovement",
        ),
        (
            "/Game/Characters/Components/Comp_Projectile_FloatCurveMovement.Comp_Projectile_FloatCurveMovement_C",
            "Comp_Projectile_FloatCurveMovement",
        ),
        (
            "/Script/ShooterGame.PrecalculatedProjectileMovementComponent",
            "PrecalculatedProjectileMovement",
        ),
    ];
    for (path, label) in paths {
        let name = "RequestedIgnoreActors";
        let crc = 1_063_739_204;
        let group = Group::new(1, path, 6)
            .field(4, name, crc)
            .field(5, name, 3_344_674_359);
        let field = component(row(
            path,
            4,
            name,
            crc,
            &array(3, &[(2, vec![(5, guid(246))])]),
        ));
        let setup = |outer, component| {
            registry(Snapshot {
                groups: vec![group.clone()],
                guids: vec![Guid::new(68, outer, component)],
            })
        };
        let read = |version, scope, reg: &Registry| {
            property(BuildId::for_version(version).unwrap(), scope, reg, &field)
        };
        let reg = setup(66, label);
        let Ok(Value::RequestedIgnoreActors(list)) = read("13.11", Scope::Main, &reg) else {
            panic!()
        };
        assert_eq!(list.writes(), [(2, 246)]);
        assert_eq!(
            read("13.11", Scope::Checkpoint, &reg),
            Err(Error::Unmeasured)
        );
        assert_eq!(
            read("12.06", Scope::Main, &reg).is_ok(),
            !path.contains("Precalculated")
        );
        for wrong in [setup(70, label), setup(66, "Wrong")] {
            assert_eq!(read("13.11", Scope::Main, &wrong), Err(Error::Declaration));
        }
    }
}

#[test]
fn recon_requires_live_members_and_a_distinct_team_owner() {
    for (version, route, slot) in [
        ("11.10", Route::DebuffRevealedCharacters, 5),
        ("12.02", Route::DebuffRevealedActors, 7),
        ("13.11", Route::DebuffRevealedActors, 8),
        ("china-13.11", Route::DebuffRevealedActors, 8),
    ] {
        let mut p = Plan::for_version(version, route);
        p.bound(68, 66, "TeamReconInfoComponent");
        let source = |id| {
            component(row(
                p.source,
                slot,
                "LastRevealSource",
                1_149_564_893,
                &guid(id),
            ))
        };
        let null = source(0);
        let dynamic = source(288);
        let clear = component(p.field(&array(0, &[])));
        let mut edit = vec![(3, guid(246))];
        if slot == 8 {
            edit.push((6, guid(22)));
        }
        let update = component(p.field(&dense(&[edit])));
        let get = |p: &Plan, scope, r: &FieldRecord| property(p.build, scope, &p.live(), r);
        if slot == 8 {
            for owner in [66, 246, 22, 239] {
                p.bound(22, owner, "BombTeam");
                assert_eq!(get(&p, Scope::Main, &update), Err(Error::Declaration));
                p.snapshot.guids.pop();
            }
            p.bound(22, 240, "BombTeam");
        }
        assert!(matches!(
            get(&p, Scope::Main, &update),
            Ok(Value::Revealed(_))
        ));
        assert_eq!(get(&p, Scope::Checkpoint, &update), Err(Error::Unmeasured));
        assert_eq!(
            get(&p, Scope::Main, &dynamic),
            Ok(Value::LastRevealSource(288))
        );
        assert_eq!(
            get(&p, Scope::Checkpoint, &dynamic),
            Err(Error::Declaration)
        );
        for field in [&clear, &null] {
            assert!(get(&p, Scope::Checkpoint, field).is_ok());
        }
        if slot > 5 {
            p.snapshot.groups[0]
                .fields
                .insert(slot - 1, ExportField::new(slot - 1, "Unexpected", 55));
            assert_eq!(get(&p, Scope::Checkpoint, &clear), Err(Error::Declaration));
            p.snapshot.groups[0].fields.remove(&(slot - 1));
        }
        p.snapshot.groups[0].fields.remove(&3);
        assert_eq!(get(&p, Scope::Main, &null), Err(Error::Declaration));
    }
}

#[test]
fn fourth_blind_requires_every_member_and_a_registered_config() {
    let mut p = Plan::new(Route::ActiveBlinds);
    p.bound(68, 66, "BlindManagerComponent");
    let mut source = vec![];
    Name::text("DedicatedServerWorldSourceID").write_bits(&mut source);
    let mut members = vec![
        (3, uint(27, 32)),
        (4, uint(9, 64)),
        (5, source),
        (6, vec![false]),
        (7, vec![false]),
        (8, float(1.5)),
        (9, float(64.125)),
        (10, guid(301)),
        (11, guid(200)),
    ];
    let full = component(p.field(&array(4, &[(3, members.clone())])));
    let get = |p: &Plan, r: &FieldRecord| property(p.build, Scope::Main, &p.live(), r);
    assert_eq!(get(&p, &full), Err(Error::Declaration));
    p.bound(301, 0, "BlindConfig");
    let Ok(Value::ActiveBlinds(blinds)) = get(&p, &full) else {
        panic!()
    };
    assert_eq!(
        blinds.writes[0].handles().collect::<Vec<_>>(),
        (3..=11).collect::<Vec<_>>()
    );
    members.pop();
    let incomplete = component(p.field(&array(4, &[(3, members)])));
    assert!(matches!(
        get(&p, &incomplete),
        Err(Error::ContinuousEffect(_))
    ));
    let mut resize = array(2, &[]);
    resize.int_packed(0);
    let empty = component(p.field(&resize));
    assert!(get(&p, &empty).is_ok());
    p.snapshot.groups[0]
        .fields
        .insert(12, ExportField::new(12, "Unexpected", 7));
    assert_eq!(get(&p, &empty), Err(Error::Declaration));
}

fn triple(xyz: [f64; 3]) -> BitBuf {
    let mut bits = Vec::new();
    for value in xyz {
        bits.f64(value);
    }
    bits
}

#[test]
fn respawn_checks_the_receiver_class_and_all_retained_vectors() {
    for build in BuildId::ALL {
        if !Route::ResetForRespawn.admission(build, Scope::Main).enabled {
            continue;
        }
        let plan = Plan::for_version(build.version(), Route::ResetForRespawn);
        let class = plan.source.strip_suffix("_ClassNetCache");
        let pose = [[0., 0., -0.5], [-1., 2.5, 7.], [1.; 3]];
        let mut payload = vec![(0, guid(256))];
        payload.extend((1..).zip(pose.map(triple)));
        let bits = layout(&payload);
        let mut rows = args(&plan, &payload, None);
        rows[0].value = FieldValue::I64(256);
        for (row, v) in rows[1..].iter_mut().zip(pose) {
            row.value = FieldValue::Str(FVector::from(v).to_string());
        }
        let Ok(Value::ResetForRespawn(update)) = invoke(&plan, &rows, &bits, class) else {
            panic!("{build:?}")
        };
        assert_eq!(update.translation, pose[1]);
        assert_eq!(invoke(&plan, &rows, &bits, None), Err(Error::Declaration));
        rows[2].value = FieldValue::Str(FVector::from(pose[0]).to_string());
        assert!(invoke(&plan, &rows, &bits, class).is_err());
    }
}

#[test]
fn timer_pairs_cannot_move_between_calls_or_use_unverified_generated_names() {
    let mut p = Plan::new(Route::RiftStartTimer);
    p.bound(68, 66, "Comp_Rift_X_RiftTracker");
    let data = vec![
        (0, uint(113.25f64.to_bits(), 64)),
        (1, uint(7.5f64.to_bits(), 64)),
    ];
    let bits = layout(&data);
    let mut fields = args(&p, &data, Some(68));
    let Ok(Value::RiftStartTimer(timer)) = invoke(&p, &fields, &bits, None) else {
        panic!()
    };
    assert_eq!(timer.replicated().recharge_seconds, 7.5);
    fields[1].packet_id += 1;
    assert_eq!(invoke(&p, &fields, &bits, None), Err(Error::Declaration));
    let mut refill = Plan::new(Route::RiftReplenishTimes);
    refill.bound(68, 66, "Comp_Rift_X_RiftTracker");
    for (h, prefix) in [(3, "RechargeEndTime_4_"), (4, "RechargeSeconds_5_")] {
        let f = refill.snapshot.groups[0].fields.get_mut(&h).unwrap();
        f.name = Name::text(&format!("{prefix}{}", "A".repeat(32)));
    }
    let f = component(refill.field(&array(0, &[])));
    assert_eq!(
        property(refill.build, Scope::Main, &refill.live(), &f),
        Err(Error::Declaration)
    );
}
