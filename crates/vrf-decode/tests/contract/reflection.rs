#![forbid(unsafe_code)]

use super::support::{RELEASE, registry, row};
use vrf_decode::{
    Packet,
    Scope::{Checkpoint, Main},
    doors::*,
    enums,
    reflection::{ArgumentSource, Decoder, Error, ModifierChange, Value},
};
use vrf_records::FieldValue;
use vrf_testkit::{
    BitWrite,
    doors::Site,
    replication::{array, guid, layout, uint},
    schema::{Group, Guid, Snapshot},
};

#[test]
fn property_declaration_projection_and_unknown_checksum_have_distinct_outcomes() {
    let path =
        "/Game/Characters/Iris/S0/Ability_E/GameObject_Iris_E_Smoke.GameObject_Iris_E_Smoke_C";
    let crc = 2250887200;
    let registry = registry(Snapshot {
        groups: vec![Group::new(1, path, 17).field(15, "200", crc)],
        ..Snapshot::default()
    });
    let schema = registry.packet_schema();
    let decoder = Decoder::for_branch(RELEASE).unwrap();
    let mut field = row(path, 15, "200", crc, &uint(7, 3));
    assert_eq!(
        decoder.scalar(schema, &field, Main).unwrap().unwrap().value,
        Value::Code(7)
    );
    assert_eq!(
        decoder.scalar(schema, &field, Checkpoint),
        Some(Err(Error::Scope))
    );
    let valid = field.clone();
    field.value = FieldValue::I64(4);
    assert_eq!(
        decoder.scalar(schema, &field, Main),
        Some(Err(Error::Projection))
    );
    let mut unknown = valid.clone();
    unknown.compatible_checksum = Some(3);
    assert!(decoder.scalar(schema, &unknown, Main).is_none());
    // Sharing the filter bits of a measured checksum must not turn an
    // unknown field into a declaration or scope refusal.
    let mut collision = valid.clone();
    collision.compatible_checksum = Some(crc ^ (1 << 31));
    assert!(decoder.scalar(schema, &collision, Main).is_none());
    let fields = [valid, field, unknown];
    let packet = Packet::new(schema, &fields, &[]);
    assert_eq!(decoder.scalars(packet, Main).count(), 2);
    let enums = enums::Decoder::for_branch(RELEASE).unwrap();
    assert_eq!(
        enums.coverage(packet, Main),
        enums::Coverage {
            accepted: 1,
            refused: 1,
            unmatched: 1
        }
    );
}

#[test]
fn array_enums_retain_unobserved_codes_and_sparse_indices() {
    let path = "/Script/ShooterGame.OwnerExclusivePlayerInfo";
    let crc = 976048801;
    let registry = registry(Snapshot {
        groups: vec![
            Group::new(1, path, 53)
                .field(18, "TrackedRewards", crc)
                .field(31, "RewardGrantStrategy", 3589631714)
                .field(32, "Source", 1118571008),
        ],
        ..Snapshot::default()
    });
    let schema = registry.packet_schema();
    let decoder = enums::Decoder::for_branch(RELEASE).unwrap();
    let field = row(
        path,
        18,
        "TrackedRewards",
        crc,
        &array(6, &[(3, vec![(31, uint(2, 2)), (32, uint(0, 3))])]),
    );
    let enums::Update::Array(members) = decoder.decode(schema, &field, Main).unwrap().unwrap()
    else {
        panic!()
    };
    assert_eq!(members.len(), 2);
    assert_eq!(
        members[0].path(),
        &[enums::Element {
            array_handle: 18,
            index: 3
        }]
    );
    assert!(!members[0].code.observed());
    assert!(members[1].code.observed());
    let reflected = Decoder::for_branch(RELEASE)
        .unwrap()
        .array(schema, &field, Main)
        .unwrap()
        .unwrap();
    assert_eq!(reflected.delta.edits[0].index, 3);
    let resize = row(
        path,
        18,
        "TrackedRewards",
        crc,
        &[array(5, &[]), vec![false; 8]].concat(),
    );
    assert_eq!(
        decoder.decode(schema, &resize, Main),
        Some(Ok(enums::Update::Array(vec![])))
    );
    assert_eq!(
        decoder.decode(schema, &resize, Checkpoint),
        Some(Err(enums::Error::Framing))
    );
}

#[test]
fn method_masks_and_original_payloads_must_agree() {
    let registry = registry(Site::Ascent.schema(1, 3));
    let schema = registry.packet_schema();
    let decoder = Decoder::for_branch(RELEASE).unwrap();
    let mut arg = row(
        WINDOW_FUNCTIONS,
        0,
        "OnDie.DamageCauser",
        CAUSER.checksum,
        &guid(84),
    );
    let (wire, bits) = layout(&[(0, guid(84))]).finish();
    let call = decoder
        .method_call(schema, Main, std::slice::from_ref(&arg), &wire, bits)
        .unwrap();
    assert_eq!(call.scalar(0), Some(&Value::NetGuid(84)));
    assert_eq!(call.argument(0).unwrap().bit_offset, 17);
    assert_eq!(call.named("DamageCauser").count(), 1);
    assert!(
        decoder
            .method_call(schema, Main, &[arg.clone(), arg.clone()], &wire, bits)
            .is_err()
    );
    let (wire, bits) = layout(&[(0, guid(85))]).finish();
    assert_eq!(
        decoder.method_call(schema, Main, std::slice::from_ref(&arg), &wire, bits),
        Err(Error::Projection)
    );
    arg.raw_bits = None;
    arg.compatible_checksum = None;
    arg.handle = WINDOW_BEGIN.handle;
    arg.field_name = Some(WINDOW_BEGIN.name.into());
    arg.bit_count = 0;
    assert_eq!(
        decoder
            .method_call(schema, Main, &[arg], &[], 0)
            .unwrap()
            .arguments
            .len(),
        0
    );
}

#[test]
fn inherited_parameter_handles_require_agreement_across_live_groups() {
    let decoder = Decoder::for_branch("++Ares-Core+release-13.01").unwrap();
    let receiver =
        "/Game/GameModes/Modifiers/GhostInputModifier.GhostInputModifier_C_ClassNetCache";
    let modifier = decoder.catalog(Main).handle_modifier(receiver).unwrap();
    let group = |id, path| {
        Group::new(id, path, 3)
            .field(0, "CallingPlayer", 1044773357)
            .field(1, "NewValue", 2686166430)
    };
    let mut setup = Snapshot {
        guids: vec![Guid::new(68, 66, modifier.component())],
        groups: vec![
            Group::new(1, receiver, 1).field(0, "ClientNotifyValueChanged", 1213481835),
            group(2, modifier.parameters().path),
            group(3, modifier.agreeing().unwrap().path),
        ],
    };
    let mut r = row(receiver, 0, "ClientNotifyValueChanged._h0", 0, &guid(42));
    r.compatible_checksum = None;
    r.object_net_guid = Some(68);
    let (wire, bits) = layout(&[(0, guid(42))]).finish();
    let source = [r];
    let tables = registry(setup.clone());
    let call = decoder
        .method_call(&tables, Main, &source, &wire, bits)
        .unwrap();
    assert_eq!(
        call.argument_source,
        ArgumentSource::Handles {
            agreeing: modifier.agreeing()
        }
    );
    assert_eq!(
        call.modifier_change(),
        Some(ModifierChange::Boolean {
            calling_player: 42,
            new_value: None
        })
    );
    setup
        .groups
        .push(group(4, "Other:ClientNotifyValueChanged"));
    assert_eq!(
        decoder.method_call(&registry(setup), Main, &source, &wire, bits),
        Err(Error::Declaration)
    );
}
