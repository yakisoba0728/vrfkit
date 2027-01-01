#![forbid(unsafe_code)]

//! Item hits with a numbered inline bone. The ordinary melee reader accepts
//! only an unnumbered bone. Keep both parts of the FName on this route.

use crate::{replicated, wire::calls::melee_owner};
use vrf_base::{Cursor, json::verbatim};
use vrf_records::{FieldRecord, FieldValue, PacketSchema};

fn point(r: &mut Cursor<'_>) -> Option<[i32; 3]> {
    let header = r.clone().read_bits(7).ok()?;
    if !(73..=81).contains(&header) {
        return None;
    }
    let v = r.read_packed_vector(1).ok()?.map(|n| n as i32);
    let limit = 1_i32 << (header - 66);
    v.iter().any(|n| !(-limit..limit).contains(n)).then_some(v)
}

fn normal(r: &mut Cursor<'_>) -> Option<[i16; 3]> {
    let mut v = [0; 3];
    let mut min = 0;
    let mut max = 0;
    for axis in &mut v {
        *axis = (r.read_u16().ok()? ^ 0x8000) as i16;
        let twice = i64::from(*axis).abs() * 2;
        min += (twice - 1).max(0).pow(2);
        max += (twice + 1).pow(2);
    }
    (min..=max).contains(&65534_i64.pow(2)).then_some(v)
}

pub(super) fn read(schema: PacketSchema<'_>, row: &FieldRecord) -> Option<FieldValue> {
    if !melee_owner(schema, row) {
        return None;
    }
    let mut r = replicated::window(row.raw_bits.as_deref()?, row.bit_count).ok()?;
    // Blocking, distinct impact point, shared normal, item present,
    // absent face index and penetration depth.
    let flags = r.read_u8().ok()?;
    let fraction = f64::from(r.read_f32().ok()?);
    if flags != 0x69 || !(0.0..1.0).contains(&fraction) || fraction == 0.0 {
        return None;
    }
    let location = point(&mut r)?;
    let normal = normal(&mut r)?;
    let impact = point(&mut r)?;
    let start = point(&mut r)?;
    let end = point(&mut r)?;
    for i in 0..3 {
        let expected = f64::from(start[i]) + fraction * f64::from(end[i] - start[i]);
        if (expected - f64::from(location[i])).abs() > 1.0 {
            return None;
        }
    }
    let item = r.read_i32().ok()?;
    let material = replicated::packed(&mut r).ok()?;
    let actor = replicated::packed(&mut r).ok()?;
    if item < 0
        || material & 1 == 0
        || actor == 0
        || replicated::packed(&mut r).ok()? != 0
        || r.read_i32().ok()? != -1
    {
        return None;
    }
    let component = replicated::packed(&mut r).ok()?;
    if component == 0
        || component == actor
        || (component ^ actor) & 1 != 0
        || r.read_bit().ok()?
        || !(2..=17).contains(&r.clone().read_i32().ok()?)
    {
        return None;
    }
    let bone = r.read_terminated_fstring(17).ok()?;
    let number = r.read_i32().ok()?;
    let element = r.read_u8().ok()?;
    if number <= 0 || !bone.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') || !r.at_end() {
        return None;
    }
    Some(FieldValue::Str(format!(
        r#"{{"flags":{flags},"trace_fraction":{fraction:?},"location":{location:?},"normal":{normal:?},"impact_point":{impact:?},"impact_normal":null,"trace_start":{start:?},"trace_end":{end:?},"penetration_depth":null,"item":{item},"physical_material_net_guid":{material},"actor_net_guid":{actor},"component_net_guid":{component},"bone_name":{{"text":{},"number":{number}}},"face_index":null,"element_index":{element}}}"#,
        verbatim(&bone)
    )))
}
