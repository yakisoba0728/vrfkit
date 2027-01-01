#![forbid(unsafe_code)]

//! Downed and recovery notifications, projectile attachments and infrequent
//! ability calls. These companions are local to the completed table packet.
//! A reference is the number on the wire, including an explicit null.

use crate::wire::{
    checks::component,
    enums,
    reflection::{Body, Decoder, Kind, MemberValue, Name, ParameterKind, Value},
};
use crate::{Catalog, Scope, temporary_death};
use std::fmt::Write;
use vrf_base::json::ascii;
use vrf_records::{FieldRecord, FieldValue, PacketSchema};

const LIFE: &str = "/Script/ShooterGame.LifeStateEventsComponent_ClassNetCache";
const BASE: &str = "MulticastReceivePlayerDownedEvent_Base";
const POINT: &str = "MulticastReceivePlayerDownedEvent_Point";
const RECOVERY: &str = "MulticastReceivePlayerRecoveryEvent";
const DESTRUCTIBLE: &str =
    "/Game/Interactable/RespawningDestructible.RespawningDestructible_C_ClassNetCache";

// Inline selector, signed length, one terminal NUL and the instance number.
// Keep bone and socket labels shorter than even a compact identifier.
const NAME_OVERHEAD: u32 = 1 + 32 + 8 + 32;
const MAX_NAME_BYTES: u32 = 31;

/// Add a value only when the live declaration, build, stream and complete
/// payload agree. Charge new strings against the space left by earlier readers.
pub fn project(catalog: Catalog, schema: PacketSchema<'_>, fields: &mut [FieldRecord]) {
    let mut budget = None;
    for i in 0..fields.len() {
        let row = &fields[i];
        if !row.value.is_none() || row.raw_bits.is_none() {
            continue;
        }
        let Some(value) = read(catalog, schema, row) else {
            continue;
        };
        if let FieldValue::Str(s) = &value {
            // Scalars occupy the existing record. Count variable bytes
            // only on the first text candidate in this packet.
            let remaining =
                budget.get_or_insert_with(|| crate::wire::remaining_field_bytes(fields));
            let Some(left) = remaining.checked_sub(s.len()) else {
                continue;
            };
            *remaining = left;
        }
        fields[i].value = value;
    }
}

fn read(catalog: Catalog, schema: PacketSchema<'_>, row: &FieldRecord) -> Option<FieldValue> {
    let name = row.field_name.as_deref()?;
    let raw = row.raw_bits.as_deref()?;
    let decoder = Decoder::from(catalog.build);
    let Some(crc) = row.compatible_checksum else {
        return omitted(decoder, catalog.scope, schema, row, name, raw);
    };
    if row.group_path.as_ref() == LIFE {
        if catalog.scope != Scope::Main || component(schema, row)? != "LifeStateEventsComponent" {
            return None;
        }
        match name.split_once('.')? {
            (method @ (BASE | POINT), "LifeChangeEvents") => {
                return changes(decoder, schema, row, method, raw);
            }
            (BASE | POINT, "RegionalDamage") => return regional(catalog, schema, row),
            (RECOVERY, "RecoveredCharacter" | "RecoveredByCharacter") => {}
            // The two EquippableUsed declarations and the earlier player
            // references already have their own projection.
            (BASE | POINT, "EquippableUsed" | "DamagerPlayer" | "DownedPlayer") => return None,
            (BASE | POINT, _) => {}
            _ => return None,
        }
    } else {
        // The catalog checks the exact, case-sensitive group, including
        // each of the three projectile and two scavenger classes.
        match (crc, name) {
            (3297519984, "bIsDisabled") => {
                if component(schema, row)? != "Comp_GameObject_DisableHandler" {
                    return None;
                }
            }
            (435804554, "AttachSocket")
            | (1757372979, "ScavengableCharacter")
            | (2763353151, "OwnerDiedOrSupressedBeforeFirstArm")
            | (3100711439, "HandleTargetDeath.Character")
            | (1483554659, "HandleTargetDeath.Response")
            | (615243487, "HideSatchelStuckToLocalPawn.108")
            | (1072855582, "Multicast Event Usable Teleporter Spawned.bWasTemporaryCharge")
            | (343773536, "SetBracelet3PParticlesVisible.Visible") => {}
            _ => return None,
        }
    }
    // Bound inline FNames before allocating. The other scalars are smaller.
    if row.bit_count > NAME_OVERHEAD + MAX_NAME_BYTES * 8 {
        return None;
    }
    let scalar = decoder.scalar(schema, row, catalog.scope)?.ok()?;
    Some(match scalar.value {
        Value::NetGuid(n) | Value::Packed(n) => FieldValue::I64(n.into()),
        Value::I32(n) => FieldValue::I64(n.into()),
        Value::Flag(b) => FieldValue::Bool(b),
        Value::F32(x) => FieldValue::F64(x.into()),
        Value::Name(Name::Inline { text, number: 0 })
            if text.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
                && row.bit_count as usize == NAME_OVERHEAD as usize + 8 * text.len()
                && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') =>
        {
            FieldValue::Str(text)
        }
        Value::Normal(v) if v.to_array().iter().all(|a| a.abs() <= 1.) => {
            FieldValue::Str(v.to_string())
        }
        Value::Vector(v) => {
            // These three parameters use scaled signed integers, even
            // when the scale is one. Reject wide and nonminimal forms.
            let Kind::Quantized(scale) = scalar.binding.kind()? else {
                return None;
            };
            let header = raw.first()? & 127;
            let width = v
                .to_array()
                .into_iter()
                .map(|x| {
                    let n = (x * f64::from(scale)).round() as i64;
                    65 - (if n < 0 { !n } else { n }).leading_zeros()
                })
                .max()?;
            if width > 32 || u32::from(header) != 64 + width {
                return None;
            }
            FieldValue::Str(v.to_string())
        }
        _ => return None,
    })
}

// The enum reader verifies the method and physical parameter checksums,
// handle, width and code. Also require the measured bounds of both groups.
fn regional(catalog: Catalog, schema: PacketSchema<'_>, row: &FieldRecord) -> Option<FieldValue> {
    let declaration = schema.declaration(row)?;
    let slots = schema.slot_count(LIFE)?;
    let count = schema.slot_count(declaration.group_path)?;
    let method = catalog.methods(LIFE, row.handle).find(|m| {
        m.slots == slots
            && m.parameters
                .is_some_and(|p| p.path == declaration.group_path && p.slots == count)
    })?;
    let arg = catalog.parameter(method, declaration.handle)?;
    if arg.kind != ParameterKind::Enum(8)
        || arg.compatible_checksum != declaration.compatible_checksum
    {
        return None;
    }
    let enums::Update::Direct(code) = enums::Decoder::from(catalog.build)
        .decode(schema, row, catalog.scope)?
        .ok()?
    else {
        return None;
    };
    code.observed()
        .then_some(FieldValue::I64(code.value.into()))
}

fn changes(
    decoder: Decoder,
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    method: &str,
    raw: &[u8],
) -> Option<FieldValue> {
    let route = if method == BASE {
        temporary_death::Route::Base
    } else {
        temporary_death::Route::Point
    };
    // First require the bounded, dense downed notification. Then bind
    // the transmitted edits to the live parent and its four members.
    let layout = temporary_death::Layout::downed_for_branch(decoder.build().branch(), route)?;
    layout.decode(raw, row.bit_count).ok()?;
    let update = decoder.array(schema, row, Scope::Main)?.ok()?;
    let group = update.binding.field_group();
    let delta = update.delta;
    let mut out = format!(r#"{{"capacity":{},"edits":["#, delta.capacity);
    for (i, edit) in delta.edits.iter().enumerate() {
        if i != 0 {
            out.push(',');
        }
        write!(out, r#"{{"index":{},"members":["#, edit.index).ok()?;
        for (j, member) in edit.members.iter().enumerate() {
            if j != 0 {
                out.push(',');
            }
            let h = member.field.handle;
            let (name, _) = schema.field(group, h)?;
            write!(out, r#"{{"handle":{h},"name":{},"value":"#, ascii(name)).ok()?;
            match member.value {
                MemberValue::Scalar(Value::NetGuid(id)) => write!(out, "{id}"),
                MemberValue::Scalar(Value::F32(x)) => write!(out, "{:?}", f64::from(x)),
                MemberValue::Scalar(Value::Flag(b)) => write!(out, "{b}"),
                _ => return None,
            }
            .ok()?;
            out.push('}');
        }
        out.push_str("]}");
    }
    out.push_str("]}");
    Some(FieldValue::Str(out))
}

fn omitted(
    decoder: Decoder,
    scope: Scope,
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    name: &str,
    raw: &[u8],
) -> Option<FieldValue> {
    if scope != Scope::Main || row.bit_count != 9 {
        return None;
    }
    match name {
        "OnDie" if row.group_path.as_ref() == DESTRUCTIBLE => {}
        "Multicast Caged Player Died" | "ClientWolvesSummoned" | "SetSizeFromCharge" => {}
        _ => return None,
    }
    // Nine zero bits are the checksum flag and empty parameter list.
    // No argument value, including a zero or false, can be inferred.
    let call = decoder
        .method_call(schema, scope, std::slice::from_ref(row), raw, row.bit_count)
        .ok()?;
    (call.method.body == Body::Omitted).then(|| {
        FieldValue::Str(format!(
            r#"{{"method":{},"omitted":true,"arguments":{{}}}}"#,
            ascii(call.method.name)
        ))
    })
}
