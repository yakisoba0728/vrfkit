#![forbid(unsafe_code)]

use super::*;

#[test]
fn cached_decimal_spelling_agrees_with_serde_for_extremes_and_collisions() {
    let mut inputs = vec![
        0.0,
        -0.0,
        f64::MIN,
        f64::MAX,
        f64::MIN_POSITIVE,
        f64::from_bits(1),
        9_007_199_254_740_991.0,
        f64::from(0.1_f32),
        f64::EPSILON,
        f64::INFINITY,
        f64::NAN,
    ];
    let mut seed = 13_u64;
    for _ in 0..20_000 {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        let n = f64::from_bits(seed);
        inputs.extend([n, n, f64::from_bits(seed ^ 1), n]);
    }
    let expected = serde_json::to_vec(&inputs).unwrap();
    for samples in [0, 4095, 4096, 1_000_000] {
        let mut actual = Vec::new();
        inputs
            .serialize(&mut serde_json::Serializer::with_formatter(
                &mut actual,
                Numbers::new(samples),
            ))
            .unwrap();
        assert_eq!(actual, expected);
    }
}

#[test]
fn multishot_vectors_remain_ordered_and_optional_fields_remain_absent() {
    let event = Event {
        t: 6,
        p: Some(2),
        order: 999,
        action: Activity::Shot(Box::new(Shot {
            count: 2,
            at: None,
            ammo: Some(0),
            burst: None,
            weapon: "sample \"label\"\n",
            vectors: Box::new([[1.0, 0.0, 0.0], [0.0, -1.0, 0.0]]),
        })),
    };
    assert_eq!(
        serde_json::to_string(&event).unwrap(),
        r#"{"t":6,"kind":"shot","p":2,"vector":[1.0,0.0,0.0],"extraVectors":[[0.0,-1.0,0.0]],"projectileCount":2,"ammo":0,"weapon":"sample \"label\"\n"}"#
    );
}

#[test]
fn clearing_state_and_missing_fields_have_different_json() {
    let mut timeline = Timeline::default();
    timeline.state(1, 11, 2, Change::Weapon(None));
    timeline.state(
        1,
        12,
        2,
        Change::Equipped {
            weapon: Some("Flash"),
            slot: 4,
        },
    );
    assert_eq!(
        serde_json::to_string(&timeline.states).unwrap(),
        r#"[{"t":1,"p":2,"weapon":null},{"t":1,"p":2,"weapon":"Flash","equippedSlot":4}]"#
    );
}
