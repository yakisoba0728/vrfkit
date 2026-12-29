use super::*;
use crate::wire::enums;

fn scalar(crc: u32, scope: Scope) -> &'static Binding {
    decoder("13.11").scalar_bindings(crc, scope).next().unwrap()
}

pub(in crate::wire::reflection) fn payload(kind: Kind) -> (Vec<u8>, u32) {
    let mut w = BitWriter::new();
    match kind {
        Kind::Flag => {
            w.bit(false);
        }
        Kind::Code(n) => {
            w.bits(1, n.into());
        }
        Kind::I32 | Kind::U32 | Kind::F32 => {
            w.u32(1);
        }
        Kind::I64 | Kind::U64 | Kind::F64 => {
            w.bits(1, 64);
        }
        Kind::NetGuid | Kind::Packed => {
            w.int_packed(0);
        }
        Kind::Name => {
            w.bit(true).int_packed(11);
        }
        Kind::AttributePath => {
            w.i32(1).bit(false).fstring("Test").i32(0).int_packed(3);
        }
        Kind::String => {
            w.fstring("test");
        }
        Kind::TaggedString => {
            w.bit(true).fstring("test");
        }
        Kind::Subject => {
            w.bytes(&[0; 41]);
        }
        Kind::Text => {
            w.u32(0).u8(255).u32(0);
        }
        Kind::Vector | Kind::Triple => {
            w.bytes(&[0; 24]);
        }
        Kind::Quantized(_) => {
            w.bits(1, 7).bits(0, 3);
        }
        Kind::Normal => {
            w.bits(0, 48);
        }
        Kind::Rotation => {
            w.bits(0, 3);
        }
        _ => panic!("unverified kind {kind:?}"),
    };
    w.finish()
}

#[test]
fn every_scalar_binding_checks_the_live_slot_and_wire_layout() {
    let mut checksums = BTreeSet::new();
    let mut count = 0;
    for [
        crc,
        name,
        encoding,
        receiver,
        _,
        h,
        slots,
        _,
        _,
        ph,
        plen,
        mask,
    ] in table::rows(properties::PROPERTIES)
    {
        let crc = table::number(crc);
        checksums.insert(crc);
        count += 1;
        let i = mask.bytes().position(|x| x != b'-').unwrap();
        let scope = if mask.as_bytes()[i] == b'C' {
            Scope::Checkpoint
        } else {
            Scope::Main
        };
        let d = decoder(table::VERSIONS[i]);
        let binding = d
            .scalar_bindings(crc, scope)
            .find(|b| {
                b.name == name
                    && b.receiver == receiver
                    && b.handle == table::number(h)
                    && b.slots == table::number(slots)
                    && b.argument.is_none_or(|arg| {
                        arg.handle == table::number(ph) && arg.slots == table::number(plen)
                    })
            })
            .unwrap();
        let kind = table::kind(encoding);
        assert_eq!(binding.kind(), Some(kind));
        let (raw, bits) = payload(kind);
        let members: &[(u32, &str, u32)] = match crc {
            2280432031 => &[(1, "Counter", 3423010364)],
            3401222917 => &[(1, "Counter", 1827127373)],
            _ => &[],
        };
        let (cache, mut row) = source(binding, &raw, members);
        row.bit_count = bits;
        let result = d.scalar(PacketSchema(&cache), &row, scope).unwrap();
        if name.ends_with('*') || kind == Kind::Subject {
            // The table never stores an actual generated name or subject.
            assert!(result.is_err());
        } else {
            assert_eq!(result.unwrap().binding, binding);
        }
        row.actor_net_guid = 0;
        assert!(
            d.scalar(PacketSchema(&cache), &row, scope)
                .unwrap()
                .is_err()
        );
    }
    assert_eq!((checksums.len(), count), (381, 1913));
}

fn projection(build: &str, b: &Binding, raw: &[u8]) -> ScalarUpdate {
    let (cache, row) = source(b, raw, &[]);
    decoder(build)
        .scalar(PacketSchema(&cache), &row, Scope::Main)
        .unwrap()
        .unwrap()
}

#[test]
fn fixed_feature_slot_and_team_counters_keep_their_indices_and_types() {
    for &build in &table::VERSIONS {
        let b = decoder(build)
            .scalar_bindings(413142538, Scope::Main)
            .next()
            .unwrap();
        let row = projection(build, b, &(-2.5f32).to_le_bytes());
        assert_eq!(b.handle, 38);
        assert_eq!(row.feature_float(), Some((30, -2.5)));
        assert!(row.team_score().is_none());
    }
    for (crc, kind) in [
        (1645329855, TeamScoreWrite::Wins(-1)),
        (438473869, TeamScoreWrite::Points(-1)),
    ] {
        let b = scalar(crc, Scope::Main);
        assert_eq!(
            vrf_schema::property_checksum(b.name, "int32", 3706871991),
            Some(crc)
        );
        let update = projection("13.11", b, &(-1i32).to_le_bytes());
        assert_eq!(update.team_score(), Some(kind));
        assert!(update.loss_streak().is_none());
    }
    for (crc, bytes, expected) in [
        (1863385026, &[0u8; 4][..], LossStreakWrite::Count(0)),
        (22256526, &[0u8][..], LossStreakWrite::Team(0)),
    ] {
        let b = scalar(crc, Scope::Main);
        let update = projection("13.11", b, bytes);
        assert_eq!(update.loss_streak(), Some(expected));
        assert!(update.ability_reference().is_none());
    }
}

#[test]
fn one_projectile_checksum_has_two_receiver_specific_views() {
    let mut refs = Vec::new();
    for b in decoder("13.11").scalar_bindings(1148466504, Scope::Main) {
        refs.push(projection("13.11", b, &[0]).ability_reference().unwrap());
    }
    assert_eq!(
        refs,
        [
            AbilityReference::RedirectPullProjectile(0),
            AbilityReference::RedirectFlashProjectile(0)
        ]
    );
    let link = projection("13.11", scalar(3530381729, Scope::Main), &[12]);
    assert_eq!(
        link.ability_reference(),
        Some(AbilityReference::PulledEquippable(6))
    );
}

#[test]
fn color_blocks_keep_repeated_channel_names_and_both_orders_distinct() {
    let mut channels = BTreeSet::new();
    for [crc, name, kind, _, _, _, _, _, _, _, _, mask] in table::rows(properties::PROPERTIES) {
        if !matches!(name, "A" | "B" | "G" | "R") {
            continue;
        }
        let crc = table::number(crc);
        if !channels.insert(crc) {
            continue;
        }
        let i = mask.bytes().position(|x| x != b'-').unwrap();
        let scope = if mask.as_bytes()[i] == b'C' {
            Scope::Checkpoint
        } else {
            Scope::Main
        };
        let d = decoder(table::VERSIONS[i]);
        let b = d.scalar_bindings(crc, scope).next().unwrap();
        let (raw, _) = payload(table::kind(kind));
        let (cache, row) = source(b, &raw, &[]);
        let update = d
            .scalar(PacketSchema(&cache), &row, scope)
            .unwrap()
            .unwrap();
        let v = update.color_channel().unwrap();
        let order = if kind == "code8" {
            assert_eq!(v.value, ChannelValue::Byte(1));
            "BGRA"
        } else {
            assert_eq!(v.value, ChannelValue::Float(f32::from_bits(1)));
            assert_eq!(
                vrf_schema::property_checksum(name, "float", 2205387389),
                Some(crc)
            );
            "RGBA"
        };
        assert_eq!(v.first_handle + order.find(name).unwrap() as u32, b.handle);
    }
    assert_eq!(channels.len(), 32);
    let b = scalar(237478091, Scope::Main);
    let a = projection("13.11", b, &[0]).color_channel().unwrap();
    assert_eq!(
        (a.first_handle, a.channel, a.value),
        (43, Channel::Alpha, ChannelValue::Byte(0))
    );
    let (cache, mut row) = source(b, &[0], &[]);
    row.handle = 42;
    assert!(
        decoder("13.11")
            .scalar(PacketSchema(&cache), &row, Scope::Main)
            .unwrap()
            .is_err()
    );
}

#[test]
fn mission_and_objective_have_distinct_owner_slots_and_counter_seeds() {
    let statuses = enums::Decoder::for_branch("++Ares-Core+release-13.11").unwrap();
    let d = decoder("13.11");
    for scope in [Scope::Main, Scope::Checkpoint] {
        for (crc, counter, cpp, handle) in [
            (2280432031, 3423010364, "EMissionStatus", 15),
            (3401222917, 1827127373, "EObjectiveStatus", 3),
        ] {
            let b = scalar(crc, scope);
            assert_eq!(b.handle, handle);
            let spec = enums::signature(crc).unwrap();
            assert_eq!(spec.cpp_type, cpp);
            assert_eq!(
                vrf_schema::property_checksum("Counter", "uint32", spec.parent),
                Some(counter)
            );
            let (cache, row) = source(b, &[2], &[(1, "Counter", counter)]);
            let update = statuses
                .decode(PacketSchema(&cache), &row, scope)
                .unwrap()
                .unwrap();
            assert_eq!(update.codes().next().unwrap().value, 2);
            assert_eq!(
                d.scalar(PacketSchema(&cache), &row, scope)
                    .unwrap()
                    .unwrap()
                    .value,
                Value::Code(2)
            );
            for invalid in [
                &[][..],
                &[(1, "Other", counter)],
                &[(1, "Counter", counter ^ 1)],
            ] {
                let (cache, row) = source(b, &[2], invalid);
                assert!(
                    statuses
                        .decode(PacketSchema(&cache), &row, scope)
                        .unwrap()
                        .is_err()
                );
                assert!(
                    d.scalar(PacketSchema(&cache), &row, scope)
                        .unwrap()
                        .is_err()
                );
            }
        }
    }
}

#[test]
fn typed_shadows_and_nonfinite_values_are_not_a_fallback() {
    let s = Scope::Checkpoint;
    let b = scalar(2364527316, s);
    let d = decoder("13.11");
    let (cache, mut row) = source(b, &(-0_f64).to_le_bytes(), &[]);
    let schema = PacketSchema(&cache);
    row.value = FieldValue::F64(-0.);
    assert_eq!(
        d.scalar(schema, &row, s).unwrap().unwrap().value,
        Value::F64(-0.)
    );
    for p in [
        FieldValue::I64(0),
        FieldValue::F64(0.),
        FieldValue::F64(f64::INFINITY),
    ] {
        row.value = p;
        assert_eq!(d.scalar(schema, &row, s), Some(Err(Error::Projection)));
    }
    row.raw_bits = None;
    assert_eq!(d.scalar(schema, &row, s), Some(Err(Error::Projection)));
    let (_, bad) = source(b, &f64::NAN.to_le_bytes(), &[]);
    assert!(d.scalar(schema, &bad, s).unwrap().is_err());
}

#[test]
fn rpc_scalars_require_the_declaring_argument_and_receiving_function() {
    let s = Scope::Main;
    let b = scalar(1558103964, s);
    let arg = b.argument.unwrap();
    let d = decoder("13.11");
    let (mut cache, row) = source(b, &[0; 24], &[]);
    let verify = |cache: &NetGuidCache| d.scalar(PacketSchema(cache), &row, s).unwrap();
    assert!(matches!(verify(&cache).unwrap().value, Value::Vector(_)));
    assert_eq!(
        d.scalar(PacketSchema(&cache), &row, Scope::Checkpoint),
        Some(Err(Error::Scope))
    );
    assert!(
        decoder("11.06")
            .scalar(PacketSchema(&cache), &row, s)
            .unwrap()
            .is_err()
    );
    set_field(
        &mut cache,
        1,
        b.handle,
        "MulticastAddTunnelPoint",
        arg.function_checksum ^ 1,
    );
    assert!(verify(&cache).is_err());
    set_field(
        &mut cache,
        1,
        b.handle,
        "MulticastAddTunnelPoint",
        arg.function_checksum,
    );
    set_field(
        &mut cache,
        2,
        arg.handle,
        "Translation",
        b.compatible_checksum ^ 1,
    );
    assert!(verify(&cache).is_err());
}
