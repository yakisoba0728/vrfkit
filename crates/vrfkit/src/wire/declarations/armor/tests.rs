use super::*;
use crate::{
    FieldValue,
    wire::{
        Capture, Routes,
        tests::{declare, field},
    },
};
use vrf_schema::{NetworkGuid, property_checksum};
use vrf_testkit::{BitWrite, BitWriter};

fn cache() -> NetGuidCache {
    fixture(0, STATE)
}

fn fixture(first: u32, params: &[Signature]) -> NetGuidCache {
    let mut cache = NetGuidCache::new();
    declare(
        &mut cache,
        1,
        GROUP,
        0,
        &SPECS.iter().map(|s| s.signature).collect::<Vec<_>>(),
    );
    declare(&mut cache, 2, SET, 0, OWNER);
    declare(&mut cache, 3, LIFE, first, params);
    cache
        .set_net_guid_path(6, "AttachedDamageSection", Some(NetworkGuid(4)))
        .unwrap();
    cache
}

fn append(
    capture: &mut Capture,
    cache: &NetGuidCache,
    fields: &mut Vec<FieldRecord>,
    slot: u32,
    params: &[(u32, u32, u64)],
) {
    let mut w = BitWriter::new();
    let first = fields.len();
    let name = SPECS[slot as usize].signature.0;
    let group = match slot {
        1 => Some(SET),
        2 => Some(LIFE),
        _ => None,
    };
    if slot == 0 {
        let mut marker = field(GROUP, slot, name, 0, &[]);
        marker.raw_bits = None;
        marker.compatible_checksum = None;
        fields.push(marker);
    } else {
        w.bit(false);
        for &(handle, width, word) in params {
            let (key, crc) = if slot == 1 { OWNER } else { STATE }[handle as usize];
            let (bytes, bits) = BitWriter::new().bits(word, width).finish();
            let mut row = field(GROUP, slot, &format!("{name}.{key}"), crc, &bytes);
            row.bit_count = bits;
            row.value = match (slot, handle) {
                (1, 0) => FieldValue::I64(240),
                (2, 0) => FieldValue::F64(f32::from_bits(word as u32).into()),
                _ => FieldValue::Bool(word != 0),
            };
            fields.push(row);
            w.int_packed(handle + 1).int_packed(bits).bits(word, width);
        }
        w.int_packed(0);
    }
    let (raw, n) = w.finish();
    let body = BitReader::with_bit_len(&raw, n.into()).unwrap();
    let call = capture
        .capture_call(GROUP, slot, Some(name), &body)
        .unwrap();
    capture.call(cache, fields, first, group, call);
}

const BRANCH: &str = "++Ares-Core+release-13.11";

#[test]
fn successions_preserve_omissions_and_physical_bit_counts() {
    let cache = cache();
    let mut capture = Capture::new(BRANCH, Routes::ALL);
    let mut fields = Vec::new();
    let life = (0, 32, u64::from(10_f32.to_bits()));
    let alive = (1, 1, 1);
    append(&mut capture, &cache, &mut fields, 2, &[life, alive]);
    append(&mut capture, &cache, &mut fields, 2, &[alive]);
    append(&mut capture, &cache, &mut fields, 0, &[]);
    for (i, life) in [Some(10.), None].into_iter().enumerate() {
        assert_eq!(
            capture.rows[i].value,
            Ok(Value::Armor(ArmorUpdate::SetLife { life, alive: true }))
        );
    }
    assert_eq!(capture.rows[0].fields, 0..2);
    assert_eq!(capture.rows[1].fields, 2..3);
    assert_eq!(capture.rows[2].fields, 3..4);
    assert_eq!(
        capture.rows[2].value,
        Ok(Value::Armor(ArmorUpdate::ClearOwner))
    );
    let count = capture.counts.get(Route::ArmorSetLife);
    assert_eq!(
        (count.decoded, count.consumed_bits, count.leaves),
        (2, 34, 3)
    );
    assert_eq!(capture.counts.get(Route::ArmorClearOwner).leaves, 0);
    for params in [
        &[life][..],
        &[(1, 1, 0)],
        &[life, alive, alive],
        &[alive, life],
        &[(0, 32, 0), alive],
    ] {
        append(&mut capture, &cache, &mut fields, 2, params);
        assert!(capture.rows.last().unwrap().value.is_err());
    }
}

#[test]
fn owner_needs_a_registered_handler_and_no_native_function_table() {
    let mut cache = cache();
    let mut capture = Capture::new(BRANCH, Routes::ALL);
    let mut fields = Vec::new();
    let (guid, n) = BitWriter::new().int_packed(240).finish();
    let params = [(
        0,
        n,
        u64::from(u16::from_le_bytes(guid.try_into().unwrap())),
    )];
    append(&mut capture, &cache, &mut fields, 1, &params);
    assert_eq!(capture.rows[0].value, Err(Error::Declaration));
    cache
        .set_net_guid_path(240, "DamageHandlerComponent", Some(NetworkGuid(242)))
        .unwrap();
    append(&mut capture, &cache, &mut fields, 1, &params);
    assert_eq!(
        capture.rows[1].value,
        Ok(Value::Armor(ArmorUpdate::SetOwner {
            damage_handler_net_guid: 240,
            actor_net_guid: 242,
        }))
    );
    declare(
        &mut cache,
        4,
        "/Script/ShooterGame.AttachedDamageSectionComponent_ClassNetCache",
        1,
        &[("Other", 1)],
    );
    append(&mut capture, &cache, &mut fields, 1, &params);
    assert_eq!(capture.rows[1].value, capture.rows[2].value);
    for ((name, crc), cpp) in [
        (OWNER[0], "UDamageableComponent*"),
        (STATE[0], "float"),
        (STATE[1], "bool"),
    ] {
        assert_eq!(property_checksum(name, cpp, 0), Some(crc));
    }
}

#[test]
fn omitted_life_may_be_undeclared_but_never_contradicted() {
    let mut capture = Capture::new(BRANCH, Routes::ALL);
    let mut fields = Vec::new();
    let cache = fixture(1, &STATE[1..]);
    append(&mut capture, &cache, &mut fields, 2, &[(1, 1, 1)]);
    assert_eq!(
        capture.rows[0].value,
        Ok(Value::Armor(ArmorUpdate::SetLife {
            life: None,
            alive: true
        }))
    );
    append(
        &mut capture,
        &cache,
        &mut fields,
        2,
        &[(0, 32, u64::from(1f32.to_bits())), (1, 1, 1)],
    );
    assert_eq!(capture.rows[1].value, Err(Error::Declaration));
    let conflict = fixture(0, &[("Other", STATE[0].1), STATE[1]]);
    append(&mut capture, &conflict, &mut fields, 2, &[(1, 1, 1)]);
    assert_eq!(capture.rows[2].value, Err(Error::Declaration));
}
