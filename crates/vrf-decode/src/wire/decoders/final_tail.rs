#![forbid(unsafe_code)]

//! Table companions for declared wire values whose targets or spatial
//! meaning are unknown. A packed reference here is just the transmitted
//! integer. Nothing is looked up on behalf of that target.

mod format;
mod indexed;

use crate::wire::{
    checks::component,
    reflection::{Decoder, MemberValue, Value},
    same_source,
};
use crate::{Catalog, Scope, damage_assists, is_zero_padded};
use format::Budget;
use vrf_base::Cursor;
use vrf_records::{ActorRecord, FieldRecord, FieldValue, PacketSchema};

const IGNORE: u32 = 1063739204;
const SLOW: u32 = 3189510968;
const PATCH: u32 = 3532098156;
const ASSISTS: u32 = 785905880;
const INSTIGATOR: u32 = 1742375094;
const CAUSER: u32 = 723458155;
const ORIGIN: u32 = 3682093735;
const FLOURISH: u32 = 4121379640;
const ACTIVE: u32 = 3301618856;
const SYSTEM: &str = "AbilitySystemComp";
const BOMB_CACHE: &str = "/Game/GameModes/Bomb/BombGameState.BombGameState_C_ClassNetCache";

fn eligible(row: &FieldRecord) -> bool {
    row.value.is_none()
        && row
            .raw_bits
            .as_deref()
            .is_some_and(|b| is_zero_padded(b, row.bit_count))
}

/// Run on the completed packet in table mode. A failed proof or an
/// exhausted packet budget leaves the original evidence untouched.
pub fn project(
    catalog: Catalog,
    schema: PacketSchema<'_>,
    actors: &[ActorRecord],
    fields: &mut [FieldRecord],
) {
    let candidate = |row: &FieldRecord| {
        row.value.is_none()
            && match row.compatible_checksum {
                Some(IGNORE | SLOW | PATCH | ASSISTS | INSTIGATOR | CAUSER | ORIGIN | FLOURISH) => {
                    true
                }
                None => {
                    (row.handle == 11 && row.group_path.as_ref() == SYSTEM)
                        || (row.handle == 13 && row.group_path.as_ref() == indexed::MANAGER)
                }
                _ => false,
            }
    };
    if !fields.iter().any(candidate) {
        return;
    }
    let mut budget = Budget::new(fields);
    let decoder = Decoder::from(catalog.build);
    for i in 0..fields.len() {
        let (before, tail) = fields.split_at_mut(i);
        let row = &mut tail[0];
        if row.compatible_checksum == Some(ACTIVE) {
            indexed::vectors(catalog, schema, before, row, &mut budget);
        } else if candidate(row) {
            if row.compatible_checksum.is_none() {
                if row.handle == 11 && catalog.scope == Scope::Main {
                    system(decoder, schema, actors, tail, &mut budget);
                }
            } else if let Some(value) = named(decoder, catalog.scope, schema, row, &mut budget) {
                row.value = value;
            }
        }
    }
}

fn named(
    decoder: Decoder,
    scope: Scope,
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    budget: &mut Budget,
) -> Option<FieldValue> {
    let name = row.field_name.as_deref()?;
    let crc = row.compatible_checksum?;
    let raw = row.raw_bits.as_deref()?;
    match (crc, name) {
        (IGNORE, "RequestedIgnoreActors") => {
            let expected = match row.group_path.as_ref() {
                "/Script/ShooterGame.FiniteSpeedMovementComponent" => "FiniteSpeedMovement",
                "/Script/ShooterGame.PrecalculatedProjectileMovementComponent" => {
                    "PrecalculatedProjectileMovement"
                }
                "/Game/Characters/Components/Comp_Projectile_FloatCurveMovement.Comp_Projectile_FloatCurveMovement_C" => {
                    "Comp_Projectile_FloatCurveMovement"
                }
                _ => return None,
            };
            (component(schema, row)? == expected).then_some(())?;
        }
        (SLOW, "SlowTimeRequests") | (PATCH, "Patch Locations_0") => {}
        (ASSISTS, "MulticastNotifyDamage_Base.AssistsList") => {
            // The legacy overlay has an unrelated slot-25 fallback. Check
            // the measured list layout and resolve the live RPC parameter
            // below, without changing the overlay or its refusal count.
            if !matches!(
                component(schema, row)?,
                "Damageable" | "DamageHandlerComponent"
            ) {
                return None;
            }
            damage_assists::decode(
                raw,
                row.bit_count,
                decoder.build().branch(),
                damage_assists::Route::Base,
            )
            .ok()?;
        }
        (INSTIGATOR, "MulticastReceivePlayerTemporaryDeathEvent_Point.EventInstigator")
        | (CAUSER, "MulticastReceivePlayerTemporaryDeathEvent_Point.DamageCauser")
            if row.group_path.as_ref() == BOMB_CACHE =>
        {
            let Value::NetGuid(id) = decoder.scalar(schema, row, scope)?.ok()?.value else {
                return None;
            };
            return Some(FieldValue::I64(id.into()));
        }
        (ORIGIN, "MulticastReceivePlayerTemporaryDeathEvent_Base.DamageOrigin") => {
            let Value::Vector(v) = decoder.scalar(schema, row, scope)?.ok()?.value else {
                return None;
            };
            // Quantize100, including the unlocated form. Require the
            // shortest signed width and a scale that round-trips each
            // component. Do not infer a valid map position from this.
            let mut bits = Cursor::with_bit_len(raw, row.bit_count.into()).ok()?;
            let width = bits.read_bits(6).ok()? as u32;
            if !(1..=53).contains(&width) || !bits.read_bit().ok()? {
                return None;
            }
            let mut needed = 1;
            for axis in v.to_array() {
                let n = bits.read_signed_bits(width).ok()?;
                if (axis * 100.).round() as i64 != n {
                    return None;
                }
                needed = needed.max(65 - (if n < 0 { !n } else { n }).leading_zeros());
            }
            (width == needed && bits.at_end()).then_some(())?;
            return budget.text(|out| write!(out, "{v}"));
        }
        (FLOURISH, "BloomlineFlourishID") => {
            // Kind::Subject checks the complete length, shape and NUL.
            // The scalar reader returns no identifier bytes to this layer.
            let Value::Redacted = decoder.scalar(schema, row, scope)?.ok()?.value else {
                return None;
            };
            return budget.text(|out| out.write_str(r#"{"redacted":true}"#));
        }
        _ => return None,
    }
    let update = decoder.array(schema, row, scope)?.ok()?;
    budget.delta(schema, update.binding.field_group(), row, &update.delta)
}

// The unnamed updates form one contiguous initialization on the opening
// packet. Require both actor references and both attribute references to
// agree before installing any part of the run.
fn system(
    decoder: Decoder,
    schema: PacketSchema<'_>,
    actors: &[ActorRecord],
    tail: &mut [FieldRecord],
    budget: &mut Budget,
) -> Option<()> {
    let rows = tail.first_chunk_mut::<4>()?;
    let first = &rows[0];
    if !rows
        .iter()
        .zip([11, 12, 54, 61])
        .all(|(row, h)| row.handle == h && eligible(row) && same_source(first, row))
    {
        return None;
    }
    let mut openings = actors.iter().filter(|a| {
        a.event == "open"
            && a.packet_id == first.packet_id
            && a.channel_index == first.channel_index
            && a.actor_net_guid == first.actor_net_guid
    });
    let open = openings.next()?;
    if openings.next().is_some() {
        return None;
    }
    let read = |row| {
        decoder
            .instance_property(schema, row, Scope::Main, Some(open))?
            .ok()
    };
    let guid = |row| match read(row)?.value {
        MemberValue::Scalar(Value::NetGuid(id)) => Some(id),
        _ => None,
    };
    let owner = guid(first)?;
    let avatar = guid(&rows[1])?;
    let array = read(&rows[2])?;
    let delta = array.array()?;
    let cached = guid(&rows[3])?;
    let [edit] = delta.edits.as_slice() else {
        return None;
    };
    let [member] = edit.members.as_slice() else {
        return None;
    };
    if owner != first.actor_net_guid
        || avatar != owner
        || delta.capacity != 1
        || cached == 0
        || cached & 1 != 0
        || cached == owner
        || Some(cached) == first.object_net_guid
        || member.value != MemberValue::Scalar(Value::NetGuid(cached))
    {
        return None;
    }
    let value = budget.delta(schema, array.binding.group.support, &rows[2], delta)?;
    rows[0].value = FieldValue::I64(owner.into());
    rows[1].value = FieldValue::I64(avatar.into());
    rows[2].value = value;
    rows[3].value = FieldValue::I64(cached.into());
    Some(())
}
