use super::super::{Body, MemberValue, Value};
use super::*;
use crate::UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME as UNRESOLVED;
use crate::gameplay::tests::{batch, group_sized, set_field};
use crate::wire::tests::field;
use vrf_schema::{NetGuidCache, NetworkGuid};
use vrf_testkit::{BitWrite, BitWriter};

fn decoder(version: &str) -> Decoder {
    Decoder::for_branch(&format!("++Ares-Core+release-{version}")).unwrap()
}

fn signature(group: &str, name: &str, body: Body, d: Decoder) -> &'static InstanceMethod {
    d.instance_methods(group, Scope::Main)
        .find(|m| m.name == name && m.body == body)
        .unwrap()
}

fn fixture(
    m: &InstanceMethod,
    body: &[bool],
    params: &[(u32, &str, u32)],
) -> (NetGuidCache, ActorRecord, FieldRecord) {
    let mut cache = NetGuidCache::new();
    group_sized(
        &mut cache,
        1,
        m.receiver,
        m.slots,
        [(m.handle, m.name, m.compatible_checksum)],
    );
    if let Some(group) = m.parameters {
        group_sized(
            &mut cache,
            2,
            group.path,
            group.slots,
            params.iter().copied(),
        );
    }
    let mut w = BitWriter::new();
    let mapped = m.instance.source == InstanceSource::MapTargeting;
    if !mapped {
        w.serialized_int(m.handle, m.slots.max(2))
            .int_packed(body.len() as u32);
    }
    let (raw, bits) = w.extend_bits(body).finish();
    let mut row = field(m.instance.name, u32::MAX, UNRESOLVED, 0, &raw);
    row.compatible_checksum = None;
    row.bit_count = bits;
    let mut open = ActorRecord {
        packet_id: 1,
        channel_index: row.channel_index,
        actor_net_guid: row.actor_net_guid,
        event: "open",
        class_path: Some(m.instance.context.into()),
        ..ActorRecord::default()
    };
    match m.instance.source {
        InstanceSource::Component | InstanceSource::MapTargeting => {
            let obj = if mapped {
                "MapTargetingState"
            } else {
                m.instance.name
            };
            cache
                .set_net_guid_path(6, obj, Some(NetworkGuid(4)))
                .unwrap();
            if mapped {
                group_sized(&mut cache, 3, m.instance.name, m.slots, []);
                row.field_name = None;
                row.handle = m.handle;
                if bits == 0 {
                    row.raw_bits = None;
                }
            }
        }
        InstanceSource::Actor => row.object_net_guid = None,
        InstanceSource::Nested => unreachable!(),
        InstanceSource::Level | InstanceSource::Placed => {
            row.actor_net_guid = 5;
            row.object_net_guid = None;
            open.actor_net_guid = 5;
            open.class_path = None;
            if m.instance.source == InstanceSource::Placed {
                row.group_path = format!(
                    "{}_UAID_{}_{}",
                    m.instance.name,
                    "A".repeat(18),
                    "0".repeat(10)
                )
                .into();
            }
            cache
                .set_net_guid_path(5, &row.group_path, Some(NetworkGuid(7)))
                .unwrap();
            cache
                .set_net_guid_path(7, "PersistentLevel", Some(NetworkGuid(9)))
                .unwrap();
            cache
                .set_net_guid_path(9, m.instance.context, None)
                .unwrap();
        }
    }
    (cache, open, row)
}

fn decode(
    d: Decoder,
    c: &NetGuidCache,
    a: &ActorRecord,
    r: &FieldRecord,
) -> Result<InstanceCall, Error> {
    d.instance_call(PacketSchema(c), r, Scope::Main, Some(a))
        .unwrap()
}

fn parameter(handle: u32, value: &[bool]) -> BitWriter {
    let mut w = BitWriter::new();
    w.bit(false)
        .int_packed(handle + 1)
        .int_packed(value.len() as u32)
        .extend_bits(value)
        .int_packed(0);
    w
}

#[test]
fn wall_plate_keeps_zero_omitted_and_explicit_causer_layouts_separate() {
    let early = decoder("11.07");
    let late = decoder("13.11");
    for (d, kind, body) in [
        (early, Body::ZeroBits, vec![]),
        (late, Body::Omitted, vec![false; 9]),
        (
            late,
            Body::Parameters,
            parameter(0, BitWriter::new().int_packed(256)),
        ),
    ] {
        let m = signature("RespawningWallPlate2_2", "OnDie", kind, d);
        let (c, a, r) = fixture(m, &body, &[(0, "DamageCauser", 60_302_591)]);
        let call = decode(d, &c, &a, &r).unwrap();
        assert_eq!(call.method, m);
        assert_eq!(call.body_bit_count, body.len() as u32);
        assert_eq!(call.body_bit_offset + call.body_bit_count, r.bit_count);
        let other = if d == early { late } else { early };
        assert_eq!(decode(other, &c, &a, &r), Err(Error::Framing));
        if kind == Body::Parameters {
            assert_eq!(call.scalar(0), Some(&Value::NetGuid(256)));
            assert_eq!(call.arguments[0].bit_offset, call.body_bit_offset + 17);
        } else {
            assert!(call.arguments.is_empty());
        }
        assert_eq!(
            d.instance_call(PacketSchema(&c), &r, Scope::Checkpoint, Some(&a)),
            Some(Err(Error::Scope))
        );
    }
}

#[test]
fn retained_life_requires_positive_flag_and_exact_source_and_declarations() {
    let d = decoder("13.11");
    let m = signature(
        "DamageSection_Vampire_Q_BloodArmor",
        "MulticastNotifySetLife",
        Body::Parameters,
        d,
    );
    let fields = [(1, "bNewAlive", 3_653_658_445)];
    let body = parameter(1, &[true]);
    let (mut c, mut a, mut r) = fixture(m, &body, &fields);
    let call = decode(d, &c, &a, &r).unwrap();
    assert_eq!(call.life(), Some((None, true)));
    assert_eq!(
        call.arguments[0].value,
        MemberValue::Scalar(Value::Flag(true))
    );
    assert_eq!(
        d.instance_call(PacketSchema(&c), &r, Scope::Main, None),
        Some(Err(Error::Declaration))
    );
    a.channel_index += 1;
    assert!(decode(d, &c, &a, &r).is_err());
    a.channel_index -= 1;
    r.handle = 0;
    assert_eq!(decode(d, &c, &a, &r), Err(Error::Projection));
    r.handle = u32::MAX;
    set_field(&mut c, 2, 1, fields[0].1, fields[0].2 + 1);
    assert_eq!(decode(d, &c, &a, &r), Err(Error::Declaration));
    set_field(&mut c, 2, 1, fields[0].1, fields[0].2);
    set_field(&mut c, 1, m.handle, "Other", m.compatible_checksum);
    assert_eq!(decode(d, &c, &a, &r), Err(Error::Declaration));
    for corrupt in [
        parameter(1, &[false]),
        parameter(1, &[true, true]),
        parameter(0, &[true]),
        body.clone().bit(false).clone(),
        body[..body.len() - 1].to_vec(),
    ] {
        let (c, a, r) = fixture(m, &corrupt, &fields);
        assert!(decode(d, &c, &a, &r).is_err());
    }
}

#[test]
fn blueprint_call_on_a_native_hole_requires_the_complete_array() {
    let d = decoder("13.11");
    let group = "/Script/ShooterGame.MapTargetingStateComponent_ClassNetCache";
    let m = signature(
        group,
        "MulticastRespondToValidMapClick",
        Body::Parameters,
        d,
    );
    let members = [
        (0, "WorldLocation", 2_052_180_909),
        (1, "WorldLocation", 3_965_480_401),
    ];
    let mut array = BitWriter::new();
    array
        .int_packed(1)
        .int_packed(1)
        .int_packed(2)
        .int_packed(192)
        .extend_bits(&[false; 192])
        .int_packed(0)
        .int_packed(0);
    let body = parameter(0, &array);
    let (mut c, a, mut r) = fixture(m, &body, &members);
    let value = decode(d, &c, &a, &r).unwrap();
    assert_eq!(value.body_bit_offset, 0);
    assert_eq!(value.map_locations().unwrap()[0].to_array(), [0.; 3]);
    assert_eq!(value.array(0).unwrap().leaf_counts(), (1, 0));
    r.bit_count -= 1;
    assert!(decode(d, &c, &a, &r).is_err());
    r.bit_count += 1;
    set_field(&mut c, 2, 1, "WorldLocation", 1);
    assert_eq!(decode(d, &c, &a, &r), Err(Error::Declaration));
    set_field(&mut c, 2, 1, "WorldLocation", members[1].2);
    set_field(&mut c, 3, m.handle, m.name, m.compatible_checksum);
    assert_eq!(decode(d, &c, &a, &r), Err(Error::Declaration));
}

#[test]
fn placed_actor_requires_its_full_registration_and_level() {
    let d = decoder("13.11");
    let m = signature("MyButton_C", "StopSequence", Body::ZeroBits, d);
    let (mut c, a, mut r) = fixture(m, &[], &[]);
    assert!(decode(d, &c, &a, &r).is_ok());
    c.set_net_guid_path(9, "OtherLevel", None).unwrap();
    assert!(decode(d, &c, &a, &r).is_err());
    c.set_net_guid_path(9, m.instance.context, None).unwrap();
    r.group_path = format!("{}_UAID_bad", m.instance.name).into();
    c.set_net_guid_path(5, &r.group_path, Some(NetworkGuid(7)))
        .unwrap();
    assert!(decode(d, &c, &a, &r).is_err());
}

#[test]
fn active_open_is_local_to_one_reader_and_ends_after_close() {
    let d = decoder("13.11");
    let m = signature(
        "ZoomStateMachine",
        "ClientResetStateMachine",
        Body::ZeroBits,
        d,
    );
    let (c, a, r) = fixture(m, &[], &[]);
    let mut reader = d.instances(Scope::Main);
    let mut packet = ReplayRecords {
        schema: PacketSchema(&c),
        actors: std::slice::from_ref(&a),
        ..batch(&[], &[])
    };
    assert!(reader.packet(packet).unwrap().calls.is_empty());
    let close = ActorRecord {
        packet_id: 2,
        event: "close",
        ..a.clone()
    };
    packet.actors = std::slice::from_ref(&close);
    packet.fields = std::slice::from_ref(&r);
    let result = reader.packet(packet).unwrap();
    assert_eq!(result.calls[0].row_index, 0);
    assert_eq!(result.calls[0].value.as_ref().unwrap().method, m);
    let mut fresh = d.instances(Scope::Main);
    assert_eq!(
        fresh.packet(packet).unwrap().calls[0].value,
        Err(Error::Declaration)
    );
    let next = FieldRecord {
        packet_id: 3,
        ..r.clone()
    };
    packet.fields = std::slice::from_ref(&next);
    packet.actors = &[];
    assert_eq!(
        reader.packet(packet).unwrap().calls[0].value,
        Err(Error::Declaration)
    );
    assert_eq!(reader.packet(packet), Err(Error::Order));
}

#[test]
fn preserved_packet_reports_one_original_call_and_rejects_unknown_windows() {
    let d = decoder("13.11");
    let m = signature(
        "ZoomStateMachine",
        "ClientResetStateMachine",
        Body::ZeroBits,
        d,
    );
    let (cache, mut a, r) = fixture(m, &[], &[]);
    a.packet_id = r.packet_id;
    let mut unknown = r.clone();
    unknown.group_path = "Undeclared".into();
    let mut other = r.clone();
    other.field_name = Some("Named".into());
    let fields = [other, r.clone(), unknown];
    let mut reader = d.instances(Scope::Main);
    let packet = ReplayRecords {
        schema: PacketSchema(&cache),
        actors: std::slice::from_ref(&a),
        fields: &fields,
        ..batch(&[], &[])
    };
    let out = reader.preserved_packet(packet).unwrap();
    assert_eq!(out.len(), 2);
    let ok = out[0].value.as_ref().unwrap();
    assert_eq!(
        (out[0].row_index, ok.tail, ok.bit_count),
        (1, false, r.bit_count)
    );
    assert_eq!(
        ok.value,
        PreservedValue::Rpc(decode(d, &cache, &a, &r).unwrap())
    );
    assert_eq!(
        (out[1].row_index, &out[1].value),
        (2, &Err(Error::Declaration))
    );
    assert_eq!(reader.preserved_packet(packet), Err(Error::Order));
}

#[test]
fn primary_effect_keeps_its_header_and_never_counts_the_extracted_child() {
    use crate::wire::{ABILITIES_AND_BUFFS_COMPONENT, GameplayEffectSource};
    use vrf_testkit::gameplay_effects::tail;
    let mut cache = NetGuidCache::new();
    group_sized(
        &mut cache,
        1,
        "/Script/ShooterGame.AresAbilitySystemComponent",
        63,
        [],
    );
    group_sized(
        &mut cache,
        2,
        "/Script/ShooterGame.AresAbilitySystemComponent_ClassNetCache",
        37,
        [(1, "ActiveGameplayEffects", 1607966964)],
    );
    cache
        .set_net_guid_path(6, ABILITIES_AND_BUFFS_COMPONENT, Some(NetworkGuid(4)))
        .unwrap();
    let mut body = BitWriter::new();
    body.bit(true).i32(9).i32(8).i32(1).i32(0).i32(5);
    let (raw, bits) = tail(1, &body).finish();
    let mut primary = field(ABILITIES_AND_BUFFS_COMPONENT, u32::MAX, UNRESOLVED, 0, &raw);
    primary.compatible_checksum = None;
    primary.bit_count = bits;
    let (raw, width) = body.finish();
    let mut child = field(ABILITIES_AND_BUFFS_COMPONENT, 1, "_cnc_h1", 0, &raw);
    child.compatible_checksum = None;
    child.bit_count = width;
    let d = decoder("13.11");
    let fields = [primary.clone(), child];
    let mut reader = d.instances(Scope::Main);
    let out = reader
        .preserved_packet(ReplayRecords {
            schema: PacketSchema(&cache),
            fields: &fields,
            ..batch(&[], &[])
        })
        .unwrap();
    assert_eq!(out.len(), 1);
    let w = out[0].value.as_ref().unwrap();
    assert_eq!((out[0].row_index, w.bit_count, w.tail), (0, bits, false));
    let PreservedValue::GameplayEffects { source, delta } = &w.value else {
        panic!()
    };
    assert_eq!(*source, GameplayEffectSource::AbilitiesAndBuffs);
    assert_eq!(delta.deleted_replication_ids, [5]);
    assert!(
        d.preserved_window(PacketSchema(&cache), &primary, Scope::Checkpoint, None)
            .unwrap()
            .is_err()
    );
    for bad in [
        FieldRecord {
            bit_count: bits - 1,
            ..primary.clone()
        },
        FieldRecord {
            handle: 1,
            ..primary.clone()
        },
        FieldRecord {
            actor_net_guid: 6,
            ..primary.clone()
        },
        FieldRecord {
            compatible_checksum: Some(1607966964),
            ..primary.clone()
        },
    ] {
        assert!(
            d.preserved_window(PacketSchema(&cache), &bad, Scope::Main, None)
                .unwrap()
                .is_err()
        );
    }
    cache
        .set_net_guid_path(8, "AresAbilitySystem", Some(NetworkGuid(4)))
        .unwrap();
    let mut r = primary;
    r.handle = 0;
    r.object_net_guid = Some(8);
    r.group_path = "/Script/ShooterGame.AresAbilitySystemComponent".into();
    r.field_name = Some(crate::wire::UNPARSED_REP_LAYOUT_TAIL_FIELD_NAME.into());
    assert!(
        d.preserved_window(PacketSchema(&cache), &r, Scope::Checkpoint, None)
            .unwrap()
            .unwrap()
            .tail
    );
    set_field(&mut cache, 2, 1, "ActiveGameplayEffects", 1);
    assert_eq!(
        d.preserved_window(PacketSchema(&cache), &r, Scope::Checkpoint, None),
        Some(Err(Error::Declaration))
    );
}

#[test]
fn damage_response_is_a_null_object_distinct_from_an_omitted_parameter() {
    let d = decoder("13.11");
    for (name, crc) in [("Response", 1483554659), ("DamageResponse", 3137896242)] {
        assert_eq!(
            vrf_schema::property_checksum(name, "UDamageResponse*", 0),
            Some(crc)
        );
    }
    for method in d
        .instance_methods("WaitForInitialKillOrAssistState", Scope::Main)
        .filter(|m| m.name == "MulticastKillOrAssist")
    {
        let supplied = method.handles().any(|h| h == 1);
        let mut bits = BitWriter::new();
        bits.bit(false).int_packed(1).int_packed(16).int_packed(256);
        if supplied {
            bits.int_packed(2).int_packed(8).int_packed(0);
        }
        bits.int_packed(0);
        let (c, a, row) = fixture(
            method,
            &bits,
            &[
                (0, "VictimCharacter", 2912315680),
                (1, "Response", 1483554659),
            ],
        );
        let result = decode(d, &c, &a, &row).unwrap();
        assert_eq!(result.damage_response(), supplied.then_some(0));
        assert_eq!(result.scalar(1), supplied.then_some(&Value::NetGuid(0)));
        if supplied {
            let mut other = BitWriter::new();
            other
                .bit(false)
                .int_packed(1)
                .int_packed(16)
                .int_packed(256)
                .int_packed(2)
                .int_packed(8)
                .int_packed(6)
                .int_packed(0);
            let (_, _, altered) = fixture(method, &other, &[]);
            assert!(decode(d, &c, &a, &altered).is_err());
        }
    }
}
