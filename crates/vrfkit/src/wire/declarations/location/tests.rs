use super::*;
use crate::{
    FieldValue,
    gameplay::tests::group,
    groups::{JANUS_CONTROLLER, REPLAY_CONTROLLER},
    wire::{Call, Capture, Routes, tests::field},
};
use vrf_schema::NetworkGuid;
use vrf_testkit::{BitWrite, BitWriter};

const BRANCH: &str = "++Ares-Core+release-12.06";
const TAGS: &str = "NetworkGameplayTagNodeIndex";

fn cache(bad: &str) -> NetGuidCache {
    let mut c = NetGuidCache::new();
    group(&mut c, 1, CNC, &[(0, PLAY.0, PLAY.1), (2, STOP.0, STOP.1)]);
    for (i, play, path) in [(2, true, PLAY_GROUP), (3, false, STOP_GROUP)] {
        let mut declarations = Vec::new();
        for h in 0..30 {
            if let Some((name, crc)) = signature(play, bad == "order", h) {
                declarations.push((h, name, crc));
                if let Some((_, args)) = list(h) {
                    declarations.push((h + 1, args[0].0, args[0].1));
                    declarations.push((h + 2, args[1].0, args[1].1 + u32::from(bad == "child")));
                }
            }
        }
        group(&mut c, i, path, &declarations);
    }
    group(
        &mut c,
        4,
        TAGS,
        &[
            (1, "FiringState.NumProjectiles", 0),
            (2, "FiringState.RandomSeed", 0),
            (
                3,
                if bad == "suffix" {
                    "FiringState.AttackVector.01"
                } else {
                    "FiringState.AttackVector.1"
                },
                0,
            ),
            (4, "FiringState.FiringState", 0),
            (5, "FiringState.FiringPlayerState", 0),
            (6, "FXC.EffectContext", u32::from(bad == "crc")),
            (7, "FiringState.AmmoRemaining", 0),
            (8, "Gameplay.PlayPingChatMsg", 0),
        ],
    );
    for (id, name, outer) in [
        (6, "ReplayEffect", if bad == "owner" { 8 } else { 4 }),
        (21, "Example_C", 23),
        (
            23,
            if bad == "package" {
                "/Game/Test/Example2"
            } else {
                "/Game/Test/Example"
            },
            0,
        ),
        (25, "WrappedNoiseEventData", 27),
        (27, "Default__FiringStateComponent", 29),
        (
            29,
            if bad == "noise" {
                "/Script/Other"
            } else {
                "/Script/ShooterGame"
            },
            0,
        ),
        (
            10,
            if bad == "state" {
                "FiringStateExtra"
            } else {
                "FiringState"
            },
            12,
        ),
    ] {
        c.set_net_guid_path(id, name, Some(NetworkGuid(outer)))
            .unwrap();
    }
    c
}

fn array(h: u32, pairs: &[(u32, BitWriter)]) -> BitWriter {
    let mut w = BitWriter::new();
    w.int_packed(pairs.len() as u32);
    for (i, (tag, value)) in pairs.iter().enumerate() {
        let tag = packed(*tag);
        w.int_packed(i as u32 + 1)
            .int_packed(h + 2)
            .int_packed(tag.bit_len())
            .extend_bits(&tag)
            .int_packed(h + 3)
            .int_packed(value.bit_len())
            .extend_bits(value)
            .int_packed(0);
    }
    w.int_packed(0);
    w
}

fn packed(v: u32) -> BitWriter {
    let mut w = BitWriter::new();
    w.int_packed(v);
    w
}

fn float(v: f32) -> BitWriter {
    let mut w = BitWriter::new();
    w.f32(v);
    w
}

fn invoke(play: bool, bad: &str) -> Result<Value, Error> {
    example_location(play, bad).1.value
}

pub(crate) fn example_location(
    play: bool,
    bad: &str,
) -> (Vec<FieldRecord>, crate::wire::Observation) {
    let (route, slot, function, path) = if play {
        (Route::LocationPlay, 0, PLAY.0, PLAY_GROUP)
    } else {
        (Route::LocationStop, 2, STOP.0, STOP_GROUP)
    };
    let c = cache(bad);
    let mut rows = vec![];
    let mut w = BitWriter::new();
    w.bit(false);
    let mut arg = |h, raw: BitWriter, value| {
        let (name, crc) = signature(play, false, h).unwrap();
        w.int_packed(h + 1)
            .int_packed(raw.bit_len())
            .extend_bits(&raw);
        let (bytes, n) = raw.finish();
        let mut row = field(CNC, slot, &format!("{function}.{name}"), crc, &bytes);
        row.bit_count = n;
        row.value = value;
        rows.push(row);
    };
    if play {
        arg(0, packed(21), FieldValue::I64(21));
    }
    let start = u32::from(play);
    let mut id = BitWriter::new();
    id.bits(123, 64);
    arg(start, id, FieldValue::I64(123));
    let mut source = BitWriter::new();
    source.bit(true).int_packed(0);
    arg(start + 1, source, FieldValue::Str("0".into()));
    arg(start + 2, vec![false], FieldValue::Bool(false));
    arg(start + 3, vec![true], FieldValue::Bool(true));
    if play {
        arg(5, packed(0), FieldValue::I64(0));
        let mut tagged = |h, raw: BitWriter| {
            let (bytes, n) = raw.finish();
            let json = decode_effect_blob_json(list(h).unwrap().0, &bytes, n).unwrap();
            arg(h, raw, FieldValue::Str(json));
        };
        if bad == "ping" {
            tagged(6, array(6, &[(8, float(1.))]));
        } else {
            let n = if bad == "count" { 2. } else { 1. };
            let mut values = vec![(1, float(n)), (2, float(-42.))];
            if bad != "absent" {
                values.insert(
                    if bad == "reversed" { 2 } else { 1 },
                    (7, float(if bad == "fraction" { 2.5 } else { 2. })),
                );
            }
            tagged(6, array(6, &values));
            let mut v = BitWriter::new();
            v.bits(if bad == "vector" { 0 } else { 1f64.to_bits() }, 64)
                .repeat(false, 128);
            tagged(10, array(10, &[(3, v)]));
            let mut refs = vec![
                (4, packed(10)),
                (5, packed(14)),
                (6, packed(if bad == "duplicate" { 14 } else { 16 })),
            ];
            if bad != "absent" {
                refs.insert(2, (65_535, packed(25)));
            }
            tagged(14, array(14, &refs));
        }
        arg(26, vec![false; 192], FieldValue::Str("(0,0,0)".into()));
        arg(27, vec![false; 3], FieldValue::Str("rot(0,0,0)".into()));
        if bad != "ping" {
            arg(28, vec![true, true, false], FieldValue::I64(3));
        }
        arg(29, float(2.5), FieldValue::F64(2.5));
    } else {
        arg(4, float(-1.), FieldValue::F64(-1.));
    }
    w.int_packed(0);
    match bad {
        "overlay" => rows[2].value = FieldValue::None,
        "projection" => rows[6].value = FieldValue::Str("[]".into()),
        "payload" => rows[0].raw_bits.as_mut().unwrap()[0] ^= 2,
        "channel" => rows[2].channel_index += 1,
        "tail" => {
            w.bit(false);
        }
        "missing" => {
            rows.pop();
        }
        _ => (),
    }
    let (bytes, n) = w.finish();
    let r = BitReader::with_bit_len(&bytes, n.into()).unwrap();
    let mut capture = Capture::new(BRANCH, Routes::only(&[route]));
    let mut call = capture.capture_call(CNC, slot, Some(function), &r).unwrap();
    let Call::Location { actor_class, .. } = &mut call else {
        panic!()
    };
    *actor_class = Some(
        if bad == "class" {
            REPLAY_CONTROLLER
        } else {
            JANUS_CONTROLLER
        }
        .into(),
    );
    if bad == "snapshot" {
        capture.set_checkpoint();
    }
    capture.call(&c, &rows, 0, Some(path), call);
    assert_eq!(capture.rows.len(), 1);
    let obs = capture.rows.pop().unwrap();
    assert_eq!(obs.fields, 0..rows.len());
    assert_eq!(obs.route, route);
    if obs.value.is_ok() {
        let counts = capture.counts.get(route);
        assert_eq!((counts.elements, counts.leaves), (1, rows.len() as u64));
        assert_eq!(
            counts.consumed_bits,
            rows.iter().map(|r| u64::from(r.bit_count)).sum::<u64>()
        );
    }
    (rows, obs)
}

#[test]
fn complete_play_stop_and_ping_are_distinct_even_on_one_component() {
    let Value::LocationStop(s) = invoke(false, "").unwrap() else {
        panic!()
    };
    assert_eq!(s.stop_movement_time, -1.);
    let Value::LocationPlay(p) = invoke(true, "").unwrap() else {
        panic!()
    };
    assert_eq!(p.values.id, s.id);
    let shot = p.firing.unwrap();
    assert_eq!(
        (
            shot.weapon_net_guid,
            shot.state_net_guid,
            shot.player_state_net_guid,
            shot.character_net_guid
        ),
        (12, 10, 14, 16)
    );
    assert_eq!(
        (shot.random_seed, shot.ammo_remaining, shot.noise_net_guid),
        (-42., Some(2), Some(25))
    );
    let Value::LocationPlay(p) = invoke(true, "absent").unwrap() else {
        panic!()
    };
    let shot = p.firing.unwrap();
    assert_eq!(
        (
            shot.ammo_remaining,
            shot.noise_net_guid,
            shot.burst_shot_number
        ),
        (None, None, None)
    );
    let Value::LocationPlay(p) = invoke(true, "ping").unwrap() else {
        panic!()
    };
    assert!(p.firing.is_none());
    assert_eq!(p.values.alliance_filter, None);
}

#[test]
fn the_replay_effect_declaration_payload_and_all_firing_evidence_must_agree() {
    for play in [true, false] {
        for bad in [
            "owner", "order", "class", "overlay", "payload", "channel", "tail", "missing",
            "snapshot",
        ] {
            assert!(invoke(play, bad).is_err(), "{play} {bad}");
        }
    }
    for bad in [
        "projection",
        "package",
        "child",
        "suffix",
        "noise",
        "state",
        "duplicate",
        "crc",
        "count",
        "fraction",
        "vector",
        "reversed",
    ] {
        assert!(invoke(true, bad).is_err(), "{bad}");
    }
}

#[test]
fn capture_is_scoped_to_the_controller_component_and_function_slot() {
    let r = BitReader::new(&[]);
    for route in Route::all() {
        let capture = Capture::new(BRANCH, Routes::only(&[route]));
        for (h, expected) in [(0, Route::LocationPlay), (2, Route::LocationStop)] {
            assert_eq!(
                capture.capture_call(CNC, h, None, &r).is_some(),
                route == expected
            );
            assert!(capture.capture_call("Other", h, None, &r).is_none());
        }
        assert!(capture.capture_call(CNC, 1, None, &r).is_none());
    }
}
