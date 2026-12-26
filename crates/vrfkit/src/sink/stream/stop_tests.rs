//! Stop arguments are meaningful only in their original call and manager.
use super::*;
use crate::sink::test_fixtures::Rig;
use crate::wire::{EffectSource, Error, Route, STOP_RPC, Value};
use vrf_testkit::{BitWrite, BitWriter, replay::effect_stop};

const CNC: &str = "/Script/ShooterGame.EffectManagerComponent_ClassNetCache";
const ARGS: &str = "/Script/ShooterGame.EffectManagerComponent:MulticastStopContinuousEffect";

fn fixture(version: &str, first: bool) -> Rig {
    let mut rig = Rig::default();
    rig.records.set_wire_capture(
        crate::wire::Routes::ALL,
        &format!("++Ares-Core+release-{version}"),
    );
    rig.declare_group(1, CNC, 3, [(2, STOP_RPC, 3_464_519_559)]);
    rig.declare_group(
        2,
        ARGS,
        7,
        [
            (u32::from(first), "EffectID", 2_340_855_891),
            (u32::from(!first), "SourceID", 3_091_751_246),
            (2, "bLocalEffect", 3_706_366_729),
            (3, "bTransient", 2_114_604_817),
            (5, "StopEffectType", 2_591_136_279),
            (6, "StopMovementTime", 244_888_268),
        ],
    );
    rig.cache
        .set_net_guid_path(42, "EffectManager", Some(NetworkGuid(22)))
        .unwrap();
    rig
}

fn emit(sink: &mut ExportSink<'_>, bits: &BitWriter) {
    let (raw, n) = bits.finish();
    sink.set_current_group_path(CNC.into());
    sink.current_actor_guid = 22;
    sink.current_object_guid = Some(42);
    sink.on_rpc(2, n, BitReader::with_bit_len(&raw, n.into()).unwrap());
}

#[test]
fn repeated_stops_keep_their_own_optional_members_and_ranges() {
    for (version, first, indexed) in [
        ("11.06", true, true),
        ("12.05", false, true),
        ("13.11", false, false),
    ] {
        let mut rig = fixture(version, first);
        let mut sink = rig.sink();
        let cases = [
            (None, None),
            (None, Some(-1.0)),
            (Some(1), Some(3.5)),
            (Some(1), Some(3.5)),
        ];
        for (code, clock) in cases {
            emit(&mut sink, &effect_stop(first, indexed, code, clock));
        }
        sink.records.finish_wire_block(sink.cache);
        let wire = sink.records.wire.as_ref().unwrap();
        assert_eq!(wire.rows.len(), 4);
        let mut start = 0;
        for (obs, (code, clock)) in wire.rows.iter().zip(cases) {
            assert_eq!(obs.route, Route::EffectStop);
            let Ok(Value::EffectStop(stop)) = obs.value else {
                panic!("{version} {:?}", obs.value)
            };
            let end = start + 4 + usize::from(code.is_some()) + usize::from(clock.is_some());
            assert_eq!(obs.fields, start..end);
            start = end;
            assert_eq!(stop.effect_id, 123);
            assert_eq!(
                stop.source_id,
                if indexed {
                    EffectSource::IndexedZero
                } else {
                    EffectSource::DedicatedServerWorld
                }
            );
            assert!(!stop.local && stop.transient);
            assert_eq!(stop.stop_effect_type, code.map(|n| n as u8));
            assert_eq!(stop.stop_movement_time, clock);
        }
        assert_eq!(start, sink.records.fields.len());
        let n = wire.counts.get(Route::EffectStop);
        let width = if indexed { 9 } else { 297 };
        assert_eq!((n.observed, n.decoded, n.elements, n.leaves), (4, 4, 4, 21));
        assert_eq!(n.consumed_bits, 4 * (width + 66) + 3 * 32 + 2 * 2);
    }
}

#[test]
fn stops_require_live_member_checksums_and_manager_outer_identity() {
    for mutation in 0..13 {
        let mut rig = fixture("13.11", false);
        match mutation {
            0..=6 => {
                let (group, handle) = match mutation {
                    0..=3 | 5..=6 => (2, mutation),
                    _ => (1, 2),
                };
                let name = rig
                    .cache
                    .get_group_by_path(if group == 1 { CNC } else { ARGS })
                    .unwrap()
                    .get_field(handle)
                    .unwrap()
                    .name
                    .clone();
                rig.cache
                    .set_field_on_group(
                        group,
                        vrf_schema::NetFieldExport {
                            handle,
                            name,
                            compatible_checksum: 1,
                        },
                    )
                    .unwrap();
            }
            7 => rig
                .cache
                .set_net_guid_path(42, "EffectManager", None)
                .unwrap(),
            8 => rig
                .cache
                .set_net_guid_path(42, "EffectManager", Some(NetworkGuid(24)))
                .unwrap(),
            9 => rig
                .cache
                .set_net_guid_path(42, "Other", Some(NetworkGuid(22)))
                .unwrap(),
            10 => rig.declare_group(2, format!("Other:{STOP_RPC}"), 0, []),
            _ => {}
        }
        let mut sink = rig.sink();
        if mutation == 11 {
            sink.enable_checkpoint_block_context(
                vrf_export::CheckpointIdentity::new(0, "snapshot"),
                0,
                0,
            );
        }
        let mut bits = effect_stop(false, false, Some(1), Some(1.0));
        if mutation == 12 {
            bits.push(false);
        }
        emit(&mut sink, &bits);
        let wire = sink.records.wire.as_ref().unwrap();
        assert_eq!(wire.rows.len(), 1);
        assert_eq!(wire.rows[0].fields, 0..6);
        let value = &wire.rows[0].value;
        match mutation {
            11 => assert_eq!(value, &Err(Error::Unmeasured)),
            12 => assert!(matches!(value, Err(Error::ContinuousEffect(_)))),
            _ => assert_eq!(value, &Err(Error::Declaration), "mutation {mutation}"),
        }
        assert_eq!(wire.counts.get(Route::EffectStop).observed, 1);
        assert_eq!(wire.counts.get(Route::EffectStop).consumed_bits, 0);
    }
}

#[test]
fn a_static_manager_and_an_unrelated_signature_do_not_mask_the_exact_owner() {
    let mut rig = fixture("13.00", false);
    rig.declare_group(3, format!("Other:{STOP_RPC}"), 0, []);
    rig.cache
        .set_net_guid_path(43, "EffectManager", Some(NetworkGuid(23)))
        .unwrap();
    let mut sink = rig.sink();
    sink.set_current_group_path(CNC.into());
    sink.current_actor_guid = 23;
    sink.current_object_guid = Some(43);
    let bits = effect_stop(false, true, None, None);
    let (raw, n) = bits.finish();
    sink.on_rpc(2, n, BitReader::with_bit_len(&raw, n.into()).unwrap());
    let wire = sink.records.wire.as_ref().unwrap();
    assert_eq!(wire.rows.len(), 1);
    assert!(matches!(wire.rows[0].value, Ok(Value::EffectStop(_))));
    assert_eq!(wire.rows[0].fields, 0..4);
}

#[test]
fn bad_stops_do_not_swallow_the_next_call() {
    let mut rig = fixture("13.11", false);
    let mut sink = rig.sink();
    let good = effect_stop(false, false, Some(1), Some(1.0));
    let mut short = good.clone();
    short.truncate(short.len() - 14);
    for bad in [short, effect_stop(false, false, Some(3), Some(1.0)), vec![]] {
        emit(&mut sink, &bad);
        emit(&mut sink, &good);
    }
    let wire = sink.records.wire.as_ref().unwrap();
    assert_eq!(wire.rows.len(), 6);
    let mut start = 0;
    for (i, obs) in wire.rows.iter().enumerate() {
        assert_eq!(obs.fields.start, start);
        start = obs.fields.end;
        assert!(!obs.fields.is_empty());
        assert_eq!(
            matches!(obs.value, Err(Error::ContinuousEffect(_))),
            i % 2 == 0
        );
    }
    assert_eq!(start, sink.records.fields.len());
    let n = wire.counts.get(Route::EffectStop);
    assert_eq!(
        (n.observed, n.decoded, n.wire_errors, n.leaves),
        (6, 3, 3, 18)
    );
}

#[test]
fn a_self_referential_manager_is_not_an_actor_component() {
    let mut rig = fixture("13.11", false);
    rig.cache
        .set_net_guid_path(42, "EffectManager", Some(NetworkGuid(42)))
        .unwrap();
    let mut sink = rig.sink();
    sink.set_current_group_path(CNC.into());
    sink.current_actor_guid = 42;
    sink.current_object_guid = Some(42);
    let (raw, n) = effect_stop(false, false, None, None).finish();
    sink.on_rpc(2, n, BitReader::with_bit_len(&raw, n.into()).unwrap());
    let wire = sink.records.wire.as_ref().unwrap();
    assert_eq!(wire.rows[0].value, Err(Error::Declaration));
    assert_eq!(wire.counts.get(Route::EffectStop).declaration_refusals, 1);
}
