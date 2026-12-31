#![forbid(unsafe_code)]

use super::{
    calls::invoke,
    instances::{opaque, opening},
    support::{Plan, RELEASE, registry, row},
};
use vrf_data::overlay::{SCOPED, resolve};
use vrf_decode::{
    BuildId, DecodedValue as D, OverlayStats, Route,
    Scope::{Checkpoint, Main},
    Value as WireValue, aliases, apply_overlay_resolved, decode_field,
    reflection::{AbilityCommand as Command, AbilityReference, Body, Decoder, Value},
    validate_overlay_resolved,
    wire::tables::Projector,
};
use vrf_records::{FieldRecord, FieldValue as F, PacketSchema};
use vrf_testkit::{
    BitBuf, BitWrite,
    replication::{array, calls, dense, float, guid, layout, uint},
    schema::{Group, Guid, Snapshot},
};

const LEGACY: &str = "Comp_Equippable_Subequippable";
const RIFT: &str = "Usable_FakeRift";

fn point() -> BitBuf {
    let mut b = vec![];
    b.f64(12.5).f64(-4.25).f64(0.);
    b
}

#[test]
fn ability_overlays_consume_exact_windows_on_every_owner() {
    let mut checked = 0;
    for s in SCOPED {
        let (bits, value) = match s.compatible_checksum {
            2591136279 => (uint(1, 2), D::I64(1)),
            2753932650 => (uint(88, 7), D::I64(88)),
            1194457553 => (uint(5, 3), D::I64(5)),
            2250887200 => (uint(1, 3), D::I64(1)),
            4069010149 => (float(1.75), D::F64(1.75)),
            3069725431 => (guid(16384), D::I64(16384)),
            2765052769 => (uint(1111.25_f64.to_bits(), 64), D::F64(1111.25)),
            1845417484 => (point(), D::Str("(12.5,-4.25,0)".into())),
            177696787 => {
                let mut rotation = vec![];
                rotation.f64(0.).f64(0.).f64(-0.5);
                (rotation, D::Str("(0,0,-0.5)".into()))
            }
            _ => continue,
        };
        let (mut raw, width) = bits.finish();
        raw.push(0);
        let read = |n| decode_field(s.field_type, &raw, n);
        assert_eq!(read(width), Ok(value.clone()), "{}", s.group_path);
        assert!(read(width - 1).is_err());
        assert!(read(width + 1).is_err());
        let group = s.group_path;
        let name = Some(s.field_name);
        let plan = resolve(group, name, None, Some(s.compatible_checksum));
        let mut records = OverlayStats::default();
        assert_eq!(
            apply_overlay_resolved(plan, group, name, Some(&raw), width, &mut records),
            Some(value.into())
        );
        assert_eq!((records.decoded_ok, records.not_in_table), (1, 0));
        let mut diagnostic = OverlayStats::default();
        validate_overlay_resolved(
            plan,
            group,
            name,
            vrf_base::Cursor::new(&raw),
            width,
            &mut diagnostic,
        );
        assert_eq!((diagnostic.decoded_ok, diagnostic.not_in_table), (0, 1));
        checked += 1;
    }
    assert_eq!(checked, 13);
}

#[test]
fn halo_projection_has_to_match_the_call_and_the_argument() {
    let plan = Plan::new(Route::HaloAction);
    let bits = uint(88, 7);
    let payload = layout(&[(0, bits.clone())]);
    let mut arg = plan.arg(0, &bits);
    let read = |r| invoke(&plan, &[r], &payload, None);
    for value in [F::None, F::I64(88)] {
        arg.value = value;
        assert_eq!(read(arg.clone()), Ok(WireValue::HaloAction(Some(88))));
    }
    for value in [F::I64(7), F::I64(-1), F::Bool(true)] {
        arg.value = value;
        assert!(read(arg.clone()).is_err());
    }
    arg.value = F::I64(88);
    arg.raw_bits = Some(vec![88 | 128].into());
    assert!(read(arg).is_err());
    let omitted = layout(&[]);
    let mut marker = plan.field(&omitted);
    marker.compatible_checksum = None;
    marker.value = F::I64(0);
    assert!(invoke(&plan, &[marker], &omitted, None).is_err());
}

#[test]
fn declared_subequippable_checks_both_the_packed_reference_and_its_projection() {
    let group = "/Script/ShooterGame.AbilitySubequippableComponent";
    let record = registry(Snapshot {
        groups: vec![Group::new(1, group, 4).field(2, "Subequippable", 3069725431)],
        guids: vec![Guid::new(68, 66, "AbilitySubequippable")],
    });
    let schema = record.packet_schema();
    let alias = aliases::Decoder::for_branch(RELEASE).unwrap();
    let decoder = Decoder::for_branch(RELEASE).unwrap();
    for id in [0, 256, 16384] {
        let mut r = row(group, 2, "Subequippable", 3069725431, &guid(id));
        r.object_net_guid = Some(68);
        for value in [F::None, F::I64(id.into())] {
            r.value = value;
            assert_eq!(alias.subequippable(schema, &r), Some(Ok(id)));
            assert_eq!(
                decoder
                    .scalar(schema, &r, Main)
                    .unwrap()
                    .unwrap()
                    .ability_reference(),
                Some(AbilityReference::Subequippable(id))
            );
        }
        r.value = F::I64(8);
        assert_eq!(
            alias.subequippable(schema, &r),
            Some(Err(aliases::Error::Value))
        );
        assert!(decoder.scalar(schema, &r, Main).unwrap().is_err());
    }
}

#[test]
fn unnamed_ability_writes_require_the_live_owner_and_compatible_support() {
    let d = Decoder::from(BuildId::for_version("13.02").unwrap());
    for (name, h, expected) in [(LEGACY, 2, 2), (RIFT, 1, 1)] {
        let bindings: Vec<_> = d.instance_bindings(name, h, Main).collect();
        assert_eq!(bindings.len(), expected);
        for b in bindings {
            let group = b.group;
            let snapshot = |slots, crc| Snapshot {
                groups: vec![Group::new(1, group.support, slots).field(h, b.value.name, crc)],
                guids: vec![Guid::new(68, 66, name), Guid::new(512, 66, "Other")],
            };
            let crc = b.value.compatible_checksum;
            let tables = registry(snapshot(group.slots, crc));
            let schema = tables.packet_schema();
            let mut r = opaque(name, h, &if name == RIFT { vec![true] } else { guid(256) });
            r.object_net_guid = Some(68);
            let actor = opening(&r, Some(group.instance.context));
            let read = |s: PacketSchema<'_>, field: &FieldRecord, scope| {
                d.instance_property(s, field, scope, Some(&actor)).unwrap()
            };
            let result = read(schema, &r, Main).unwrap();
            assert_eq!(result.binding, b);
            assert_eq!(
                result.scalar(),
                Some(&if name == RIFT {
                    Value::Flag(true)
                } else {
                    Value::NetGuid(256)
                })
            );
            assert!(read(schema, &r, Checkpoint).is_err());
            assert!(
                read(
                    registry(snapshot(group.slots + 1, crc)).packet_schema(),
                    &r,
                    Main
                )
                .is_err()
            );
            assert!(
                read(
                    registry(snapshot(group.slots, crc ^ 1)).packet_schema(),
                    &r,
                    Main
                )
                .is_err()
            );
            let other = opening(&r, Some("Other"));
            assert!(
                d.instance_property(schema, &r, Main, Some(&other))
                    .unwrap()
                    .is_err()
            );
            r.value = F::I64(256);
            assert!(read(schema, &r, Main).is_err());
            if name == LEGACY {
                for (id, valid) in [
                    (0, true),
                    (14, false),
                    (257, false),
                    (512, false),
                    (16384, true),
                ] {
                    let mut alt = opaque(name, h, &guid(id));
                    alt.object_net_guid = Some(68);
                    assert_eq!(read(schema, &alt, Main).is_ok(), valid);
                    assert_eq!(read(schema, &alt, Checkpoint).is_ok(), id == 0);
                }
            } else {
                let mut inactive = opaque(name, h, &vec![false]);
                inactive.object_net_guid = Some(68);
                assert!(read(schema, &inactive, Main).is_err());
                inactive.handle = 2;
                assert!(
                    d.instance_property(schema, &inactive, Main, Some(&actor))
                        .is_none()
                );
            }
        }
    }
}

#[test]
fn rift_table_projection_requires_a_live_binding_and_a_vacant_true_marker() {
    let build = BuildId::for_version("13.02").unwrap();
    let binding = Decoder::from(build)
        .instance_bindings(RIFT, 1, Main)
        .next()
        .unwrap();
    let tables = registry(Snapshot {
        groups: vec![Group::new(1, binding.group.support, 9).field(1, "bIsActive", 2967469237)],
        guids: vec![Guid::new(68, 66, RIFT)],
    });
    let mut field = opaque(RIFT, 1, &vec![true]);
    field.object_net_guid = Some(68);
    let live = opening(&field, Some(binding.group.instance.context));
    let other = opening(&field, Some("Other"));
    for (scope, actors) in [
        (Main, &[][..]),
        (Main, std::slice::from_ref(&other)),
        (Checkpoint, std::slice::from_ref(&live)),
    ] {
        let mut rows = [field.clone()];
        Projector::new(build, scope).packet(&tables, actors, &mut rows);
        assert_eq!(rows[0], field);
    }
    let mut rows = vec![field; 5];
    rows[1].raw_bits.as_mut().unwrap()[0] = 0;
    rows[2].raw_bits.as_mut().unwrap()[0] |= 0x80;
    rows[3].handle += 1;
    rows[4].value = F::I64(7);
    let mut expected = rows.clone();
    expected[0].value = F::Bool(true);
    Projector::new(build, Main).packet(&tables, &[live], &mut rows);
    assert_eq!(rows, expected);
}

fn wrapped(
    d: Decoder,
    instance: &str,
    method: &str,
    payload: BitBuf,
    width: u32,
) -> vrf_decode::reflection::InstanceCall {
    let catalog = d.catalog(Main);
    let body = match payload.len() {
        0 => Body::ZeroBits,
        9 => Body::Omitted,
        _ => Body::Parameters,
    };
    let m = catalog
        .instance_methods(instance)
        .find(|m| m.name == method && m.body == body)
        .unwrap();
    let mut groups =
        vec![Group::new(1, m.receiver, m.slots).field(m.handle, m.name, m.compatible_checksum)];
    if let Some(p) = m.parameters {
        let first = catalog.instance_parameter(p, None, 0).unwrap();
        let mut group =
            Group::new(2, p.path, p.slots).field(0, first.name, first.compatible_checksum);
        if let Some(child) = catalog.instance_parameter(p, Some(0), 1) {
            group = group.field(1, child.name, child.compatible_checksum);
        }
        groups.push(group);
    }
    if let Some(support) = m.support() {
        let mut group = Group::new(3, support.group.path, support.group.slots);
        for &(h, name, crc) in support.fields {
            group = group.field(h, name, crc);
        }
        groups.push(group);
    }
    let tables = registry(Snapshot {
        groups,
        guids: vec![Guid::new(68, 66, instance)],
    });
    let frame = calls(m.slots, &[(m.handle, payload)]);
    assert_eq!(frame.len() as u32, width);
    let mut field = opaque(instance, u32::MAX, &frame);
    field.object_net_guid = Some(68);
    let actor = opening(&field, Some(m.instance.context));
    let read = |row: &FieldRecord| {
        d.instance_call(tables.packet_schema(), row, Main, Some(&actor))
            .unwrap()
    };
    let call = read(&field).unwrap();
    assert_eq!(call.method, m);
    assert_eq!(call.body_bit_count + call.body_bit_offset, width);
    for mut altered in [frame[..frame.len() - 1].to_vec(), frame.clone()] {
        if altered.len() == frame.len() {
            altered.push(false);
        }
        let mut invalid = opaque(instance, u32::MAX, &altered);
        invalid.object_net_guid = Some(68);
        assert!(read(&invalid).is_err());
    }
    if width % 8 != 0 {
        let mut bytes = field.raw_bits.as_deref().unwrap().to_vec();
        *bytes.last_mut().unwrap() |= 128;
        field.raw_bits = Some(bytes.into());
        assert!(read(&field).is_err());
    }
    call
}

#[test]
fn instance_commands_preserve_empty_bodies_and_duration_omissions() {
    let d = Decoder::for_branch(RELEASE).unwrap();
    let arg = |bits| layout(&[(0, bits)]);
    for (instance, name, payload, width, expected) in [
        (
            "ActiveTimer",
            "MulticastSetNetExpireTime",
            arg(float(22.5)),
            67,
            Command::SetNetExpireTime(22.5),
        ),
        (
            "ActiveTimer",
            "MulticastSetTimerDuration",
            arg(float(1.75)),
            66,
            Command::SetTimerDuration(Some(1.75)),
        ),
        (
            "ExpandTimer",
            "MulticastSetTimerDuration",
            layout(&[]),
            18,
            Command::SetTimerDuration(None),
        ),
        (
            "EndTelegraph",
            "MulticastStopTimer",
            vec![],
            10,
            Command::StopTimer,
        ),
        (
            "EquipStateMachine",
            "ClientResetStateMachine",
            vec![],
            9,
            Command::ResetStateMachine,
        ),
        (
            "TrapComp",
            "MulticastTransitionToState",
            arg(uint(4, 3)),
            37,
            Command::TransitionToState(4),
        ),
    ] {
        assert_eq!(
            wrapped(d, instance, name, payload, width).ability_command(),
            Some(expected)
        );
    }
}

#[test]
fn single_and_array_clicks_consume_the_complete_instance_envelope() {
    let current = Decoder::for_branch(RELEASE).unwrap();
    let early = Decoder::from(BuildId::for_version("11.06").unwrap());
    let location = [12.5, -4.25, 0.].into();
    for instance in ["MapTargetingState", "ChooseTeleportSpot_StateComponent"] {
        let single = wrapped(
            current,
            instance,
            "MulticastRespondToValidSingleMapClick",
            layout(&[(0, point())]),
            244,
        );
        assert_eq!(single.map_locations(), Some(vec![location]));
        // Six receiver slots encode handle 2 in two bits. With twelve
        // slots, handle 3 needs four bits even for the same array.
        for (d, width) in [(early, 299), (current, 301)] {
            let points = dense(&[vec![(1, point())]]);
            let multi = wrapped(
                d,
                instance,
                "MulticastRespondToValidMapClick",
                layout(&[(0, points)]),
                width,
            );
            assert_eq!(multi.map_locations(), Some(vec![location]));
        }
    }
    for (d, width) in [(early, 531), (current, 533)] {
        let points = dense(&[vec![(1, point())], vec![(1, point())]]);
        let multi = wrapped(
            d,
            "MapTargetingState",
            "MulticastRespondToValidMapClick",
            layout(&[(0, points)]),
            width,
        );
        assert_eq!(multi.map_locations(), Some(vec![location; 2]));
    }
}

#[test]
fn path_points_and_object_arrays_keep_the_edits_and_the_raw_parent() {
    let d = Decoder::from(BuildId::for_version("13.04").unwrap());
    for (owner, name, h, slots, parent, child) in [
        (
            "/Script/ShooterGame.ActorListTransitionContext",
            "Actors",
            1,
            5,
            898531397,
            4246115841,
        ),
        (
            "/Script/ShooterGame.AresAbilitySystemComponent",
            "SpawnedAttributes",
            54,
            63,
            3532347751,
            3229084341,
        ),
    ] {
        let group = Group::new(1, owner, slots)
            .field(h, name, parent)
            .field(h + 1, name, child);
        let registry = registry(Snapshot {
            groups: vec![group],
            ..Snapshot::default()
        });
        let mut r = row(
            owner,
            h,
            name,
            parent,
            &dense(&[vec![(h + 1, guid(244))], vec![(h + 1, guid(20000))]]),
        );
        r.object_net_guid = Some(68);
        for scope in [Main, Checkpoint] {
            let a = d
                .array(registry.packet_schema(), &r, scope)
                .unwrap()
                .unwrap();
            assert_eq!(
                a.references()
                    .map(|(index, member, id)| (index, member.handle, id))
                    .collect::<Vec<_>>(),
                [(0, h + 1, 244), (1, h + 1, 20000)]
            );
            assert!(a.points().is_none());
        }
        assert!(r.value.is_none());
    }
    let owner = "/Game/Characters/Cashew/S0/Ability_E/AIPawn_Cashew_E_SeekingTargetMissile.AIPawn_Cashew_E_SeekingTargetMissile_C";
    let group = Group::new(1, owner, 68)
        .field(62, "CurrentPathPoints", 1988749543)
        .field(63, "CurrentPathPoints", 2806934028);
    let tables = registry(Snapshot {
        groups: vec![group],
        ..Snapshot::default()
    });
    let input = |member| {
        row(
            owner,
            62,
            "CurrentPathPoints",
            1988749543,
            &array(5, &[(4, vec![(member, point())])]),
        )
    };
    let read = |h| d.array(tables.packet_schema(), &input(h), Main).unwrap();
    let update = read(63).unwrap();
    let points = update.points().unwrap().collect::<Vec<_>>();
    assert_eq!(points.len(), 1);
    assert_eq!(points[0].index, 4);
    assert_eq!(points[0].coordinates.unwrap().to_array(), [12.5, -4.25, 0.]);
    assert!(read(62).is_err());
}
