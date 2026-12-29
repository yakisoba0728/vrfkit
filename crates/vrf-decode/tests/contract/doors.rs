#![forbid(unsafe_code)]

use super::support::{RELEASE, registry, row};
use vrf_decode::{BuildId, Route, Scope, doors::*};
use vrf_records::{FieldValue, NetFieldExport};
use vrf_testkit::{
    doors::Site,
    replication::{guid, uint},
};

#[test]
fn opt_in_door_declarations_use_independent_function_handles() {
    let build = BuildId::for_branch(RELEASE).unwrap();
    let other = BuildId::for_branch("++Ares-Core+release-china-13.11").unwrap();
    for site in [Site::Bind, Site::Breeze, Site::Fracture, Site::Ascent] {
        let reg = registry(site.schema(1, 3));
        let schema = reg.packet_schema();
        let (declaration, expected) = if site == Site::Ascent {
            (WINDOW_BEGIN, Value::WindowRoundBegin)
        } else {
            (TIMED_BEGIN, Value::TimedRoundBegin)
        };
        let mut begin = row(
            declaration.path,
            declaration.handle,
            declaration.name,
            declaration.checksum,
            &vec![],
        );
        assert_eq!(decode(build, Scope::Main, schema, &begin), Some(expected));
        assert_eq!(decode(other, Scope::Main, schema, &begin), None);
        assert_eq!(decode(build, Scope::Checkpoint, schema, &begin), None);
        assert_eq!(Route::property(declaration.path, declaration.name), None);
        begin.raw_bits = None;
        begin.compatible_checksum = Some(45);
        assert_eq!(decode(build, Scope::Main, schema, &begin), None);
        begin.compatible_checksum = None;
        assert_eq!(decode(build, Scope::Main, schema, &begin), Some(expected));
        begin.handle = 1 - begin.handle;
        assert_eq!(decode(build, Scope::Main, schema, &begin), None);
    }
}

#[test]
fn exact_width_codes_and_false_state_are_retained() {
    let build = BuildId::for_branch(RELEASE).unwrap();
    let timed = registry(Site::Bind.schema(1, 3));
    for (key, width, expected) in [
        (DOOR_STATE, 3, Value::DoorState(7)),
        (TRANSITION, 2, Value::Transition(3)),
    ] {
        let mut field = row(
            key.path,
            key.handle,
            key.name,
            key.checksum,
            &uint((1 << width) - 1, width),
        );
        assert_eq!(
            decode(build, Scope::Main, timed.packet_schema(), &field),
            Some(expected)
        );
        field.raw_bits.as_mut().unwrap()[0] |= 1 << width;
        assert_eq!(
            decode(build, Scope::Main, timed.packet_schema(), &field),
            None
        );
        field.group_path = WINDOW.into();
        assert_eq!(
            decode(build, Scope::Main, timed.packet_schema(), &field),
            None
        );
    }
    let mut window = registry(Site::Ascent.schema(1, 3));
    let mut field = row(WINDOW, 1, "bHidden", HIDDEN.checksum, &vec![false]);
    field.value = FieldValue::Bool(false);
    assert_eq!(
        decode(build, Scope::Main, window.packet_schema(), &field),
        Some(Value::Hidden(false))
    );
    let die = row(
        WINDOW_FUNCTIONS,
        0,
        "OnDie.DamageCauser",
        CAUSER.checksum,
        &guid(58),
    );
    assert_eq!(
        decode(build, Scope::Main, window.packet_schema(), &die),
        Some(Value::OnDie { damage_causer: 58 })
    );
    window
        .set_field_on_group(
            2,
            NetFieldExport {
                handle: 0,
                name: "OnDie".into(),
                compatible_checksum: 42,
            },
        )
        .unwrap();
    assert_eq!(
        decode(build, Scope::Main, window.packet_schema(), &die),
        None
    );
}
