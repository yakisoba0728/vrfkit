use super::*;
use crate::{
    FieldValue,
    wire::{
        Call, Capture, Routes,
        tests::{declare, field},
    },
};
use vrf_testkit::{BitWrite, BitWriter};

fn call(version: &str, route: Route, handles: &[u32], bad: &str) -> Result<Value, Error> {
    example_spawn(version, route, handles, bad).1.value
}

pub(crate) fn example_spawn(
    version: &str,
    route: Route,
    handles: &[u32],
    bad: &str,
) -> (Vec<FieldRecord>, crate::wire::Observation) {
    let owner = if bad == "swift" {
        SWIFT_STATE_CNC
    } else {
        BOMB_STATE_CNC
    };
    let branch = format!("++Ares-Core+release-{version}");
    let reset = route == Route::ResetForRespawn;
    let (slot, func, path, members) = if reset {
        (
            if version == "11.06" { 31 } else { 33 },
            RESET,
            RESET_GROUP,
            POSE,
        )
    } else {
        (19, RAISE, RAISE_GROUP, PLAYERS)
    };
    let mut c = NetGuidCache::new();
    let mut args = members;
    if bad == "declaration" {
        args[0].1 += 1;
    }
    declare(
        &mut c,
        1,
        owner,
        slot,
        &[(func.0, func.1 + u32::from(bad == "function"))],
    );
    declare(&mut c, 2, path, 0, &args);
    let mut rows = Vec::new();
    let mut w = BitWriter::new();
    w.bit(false);
    for &h in handles {
        let (key, crc) = members[h as usize];
        let mut raw = BitWriter::new();
        let value = if h == 0 || (!reset && h == 1) {
            let id = if bad == "odd" {
                7
            } else if bad == "game" {
                4
            } else if bad == "zero" {
                0
            } else if bad == "self" {
                6
            } else {
                6 + 2 * h
            };
            raw.int_packed(id);
            FieldValue::I64(i64::from(id))
        } else if reset {
            let [x, y, z] = match h {
                1 => [0., 0., -0.5],
                2 => [1.125, 2., 3.],
                _ => [1., 1., if bad == "scale" { 0. } else { 1. }],
            };
            for v in [x, y, z] {
                raw.bytes(&f64::to_le_bytes(v));
            }
            FieldValue::Str(vrf_decode::FVector { x, y, z }.to_string())
        } else {
            let n = if bad == "kills" { 0 } else { h };
            raw.bytes(&n.to_le_bytes());
            FieldValue::I64(i64::from(n))
        };
        w.int_packed(h + 1 + u32::from(bad == "handle"))
            .int_packed(raw.bit_len())
            .extend_bits(&raw);
        let mut r = field(
            owner,
            slot,
            &format!("{}.{key}", func.0),
            crc,
            &raw.finish().0,
        );
        r.object_net_guid = None;
        r.value = value;
        rows.push(r);
    }
    w.int_packed(0);
    match bad {
        "tail" => {
            w.bit(false);
        }
        "value" => rows[0].value = FieldValue::I64(8),
        "vector" => rows[2].value = FieldValue::Str("(0,0,0)".into()),
        "channel" => rows[1].channel_index += 1,
        "slot" => rows[0].handle += 1,
        "component" => rows[0].object_net_guid = Some(10),
        "raw" => rows[1].raw_bits.as_mut().unwrap()[0] ^= 2,
        _ => (),
    }
    let (data, n) = w.finish();
    let body = BitReader::with_bit_len(&data, n.into()).unwrap();
    let mut capture = Capture::new(&branch, Routes::only(&[route]));
    if bad == "saved" {
        capture.set_checkpoint();
    }
    let mut call = capture
        .capture_call(owner, slot, Some(func.0), &body)
        .unwrap();
    let Call::Actor { actor_class, .. } = &mut call else {
        panic!()
    };
    *actor_class = Some(
        if bad == "class" {
            "Other"
        } else {
            owner.strip_suffix("_ClassNetCache").unwrap()
        }
        .into(),
    );
    capture.call(&c, &rows, 0, Some(path), call);
    let obs = capture.rows.pop().unwrap();
    assert_eq!(obs.route, route);
    assert_eq!(obs.fields, 0..rows.len());
    let counts = capture.counts.get(route);
    assert_eq!(counts.observed, 1);
    if obs.value.is_ok() {
        assert_eq!(counts.elements, 1);
        assert_eq!((counts.decoded, counts.leaves), (1, handles.len() as u64));
        assert_eq!(
            counts.consumed_bits,
            rows.iter().map(|r| u64::from(r.bit_count)).sum::<u64>()
        );
    } else {
        assert_eq!(
            (
                counts.decoded,
                counts.consumed_bits,
                counts.elements,
                counts.leaves
            ),
            (0, 0, 0, 0)
        );
        assert_eq!(
            (
                counts.unmeasured,
                counts.declaration_refusals,
                counts.wire_errors
            ),
            match obs.value {
                Err(Error::Unmeasured) => (1, 0, 0),
                Err(Error::Declaration) => (0, 1, 0),
                _ => (0, 0, 1),
            }
        );
    }
    (rows, obs)
}

#[test]
fn reset_keeps_translation_and_rotation_in_measured_order() {
    for version in ["11.06", "12.10", "13.11", "china-13.11"] {
        let Value::ResetForRespawn(pose) =
            call(version, Route::ResetForRespawn, &[0, 1, 2, 3], "").unwrap()
        else {
            panic!()
        };
        assert_eq!(pose.translation, [1.125, 2., 3.]);
        assert!((pose.yaw_degrees - 300.).abs() < 1e-10);
    }
    let reset = |args: &[u32], bad| call("13.11", Route::ResetForRespawn, args, bad);
    assert_eq!(reset(&[0, 1, 2, 3], "vector"), Err(Error::Code));
    assert_eq!(
        reset(&[0, 1, 2, 3], "scale"),
        Err(Error::ResetPose(reset_pose::Error::Value))
    );
    assert_eq!(reset(&[0, 1, 2], ""), Err(Error::Code));
}

#[test]
fn optional_counters_stay_on_their_own_resurrection_participant() {
    for h in [&[0, 1][..], &[0, 1, 2], &[0, 1, 3], &[0, 1, 2, 3]] {
        for bad in ["", "self"] {
            let Value::Resurrect(r) = call("13.08", Route::Resurrect, h, bad).unwrap() else {
                panic!()
            };
            assert_eq!(r.caster_player_state, 6);
            assert_eq!(r.target_player_state, if bad == "self" { 6 } else { 8 });
            assert_eq!(r.caster_kills, h.contains(&2).then_some(2));
            assert_eq!(r.target_kills, h.contains(&3).then_some(3));
        }
    }
    assert_eq!(call("13.08", Route::Resurrect, &[0], ""), Err(Error::Code));
    for h in [&[1, 0][..], &[0, 1, 1], &[0, 1, 3, 2]] {
        assert_eq!(
            call("13.08", Route::Resurrect, h, ""),
            Err(Error::Declaration)
        );
    }
    assert_eq!(
        call("13.08", Route::Resurrect, &[0, 1, 3], "kills"),
        Err(Error::Code)
    );
    assert_eq!(
        call("12.10", Route::Resurrect, &[0, 1], ""),
        Err(Error::Unmeasured)
    );
}

#[test]
fn swift_and_bomb_enable_only_observed_branch_and_function_pairs() {
    for r in [Route::Resurrect, Route::ResetForRespawn] {
        let args = &[0, 1, 2, 3];
        assert!(call("13.09", r, args, "swift").is_ok());
        assert_eq!(call("13.09", r, args, ""), Err(Error::Unmeasured));
        let swift = call("13.11", r, args, "swift").unwrap();
        assert_eq!(swift, call("13.11", r, args, "").unwrap());
        assert_eq!(call("13.08", r, args, "swift"), Err(Error::Unmeasured));
        let swift = call("11.06", r, args, "swift");
        if r == Route::ResetForRespawn {
            assert!(matches!(swift, Ok(Value::ResetForRespawn(_))));
        } else {
            assert_eq!(swift, Err(Error::Unmeasured));
        }
    }
}

#[test]
fn reject_incomplete_disagreeing_or_misattributed_calls() {
    for route in [Route::ResetForRespawn, Route::Resurrect] {
        let read = |bad| call("13.11", route, &[0, 1, 2, 3], bad);
        assert!(read("").is_ok());
        for bad in [
            "function",
            "declaration",
            "class",
            "channel",
            "slot",
            "component",
        ] {
            assert_eq!(read(bad), Err(Error::Declaration), "{route:?} {bad}");
        }
        for bad in ["game", "tail", "value", "handle", "raw"] {
            assert_eq!(read(bad), Err(Error::Code), "{route:?} {bad}");
        }
        for bad in ["zero", "odd"] {
            let expected = if route == Route::ResetForRespawn {
                Error::ResetPose(reset_pose::Error::Value)
            } else {
                Error::Code
            };
            assert_eq!(read(bad), Err(expected), "{route:?} {bad}");
        }
        assert_eq!(read("saved"), Err(Error::Unmeasured));
    }
}
