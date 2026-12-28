//! Value restrictions independently witnessed for these instance routes.
//! In particular an omitted argument cannot stand in for a transmitted
//! false flag, zero pointer, or empty switch string.

use super::super::{Delta, MemberValue, Value};
use super::InstanceMethod;
use crate::PacketSchema;

fn projectile(name: &str, leaf: &str) -> bool {
    let tail = if leaf == "BurstProjectileFireState" {
        "_BurstFalloff_C"
    } else {
        "_C"
    };
    name.strip_prefix("Projectile_Wushu_X_Dagger")
        .and_then(|s| s.strip_suffix(tail))
        .is_some_and(|s| matches!(s, "1" | "2" | "3" | "4" | "5"))
}

fn phase(schema: PacketSchema<'_>) -> bool {
    [
        "/Script/ShooterGame.ShooterGameState:MulticastSetPhase",
        "/Script/ShooterGame.AresPlayerController:ClientGamePhaseBegin",
    ]
    .into_iter()
    .all(|group| schema.field(group, 0) == Some(("NewPhase", 3_954_716_686)))
}

pub(super) fn receiver(schema: PacketSchema<'_>, method: &InstanceMethod) -> bool {
    match method.instance.name {
        "TrapComp" | "Trap Component" => {
            let path = "/Script/ShooterGame.TrapComponent";
            schema.slot_count(path) == Some(4)
                && schema.field(path, 2) == Some(("AuthCurrentState", 419_838_340))
        }
        "BP_Pot_2" => {
            let path = "/Game/VFX/Blueprint/BP_Pot_3.BP_Pot_3_C";
            schema.slot_count(path) == Some(15)
                && schema.field(path, 3) == Some(("216", 4_109_980_037))
                && schema.field(path, 12) == Some(("215", 1_710_918_439))
        }
        _ => true,
    }
}

pub(super) fn scalar(
    schema: PacketSchema<'_>,
    method: &InstanceMethod,
    name: &str,
    value: &Value,
    width: u32,
) -> bool {
    let leaf = method.instance.name;
    match (name, value) {
        ("NewNetExpireTime" | "NewDuration", Value::F32(v)) => *v > 0.,
        ("NewLife", Value::F32(v)) => *v > 0. && (leaf != "AttachedDamageSection" || *v <= 50.),
        (
            "bNewAlive" | "bShouldPlayFXC" | "ToSelf" | "ToAllies" | "ToEnemies"
            | "NewGameplayActive",
            Value::Flag(true),
        ) => true,
        ("NewDamageOwner", Value::NetGuid(n)) => {
            *n > 0
                && n & 1 == 0
                && matches!(schema.guid(*n), Some(("DamageHandlerComponent", Some(1..))))
        }
        ("VictimCharacter" | "DamageCauser", Value::NetGuid(n)) => {
            matches!(width, 16 | 24) && *n != 0 && n & 1 == 0
        }
        ("ProjectileFired", Value::NetGuid(n)) => {
            width == 16 && n & 1 == 1 && schema.guid(*n).is_some_and(|(s, _)| projectile(s, leaf))
        }
        ("Event", Value::NetGuid(n)) => {
            let Some((event, Some(outer))) = schema.guid(*n) else {
                return false;
            };
            width == 16
                && n & 1 == 1
                && event.starts_with("Play_VO_Announcer_")
                && schema
                    .guid(outer)
                    .is_some_and(|(p, _)| p.rsplit('/').next() == Some(event))
        }
        ("NewState", Value::Code(n)) => {
            if method
                .instance
                .context
                .ends_with(".GameObject_Nox_WallTrap_C")
            {
                (2..=5).contains(n)
            } else {
                matches!(n, 2 | 4..=6)
            }
        }
        ("NewPhase", Value::Code(2..=6)) => phase(schema),
        ("Response", Value::NetGuid(0)) | ("Priority", Value::Code(3)) => true,
        ("QueueTimeout", Value::F64(v)) => *v == 1. || *v == 5.,
        ("RandomSeed", Value::I32(_)) => true,
        ("RandomInt", Value::I32(n)) => *n > 0 && f64::from(*n as f32) == f64::from(*n),
        (
            "ClickedLocation" | "BombLocation" | "FiringLocation" | "Translation",
            Value::Vector(_),
        ) => true,
        ("Scale3D", Value::Vector(v)) => v.to_array() == [1.; 3],
        ("FiringDireciton", Value::Vector(v)) => {
            (v.to_array().iter().map(|x| x * x).sum::<f64>() - 1.).abs() <= 0.00001
        }
        ("249", Value::Triple(v)) => v.iter().map(|x| x * x).sum::<f64>() <= 1.000001,
        _ => false,
    }
}

pub(super) fn array(name: &str, delta: &Delta) -> bool {
    let count = delta.capacity;
    if count as usize != delta.edits.len() {
        return false;
    }
    delta
        .edits
        .iter()
        .all(|e| match (name, e.members.as_slice()) {
            ("WorldLocation", [p]) => {
                count <= 2 && matches!(p.value, MemberValue::Scalar(Value::Vector(_)))
            }
            ("DamageResponseList", [p]) => {
                count <= 3 && matches!(p.value, MemberValue::Scalar(Value::NetGuid(0)))
            }
            ("AkSwitchArray", [a, b]) => {
                count == 1
                    && [a, b]
                        .iter()
                        .all(|m| matches!(m.value, MemberValue::Scalar(Value::Word([0, 0, 0, 0]))))
            }
            _ => false,
        })
        && count != 0
}
