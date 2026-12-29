use super::*;
use crate::gameplay::tests::{batch, group_sized, set_field};
use crate::wire::tests::field;
use vrf_schema::{NetGuidCache, NetworkGuid};
use vrf_testkit::{BitWrite, BitWriter};

fn decoder(v: &str) -> Decoder {
    Decoder::for_branch(&format!("++Ares-Core+release-{v}")).unwrap()
}

fn binding(group: &str, h: u32) -> &'static InstanceBinding {
    decoder("13.11")
        .instance_bindings(group, h, Scope::Main)
        .next()
        .unwrap()
}

fn context(
    b: &InstanceBinding,
    bytes: &[u8],
    bits: u32,
) -> (NetGuidCache, ActorRecord, FieldRecord) {
    let mut cache = NetGuidCache::new();
    let name = b.instance.name;
    let mut row = field(name, b.handle, b.name, b.compatible_checksum, bytes);
    row.field_name = None;
    row.compatible_checksum = None;
    row.bit_count = bits;
    let mut open = ActorRecord {
        packet_id: 1,
        channel_index: row.channel_index,
        actor_net_guid: row.actor_net_guid,
        event: "open",
        class_path: Some(b.instance.context.into()),
        ..ActorRecord::default()
    };
    let mut group = vec![(b.handle, b.name, b.compatible_checksum)];
    match b.instance.source {
        InstanceSource::Actor | InstanceSource::Level | InstanceSource::Placed => {
            row.object_net_guid = None;
            for role in [(3, "216", 4_109_980_037), (12, "215", 1_710_918_439)] {
                if role.0 != b.handle {
                    group.push(role)
                }
            }
            if b.instance.source != InstanceSource::Actor {
                open.actor_net_guid = 5;
                row.actor_net_guid = 5;
                open.class_path = None;
                if b.instance.source == InstanceSource::Placed {
                    row.group_path =
                        format!("{name}_UAID_{}_{}", "F".repeat(18), "0".repeat(10)).into();
                }
                cache
                    .set_net_guid_path(5, &row.group_path, Some(NetworkGuid(7)))
                    .unwrap();
                cache
                    .set_net_guid_path(7, "PersistentLevel", Some(NetworkGuid(9)))
                    .unwrap();
                cache
                    .set_net_guid_path(9, b.instance.context, None)
                    .unwrap();
            }
        }
        InstanceSource::Nested => {
            row.object_net_guid = Some(7);
            cache
                .set_net_guid_path(7, name, Some(NetworkGuid(6)))
                .unwrap();
            cache
                .set_net_guid_path(6, "GroundVolume", Some(NetworkGuid(4)))
                .unwrap();
        }
        InstanceSource::Component | InstanceSource::MapTargeting => {
            let registered = if b.instance.source == InstanceSource::MapTargeting {
                group_sized(&mut cache, 2, name, 5, []);
                "MapTargetingState"
            } else {
                name
            };
            cache
                .set_net_guid_path(6, registered, Some(NetworkGuid(4)))
                .unwrap();
        }
    }
    group_sized(&mut cache, 1, b.support, b.slots, group);
    (cache, open, row)
}

fn read(c: &NetGuidCache, a: &ActorRecord, row: &FieldRecord) -> Result<InstanceProperty, Error> {
    decoder("13.11")
        .instance_property(PacketSchema(c), row, Scope::Main, Some(a))
        .unwrap()
}

#[test]
fn all_candidates_have_a_unique_live_owner_slot_and_nonempty_coverage() {
    let mut total = 0;
    assert_eq!(TYPES_BY_CRC.len(), 53);
    for (name, handles) in BINDINGS.iter() {
        for (h, candidates) in handles {
            for b in candidates {
                assert_eq!((b.instance.name, b.handle), (*name, *h));
                let f = &TYPES_BY_CRC[&b.compatible_checksum];
                assert!(!f.widths.is_empty());
                assert!(b.handle < b.slots);
                assert_eq!(
                    f.child.is_some(),
                    matches!(f.layout, delta::Layout::Array(_))
                );
                if f.child.is_some() {
                    assert!(b.handle + 1 < b.slots);
                    assert_eq!(
                        vrf_schema::property_checksum(
                            b.name,
                            f.cpp.unwrap(),
                            b.compatible_checksum
                        ),
                        f.child
                    );
                }
                let (c, open, row) = context(b, &[0], 1);
                assert!(b.instance.matches(PacketSchema(&c), &row, &open));
                assert_eq!(b.verifies(PacketSchema(&c), f), f.spelling.is_none());
                let mut measured = false;
                for version in 0..29 {
                    let d = Decoder { version };
                    for scope in [Scope::Main, Scope::Checkpoint] {
                        if !b.coverage.contains(d, scope) {
                            continue;
                        }
                        measured = true;
                        let matches =
                            d.instance_bindings(&row.group_path, *h, scope)
                                .filter(|item| {
                                    item.instance.matches(PacketSchema(&c), &row, &open)
                                        && PacketSchema(&c).slot_count(item.support)
                                            == Some(item.slots)
                                });
                        assert!(matches.eq([b]), "{b:?}");
                    }
                }
                assert!(measured);
                total += 1;
            }
        }
    }
    assert_eq!(total, 2230);
}

#[test]
fn same_release_with_two_live_group_sizes_requires_the_exact_slot_count() {
    let d = decoder("12.03");
    for scope in [Scope::Main, Scope::Checkpoint] {
        let mut sizes = Vec::new();
        for b in d.instance_bindings("SoundBarrier_0", 3, scope) {
            let (mut c, open, row) = context(b, &[1], 3);
            let run = |c: &NetGuidCache| {
                d.instance_property(PacketSchema(c), &row, scope, Some(&open))
                    .unwrap()
            };
            let p = run(&c).unwrap();
            assert_eq!(p.binding, b);
            assert_eq!(p.enum_code().unwrap().value, 1);
            sizes.push(p.binding.slots);
            set_field(&mut c, 1, 12, "215", 4);
            assert_eq!(run(&c), Err(Error::Declaration));
        }
        sizes.sort_unstable();
        assert_eq!(sizes, [16, 17]);
    }
}

#[test]
fn door_and_transition_are_separate_codes_with_level_and_placement_evidence() {
    for (h, n, width, code) in [
        (17, "EAresDoorState", 3, 3),
        (18, "EAresDoorTransition", 2, 1),
    ] {
        let b = binding("DescentBox_v5", h);
        let (mut c, a, mut row) = context(b, &[code], width);
        let result = read(&c, &a, &row).unwrap();
        let v = result.enum_code().unwrap();
        assert_eq!((v.signature.cpp_type, v.value), (n, code));
        assert!(result.array().is_none());
        assert!(row.compatible_checksum.is_none());
        row.raw_bits.as_mut().unwrap()[0] = code + 1;
        assert!(read(&c, &a, &row).is_err());
        row.raw_bits.as_mut().unwrap()[0] = code;
        set_field(&mut c, 1, h, b.name, b.compatible_checksum + 1);
        assert_eq!(read(&c, &a, &row), Err(Error::Declaration));
        row.group_path = b.instance.name.into();
        assert_eq!(read(&c, &a, &row), Err(Error::Scope));
    }
}

#[test]
fn anonymous_array_children_are_live_and_omitted_edits_stay_absent() {
    let b = binding("Drawbridge5", 21);
    let (bytes, bits) = BitWriter::new()
        .int_packed(2)
        .int_packed(2)
        .int_packed(23)
        .int_packed(16)
        .int_packed(130)
        .int_packed(0)
        .int_packed(0)
        .finish();
    let (mut c, a, r) = context(b, &bytes, bits);
    assert_eq!(read(&c, &a, &r), Err(Error::Declaration));
    set_field(&mut c, 1, 22, b.name, b.child_checksum.unwrap());
    let property = read(&c, &a, &r).unwrap();
    let delta = property.array().unwrap();
    assert!(property.scalar().is_none());
    assert_eq!((delta.capacity, delta.edits[0].index), (2, 1));
    assert_eq!(
        delta.edits[0].members[0].value,
        MemberValue::Scalar(Value::NetGuid(130))
    );
    set_field(&mut c, 1, 22, b.name, b.child_checksum.unwrap() + 1);
    assert_eq!(read(&c, &a, &r), Err(Error::Declaration));
    for raw in [&[0, 0][..], &[2, 0, 0]] {
        let (c, a, row) = context(b, raw, raw.len() as u32 * 8);
        let value = read(&c, &a, &row).unwrap();
        assert_eq!(value.array().unwrap().resize_only(), raw.len() == 3);
    }
}

#[test]
fn nested_component_and_native_hole_require_the_registered_actor_and_local_group() {
    let b = binding("BoxComponent_0", 14);
    let (c, mut open, mut row) = context(b, &[1], 1);
    assert_eq!(
        read(&c, &open, &row).unwrap().scalar(),
        Some(&Value::Flag(true))
    );
    open.packet_id = row.packet_id;
    let mut reader = decoder("13.11").instances(Scope::Main);
    let mut packet = batch(&[], &[]);
    packet.schema = PacketSchema(&c);
    packet.actors = std::slice::from_ref(&open);
    packet.fields = std::slice::from_ref(&row);
    let updates = reader.packet(packet).unwrap();
    assert!(updates.calls.is_empty());
    assert!(updates.properties[0].value.is_ok());
    row.object_net_guid = Some(6);
    assert_eq!(read(&c, &open, &row), Err(Error::Scope));
    let d = decoder("13.11");
    let b = d
        .instance_bindings(
            "/Script/ShooterGame.MapTargetingStateComponent",
            2,
            Scope::Checkpoint,
        )
        .next()
        .unwrap();
    let (mut c, open, r) = context(b, &[0; 24], 192);
    let run = |c: &NetGuidCache| {
        d.instance_property(PacketSchema(c), &r, Scope::Checkpoint, Some(&open))
            .unwrap()
    };
    assert!(matches!(run(&c).unwrap().scalar(), Some(Value::Vector(_))));
    assert_eq!(read(&c, &open, &r), Err(Error::Scope));
    set_field(&mut c, 2, 2, b.name, b.compatible_checksum);
    assert_eq!(run(&c), Err(Error::Declaration));
}

fn role_packet<'a>(
    cache: &'a NetGuidCache,
    fields: &'a [FieldRecord],
    actors: &'a [ActorRecord],
) -> crate::ReplayRecords<'a> {
    let mut packet = batch(&[], &[]);
    packet.schema = PacketSchema(cache);
    packet.fields = fields;
    packet.actors = actors;
    packet
}

#[test]
fn role_controls_distinguish_scope_pair_projection_code_and_lifetime() {
    use super::super::{
        RoleProof::{Accepted, AmbiguousOpen, Code, Declaration, MissingOpen, Projection, Width},
        RoleSource::Control,
    };
    let b = binding("DescentBox_v5", 3);
    let (mut c, mut open, row) = context(b, &[1], 3);
    open.packet_id = row.packet_id;
    let mut close = open.clone();
    close.event = "dormant";
    let mut reader = decoder("13.11").roles(Scope::Main);
    let mut invalid = row.clone();
    invalid.raw_bits.as_mut().unwrap()[0] = 2;
    let mut wrong_width = row.clone();
    wrong_width.bit_count = 2;
    let mut projected = row.clone();
    projected.value = crate::FieldValue::I64(1);
    let fields = [row.clone(), invalid, wrong_width, projected];
    reader
        .packet(role_packet(&c, &fields, &[open.clone(), close]))
        .unwrap();
    let mut stale = row.clone();
    stale.packet_id += 1;
    reader.packet(role_packet(&c, &[stale], &[])).unwrap();
    let counts = reader.finish();
    for proof in [Accepted, Code, Width, Projection, MissingOpen] {
        assert_eq!(counts.writes[&(Control, proof, 3)], 1);
    }
    let run = |version, actors: &[ActorRecord], c: &NetGuidCache| {
        let mut r = decoder(version).roles(Scope::Checkpoint);
        r.packet(role_packet(c, std::slice::from_ref(&row), actors))
            .unwrap();
        r.finish().writes.keys().next().unwrap().1
    };
    assert_eq!(run("13.11", &[], &c), MissingOpen);
    assert_eq!(
        run("12.02", std::slice::from_ref(&open), &c),
        super::super::RoleProof::Scope
    );
    let mut other = open.clone();
    other.channel_index += 1;
    assert_eq!(
        run("13.11", &[open.clone(), open.clone()], &c),
        AmbiguousOpen
    );
    assert_eq!(run("13.11", &[open.clone(), other], &c), AmbiguousOpen);
    set_field(&mut c, 1, 12, "215", 1_710_918_438);
    assert_eq!(run("13.11", &[open], &c), Declaration);
}

#[test]
fn even_unique_live_wires_do_not_supply_a_mesh_class() {
    use super::super::{RoleProof, RoleSource};
    let b = binding("RespawningPlummetShootable", 16);
    let mut w = BitWriter::new();
    w.int_packed(3);
    for i in 0..3 {
        w.int_packed(i + 1)
            .int_packed(18)
            .int_packed(16)
            .int_packed(129 + i * 2)
            .int_packed(0);
    }
    let (bytes, bits) = w.int_packed(0).finish();
    let (mut c, mut owner, wires) = context(b, &bytes, bits);
    set_field(&mut c, 1, 17, "Wires", 2_457_482_947);
    let register = |c: &mut NetGuidCache, id, name: &str, outer| {
        c.set_net_guid_path(id, name, Some(NetworkGuid(outer)))
            .unwrap();
    };
    register(&mut c, 9, "Plummet_Gameplay", 11);
    c.set_net_guid_path(11, "/Game/Maps/Plummet/Plummet_Gameplay", None)
        .unwrap();
    for id in [129, 131, 133, 135] {
        register(
            &mut c,
            id,
            &format!("StaticMeshActor_UAID_{id:018X}_{id:010}"),
            7,
        );
    }
    let mut mesh = wires.clone();
    mesh.handle = 3;
    mesh.bit_count = 3;
    mesh.raw_bits = Some([1].as_slice().into());
    mesh.actor_net_guid = 129;
    mesh.channel_index = 7;
    mesh.group_path = PacketSchema(&c).guid(129).unwrap().0.into();
    let mut other = mesh.clone();
    other.handle = 12;
    other.raw_bits = Some([3].as_slice().into());
    let mut actor = owner.clone();
    actor.channel_index = 7;
    actor.actor_net_guid = 129;
    owner.packet_id = mesh.packet_id;
    actor.packet_id = mesh.packet_id;
    let mut reader = decoder("13.11").roles(Scope::Main);
    reader
        .packet(role_packet(
            &c,
            &[mesh.clone(), other, wires.clone()],
            &[actor.clone(), owner.clone()],
        ))
        .unwrap();
    let counts = reader.finish();
    assert_eq!(
        (
            counts.wire_windows,
            counts.wire_references,
            counts.wire_links
        ),
        (1, 3, [0, 2, 0])
    );
    for h in [3, 12] {
        assert_eq!(
            counts.writes[&(RoleSource::Plummet, RoleProof::Unbound, h)],
            1
        );
    }
    let mut more = wires.clone();
    more.actor_net_guid = 13;
    more.channel_index = 9;
    more.group_path = format!("RespawningPlummetShootable_UAID_{:018X}_{:010}", 13, 13).into();
    register(&mut c, 13, &more.group_path, 7);
    let mut second = owner.clone();
    second.actor_net_guid = 13;
    second.channel_index = 9;
    let mut reader = decoder("13.11").roles(Scope::Main);
    reader
        .packet(role_packet(
            &c,
            &[wires, more, mesh.clone()],
            &[actor.clone(), owner, second],
        ))
        .unwrap();
    assert_eq!(reader.finish().wire_links, [0, 0, 1]);
    assert!(
        decoder("13.11")
            .instance_property(PacketSchema(&c), &mesh, Scope::Main, Some(&actor))
            .is_none()
    );
    let mut reader = decoder("13.11").roles(Scope::Main);
    register(&mut c, 9, "OtherWorld", 11);
    reader.packet(role_packet(&c, &[mesh], &[actor])).unwrap();
    assert_eq!(
        reader.finish().writes[&(RoleSource::Plummet, RoleProof::Registration, 3)],
        1
    );
}

#[test]
fn exact_rook_placement_does_not_borrow_journal_roles() {
    use super::super::{RoleProof, RoleSource};
    let (mut c, mut open, mut row) = context(binding("DescentBox_v5", 3), &[1], 3);
    row.group_path = "LiveStory_Email_3".into();
    open.packet_id = row.packet_id;
    c.set_net_guid_path(5, "LiveStory_Email_3", Some(NetworkGuid(7)))
        .unwrap();
    c.set_net_guid_path(9, "Rook_LiveStory_Permanent", Some(NetworkGuid(11)))
        .unwrap();
    c.set_net_guid_path(11, "/Game/Maps/Rook/Rook_LiveStory_Permanent", None)
        .unwrap();
    let journal = "/Game/GameObjects/InteractiveObjects/BP_Journal.BP_Journal_C";
    group_sized(
        &mut c,
        2,
        journal,
        19,
        [(3, "216", 4_109_980_037), (12, "215", 1_710_918_439)],
    );
    for (v, reason) in [
        ("11.08", RoleProof::Unbound),
        ("12.02", RoleProof::Unbound),
        ("13.11", RoleProof::Scope),
    ] {
        let mut reader = decoder(v).roles(Scope::Checkpoint);
        reader
            .packet(role_packet(
                &c,
                std::slice::from_ref(&row),
                std::slice::from_ref(&open),
            ))
            .unwrap();
        assert_eq!(reader.finish().writes[&(RoleSource::Rook, reason, 3)], 1);
        assert!(
            decoder(v)
                .instance_property(PacketSchema(&c), &row, Scope::Checkpoint, Some(&open))
                .is_none()
        );
    }
}
