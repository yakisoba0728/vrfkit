#![forbid(unsafe_code)]

//! Measured domains for otherwise ambiguous instance methods. These
//! checks follow declaration and exact-width validation.

use super::{Delta, InstanceMethod, MemberValue, Value};
use vrf_data::reflection::PHASE_SUPPORT;
use vrf_records::PacketSchema;

fn dagger(class: &str, burst: bool) -> bool {
    let suffix = if burst { "_BurstFalloff_C" } else { "_C" };
    matches!(
        class
            .strip_prefix("Projectile_Wushu_X_Dagger")
            .and_then(|s| s.strip_suffix(suffix)),
        Some("1" | "2" | "3" | "4" | "5")
    )
}

fn announcer(schema: PacketSchema<'_>, id: u32) -> bool {
    let Some((event, Some(parent))) = schema.guid(id) else {
        return false;
    };
    id & 1 == 1
        && event.starts_with("Play_VO_Announcer_")
        && schema
            .guid(parent)
            .is_some_and(|(p, _)| p.rsplit('/').next() == Some(event))
}

pub(super) fn scalar(
    schema: PacketSchema<'_>,
    method: &InstanceMethod,
    name: &str,
    decoded: &Value,
    width: u32,
) -> bool {
    let receiver = method.instance;
    use Value::*;
    match (name, decoded) {
        ("NewDuration" | "NewNetExpireTime", F32(seconds)) => *seconds > 0.,
        ("NewLife", F32(life)) => {
            *life > 0. && (receiver.name != "AttachedDamageSection" || *life <= 50.)
        }
        (
            "NewGameplayActive" | "ToEnemies" | "ToAllies" | "ToSelf" | "bNewAlive"
            | "bShouldPlayFXC",
            Flag(true),
        ) => true,
        ("NewDamageOwner", NetGuid(id)) => {
            *id != 0
                && id & 1 == 0
                && matches!(
                    schema.guid(*id),
                    Some(("DamageHandlerComponent", Some(1..)))
                )
        }
        ("DamageCauser" | "VictimCharacter", NetGuid(id)) => {
            *id != 0 && id & 1 == 0 && matches!(width, 16 | 24)
        }
        ("ProjectileFired", NetGuid(id)) => {
            width == 16
                && id & 1 == 1
                && schema.guid(*id).is_some_and(|(class, _)| {
                    dagger(class, receiver.name == "BurstProjectileFireState")
                })
        }
        ("Event", NetGuid(id)) => width == 16 && announcer(schema, *id),
        ("NewState", Code(code)) if receiver.context.ends_with(".GameObject_Nox_WallTrap_C") => {
            matches!(code, 2..=5)
        }
        ("NewState", Code(2 | 4..=6)) => true,
        ("NewPhase", Code(2..=6)) => PHASE_SUPPORT
            .iter()
            .all(|k| schema.field(k.group(), k.handle()) == Some((k.name(), k.crc()))),
        ("Priority", Code(3)) | ("Response", NetGuid(0)) | ("RandomSeed", I32(_)) => true,
        ("QueueTimeout", F64(v)) => matches!(*v, 1. | 5.),
        ("RandomInt", I32(v)) => *v > 0 && f64::from(*v) == f64::from(*v as f32),
        ("Translation" | "BombLocation" | "ClickedLocation" | "FiringLocation", Vector(_)) => true,
        ("Scale3D", Vector(v)) => v.to_array() == [1.; 3],
        ("FiringDireciton", Vector(v)) => (norm_squared(v.to_array()) - 1.).abs() <= 0.00001,
        ("249", Triple(v)) => norm_squared(*v) <= 1.000001,
        _ => false,
    }
}

fn norm_squared(v: [f64; 3]) -> f64 {
    v.into_iter().map(|x| x * x).sum()
}

pub(super) fn array(name: &str, delta: &Delta) -> bool {
    if delta.edits.is_empty() || delta.edits.len() != delta.capacity as usize {
        return false;
    }
    delta.edits.iter().all(|e| {
        use MemberValue::Scalar;
        match (name, delta.capacity, e.members.as_slice()) {
            ("WorldLocation", 1..=2, [m]) => matches!(m.value, Scalar(Value::Vector(_))),
            ("DamageResponseList", 1..=3, [m]) => matches!(m.value, Scalar(Value::NetGuid(0))),
            ("AkSwitchArray", 1, [a, b]) => [a, b]
                .iter()
                .all(|m| m.value == Scalar(Value::Word([0; 4]))),
            _ => false,
        }
    })
}
