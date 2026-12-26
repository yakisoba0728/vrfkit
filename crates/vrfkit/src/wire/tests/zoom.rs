use super::*;
use vrf_net::types::NetworkGuid;
const COMPONENT: &str = "/Script/ShooterGame.ZoomMultiplierComponent";
const OTHER: &str = "/Script/ShooterGame.AnimatedZoomComponent";

fn setup(path: &str, slot: u32, code: u8) -> (NetGuidCache, FieldRecord) {
    let (name, crc) = if slot == 10 {
        ("TransitionState", 3908566806)
    } else {
        ("CooldownOption", 4213044345)
    };
    let mut cache = NetGuidCache::new();
    declare(&mut cache, 1, path, slot, &[(name, crc)]);
    cache
        .set_net_guid_path(
            6,
            if path == COMPONENT {
                "ZoomMultiplier"
            } else {
                "AnimatedZoom"
            },
            Some(NetworkGuid(4)),
        )
        .unwrap();
    let mut row = field(path, slot, name, crc, &[code]);
    row.bit_count = 2;
    (cache, row)
}

fn observe(
    build: &str,
    checkpoint: bool,
    cache: &NetGuidCache,
    row: &FieldRecord,
) -> Result<Value, Error> {
    let mut capture = Capture::new(&format!("++Ares-Core+release-{build}"), Routes::ALL);
    if checkpoint {
        capture.set_checkpoint();
    }
    capture.block(cache, std::slice::from_ref(row));
    let obs = capture.rows.pop().unwrap();
    let c = capture.counts.get(obs.route);
    assert_eq!(
        obs.route,
        if row.field_name.as_deref() == Some("TransitionState") {
            Route::ZoomTransition
        } else {
            Route::ZoomCooldown
        }
    );
    let n = u64::from(obs.value.is_ok());
    assert_eq!(
        (c.observed, c.decoded, c.elements, c.leaves, c.consumed_bits),
        (1, n, n, n, 2 * n)
    );
    obs.value
}

#[test]
fn zoom_codes_distinguish_property_component_and_snapshot() {
    for (path, slot, main, cp) in [
        (COMPONENT, 10, 0b111, 0b110),
        (COMPONENT, 9, 0b011, 0b011),
        (OTHER, 9, 0b010, 0b010),
    ] {
        for code in 0..8u8 {
            let (cache, row) = setup(path, slot, code);
            for (checkpoint, mask) in [(false, main), (true, cp)] {
                let expected = if mask & (1 << code) != 0 {
                    Ok(Value::ZoomCode(code))
                } else {
                    Err(Error::Code)
                };
                assert_eq!(observe("13.11", checkpoint, &cache, &row), expected);
            }
        }
    }
}

#[test]
fn zoom_refuses_wrong_scope_owner_and_unknown_forms() {
    for (path, slot, build) in [
        (COMPONENT, 10, "12.11"),
        (OTHER, 9, "12.08"),
        (OTHER, 9, "13.09"),
        (COMPONENT, 9, "12.10"),
        (COMPONENT, 10, "13.00"),
    ] {
        let (cache, row) = setup(path, slot, 1);
        assert_eq!(observe(build, false, &cache, &row), Err(Error::Unmeasured));
    }
    for path in [OTHER, "Other"] {
        let (cache, row) = setup(path, 10, 1);
        assert_eq!(
            observe("13.11", false, &cache, &row),
            Err(Error::Declaration)
        );
    }
    let (cache, row) = setup(COMPONENT, 9, 1);
    assert_eq!(
        observe("12.11", false, &cache, &row),
        Ok(Value::ZoomCode(1))
    );
    for i in 0..7 {
        let (mut cache, mut row) = setup(COMPONENT, 10, 1);
        match i {
            0 => row.handle = 9,
            1 => row.compatible_checksum = None,
            2 => row.actor_net_guid = 8,
            3 => cache
                .set_net_guid_path(6, "Other", Some(NetworkGuid(4)))
                .unwrap(),
            4 => row.bit_count = 1,
            5 => row.raw_bits = None,
            _ => row.value = FieldValue::I64(2),
        }
        assert!(observe("13.11", false, &cache, &row).is_err());
    }
}

#[test]
fn repeated_zeroes_are_independent_writes_and_typed_values_must_agree() {
    let (cache, raw) = setup(COMPONENT, 9, 0);
    let mut typed = raw.clone();
    typed.value = FieldValue::I64(0);
    let mut bad = typed.clone();
    bad.value = FieldValue::I64(1);
    let mut capture = Capture::new(BUILD, Routes::only(&[Route::ZoomCooldown]));
    capture.block(&cache, &[raw, typed, bad]);
    let c = capture.counts.get(Route::ZoomCooldown);
    assert_eq!(
        (c.observed, c.decoded, c.consumed_bits, c.wire_errors),
        (3, 2, 4, 1)
    );
    for (i, obs) in capture.rows.iter().enumerate() {
        assert_eq!(obs.fields, i..i + 1);
        assert_eq!(
            obs.value,
            if i == 2 {
                Err(Error::Code)
            } else {
                Ok(Value::ZoomCode(0))
            }
        );
    }
}
