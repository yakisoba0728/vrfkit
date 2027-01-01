#![forbid(unsafe_code)]

//! Table projections of measured combat evidence. The original declaration,
//! payload and row order stay intact. Missing proof leaves the row untyped.

use crate::wire::{
    Route, Value, aliases, calls,
    checks::{Proof, component},
    properties,
    reflection::{Body, Decoder, Delta, InstanceCall, MemberValue, Value as Scalar},
};
use crate::{Catalog, melee};
use std::fmt::{self, Write};
use vrf_base::json::{Optional, ascii};
use vrf_records::{
    FieldRecord, FieldValue, PacketSchema, UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME as WHOLE,
};

const ZOOM: &str = "/Script/ShooterGame.ZoomMultiplierComponent";
const ATTACHED: &str = "/Script/ShooterGame.AttachedDamageSectionComponent";
const VISION: &str = "/Script/ShooterGame.ShooterCharacterVisionComponent";
const MELEE: &str = "/Script/ShooterGame.MeleeAttackStateComponent_ClassNetCache";

/// Resolve the actor class only for receivers that need it.
#[inline]
pub fn needs_actor_class(row: &FieldRecord) -> bool {
    match row.field_name.as_deref() {
        Some("OnArmorBreak") => true,
        Some(WHOLE) => matches!(
            row.group_path.as_ref(),
            "DamageSection_Vampire_Q_BloodArmor"
                | "PreventDeathDamageSection"
                | "HealthDamageSection"
                | "WaitForInitialKillOrAssistState"
                | "TimedWaitForKillOrAssistState"
                | "FightingState_WaitForKillOrAssist"
                | "SlowRound_WaitUntilHitscanEquippableFiredState"
                | "Suppression_WaitUntilHitscanEquippableFiredState"
                | "BurstProjectileFireState"
                | "ProjectileFireState"
                | "PreventDeathState"
        ),
        _ => false,
    }
}

/// Supply the live class resolved for this row's channel and actor for
/// anonymous calls and armor markers. An existing value is never replaced.
pub fn project(
    catalog: Catalog,
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    actor_class: Option<&str>,
) -> Option<FieldValue> {
    if !row.value.is_none() {
        return None;
    }
    let decoder = Decoder::from(catalog.build);
    match (row.group_path.as_ref(), row.field_name.as_deref()) {
        (ZOOM, Some("TransitionState" | "CooldownOption")) => {
            if schema.slot_count(ZOOM) != Some(12) {
                return None;
            }
            let route = Route::property(ZOOM, row.field_name.as_deref()?)?;
            let Value::ZoomCode(code) = properties::property(catalog, schema, route, row).ok()?
            else {
                return None;
            };
            Some(FieldValue::I64(code.into()))
        }
        (ATTACHED, None) if row.handle == 5 => {
            let owner = aliases::Decoder::from(catalog.build)
                .decode(schema, row, catalog.scope)?
                .ok()?;
            if schema.slot_count(ATTACHED) != Some(7)
                || schema.field(ATTACHED, 2) != Some(("bAlive", 622178691))
                || schema.slot_count(owner.paths.first()?) != Some(7)
            {
                return None;
            }
            let aliases::Value::LastKnownDamageOwner {
                damage_handler_net_guid,
                ..
            } = owner.value
            else {
                return None;
            };
            Some(FieldValue::I64(damage_handler_net_guid.into()))
        }
        (VISION, Some("VisibleCharacterOverrides")) => {
            if row.actor_net_guid & 1 != 0 || component(schema, row) != Some("VisionComponent") {
                return None;
            }
            let update = decoder.array(schema, row, catalog.scope)?.ok()?;
            // The array reader checks each transmitted member. A clear or
            // resize can precede the first member declaration, but must not
            // override a conflicting declaration that is already present.
            if update.delta.edits.is_empty() {
                let group = schema.group(VISION)?;
                if group.get_field(3).is_some() {
                    group.repeated_array_element(row.handle, "AShooterCharacter*", None)?;
                }
            }
            vision(&update.delta).map(FieldValue::Str)
        }
        (MELEE, Some("MulticastHitImpact.HitResult")) => {
            let proof = Proof::function(catalog, schema, Route::MeleeImpact, row).ok()?;
            proof.parameter(row, row, 0).ok()?;
            if schema.slot_count(MELEE) != Some(2)
                || schema.slot_count(proof.param_group()?) != Some(3)
                || !calls::melee_owner(schema, row)
            {
                return None;
            }
            let hit = melee::decode(row.raw_bits.as_deref()?, row.bit_count).ok()?;
            properties::hit_references(schema, &hit).then(|| FieldValue::Str(hit_json(&hit)))
        }
        (cache, Some("OnArmorBreak")) => {
            if row.actor_net_guid & 1 != 0 || cache.strip_suffix("_ClassNetCache")? != actor_class?
            {
                return None;
            }
            let call = decoder
                .method_call(
                    schema,
                    catalog.scope,
                    std::slice::from_ref(row),
                    row.raw_bits.as_deref()?,
                    row.bit_count,
                )
                .ok()?;
            // The boolean denotes the occurrence of this named marker.
            (call.method.body == Body::Omitted).then_some(FieldValue::Bool(true))
        }
        (_, Some(WHOLE)) if needs_actor_class(row) => {
            let call = decoder
                .component_call(schema, row, catalog.scope, actor_class?)
                .ok()?;
            match call.method.name {
                "MulticastNotifySetLife"
                | "MulticastKillOrAssist"
                | "OnWeaponFired"
                | "Multicast Fire Projectiles"
                | "Multicast Death Prevented" => call_json(&call).map(FieldValue::Str),
                _ => None,
            }
        }
        _ => None,
    }
}

// A resize with no edits is different from an empty array. Keep the
// zero-based edit index even when the observed delta happens to be dense.
fn vision(delta: &Delta) -> Option<String> {
    let mut out = format!(r#"{{"capacity":{},"edits":["#, delta.capacity);
    for (i, edit) in delta.edits.iter().enumerate() {
        let [m] = edit.members.as_slice() else {
            return None;
        };
        let MemberValue::Scalar(Scalar::NetGuid(id)) = m.value else {
            return None;
        };
        if m.field.handle != 3 || !matches!(m.bit_count, 16 | 24) || id == 0 || id & 1 != 0 {
            return None;
        }
        if i > 0 {
            out.push(',');
        }
        write!(out, "[{},{id}]", edit.index).ok()?;
    }
    out.push_str("]}");
    Some(out)
}

struct Triple<T>([T; 3]);

impl<T: fmt::Debug> fmt::Display for Triple<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [x, y, z] = &self.0;
        write!(f, "[{x:?},{y:?},{z:?}]")
    }
}

// Emit only transmitted parameters. In particular an absent Response is
// different from an explicit packed zero, and a missing NewLife has no value.
fn call_json(call: &InstanceCall) -> Option<String> {
    let mut out = format!(r#"{{"method":{},"arguments":{{"#, ascii(call.method.name));
    for (i, arg) in call.arguments.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        write!(out, "{}:", ascii(arg.name)).ok()?;
        match &arg.value {
            MemberValue::Scalar(Scalar::Flag(v)) => write!(out, "{v}").ok()?,
            MemberValue::Scalar(Scalar::NetGuid(v)) => write!(out, "{v}").ok()?,
            MemberValue::Scalar(Scalar::F32(v)) => write!(out, "{:?}", f64::from(*v)).ok()?,
            MemberValue::Scalar(Scalar::Vector(v)) => {
                write!(out, "{}", Triple(v.to_array())).ok()?
            }
            MemberValue::Scalar(Scalar::Triple(v)) => write!(out, "{}", Triple(*v)).ok()?,
            MemberValue::Array(delta) if arg.name == "DamageResponseList" => {
                // Instance validation requires one reference at every index.
                out.push('[');
                for (j, edit) in delta.edits.iter().enumerate() {
                    let [member] = edit.members.as_slice() else {
                        return None;
                    };
                    let MemberValue::Scalar(Scalar::NetGuid(id)) = member.value else {
                        return None;
                    };
                    if j > 0 {
                        out.push(',');
                    }
                    write!(out, "{id}").ok()?;
                }
                out.push(']');
            }
            _ => return None,
        }
    }
    out.push_str("}}");
    Some(out)
}

// Keep integer normal components in their original quantization. Null
// impact overrides mean the corresponding location or normal is reused.
fn hit_json(hit: &melee::HitResult) -> String {
    format!(
        concat!(
            r#"{{"flags":{},"trace_fraction":{:?},"location":{},"normal":{},"#,
            r#""impact_point":{},"impact_normal":{},"trace_start":{},"trace_end":{},"#,
            r#""penetration_depth":{},"item":{},"physical_material_net_guid":{},"#,
            r#""actor_net_guid":{},"component_net_guid":{},"bone_name":{},"#,
            r#""face_index":{},"element_index":{}}}"#,
        ),
        hit.flags,
        f64::from(hit.trace_fraction),
        Triple(hit.location),
        Triple(hit.normal),
        Optional(hit.impact_point.map(Triple)),
        Optional(hit.impact_normal.map(Triple)),
        Triple(hit.trace_start),
        Triple(hit.trace_end),
        Optional(hit.penetration_depth.map(f64::from)),
        Optional(hit.item),
        hit.physical_material_net_guid,
        hit.actor_net_guid,
        hit.component_net_guid,
        Optional(hit.bone_name.as_deref().map(ascii)),
        Optional(hit.face_index),
        hit.element_index,
    )
}
