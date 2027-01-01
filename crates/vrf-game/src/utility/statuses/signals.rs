#![forbid(unsafe_code)]

//! Only checked call companions and declared properties can contribute
//! events. A projectile launch or an inventory update is not a hit.
use super::{
    StatusCategory::*,
    StatusPhase,
    timeline::{Pending, Window},
};
use crate::{RecordProvenance, actors::Actors, rpc};
use vrf_decode::wire::reflection::{Decoder, MemberValue, MethodCall, Scope, Value};
use vrf_records::{ActorRecord, CLASS_NET_CACHE_SUFFIX, FieldRecord, PacketSchema};

const PLASMA: &str = "/Game/Gear/PlasmaArmor/PlasmaArmorItem.PlasmaArmorItem_C";
const BLOOD: &str = "DamageSection_Vampire_Q_BloodArmor";

#[derive(Clone, Copy, Default)]
pub(super) struct Attachment {
    pub owner: Option<u32>,
    pub changed: Option<u64>,
}

pub(super) fn armor(
    actors: &Actors,
    row: &FieldRecord,
    ordinal: u64,
    label: &'static str,
    target: Option<u32>,
    life: Option<f32>,
) -> Option<Pending> {
    if actors.class_at(row)? != PLASMA {
        return None;
    }
    let mut p = Pending::new(ordinal, RecordProvenance::of(row), RegenShield, label);
    p.event.source_actor_guid = Some(row.actor_net_guid);
    p.event.target_actor_guid = target;
    p.event.source_class = Some(PLASMA.into());
    p.event.magnitude = life.map(f64::from);
    Some(p)
}

pub(super) fn call(
    call: &MethodCall,
    actors: &Actors,
    row: &FieldRecord,
    ordinal: u64,
    attachment: Attachment,
    out: &mut Vec<Pending>,
) {
    let Some(class) = call.method.receiver.strip_suffix(CLASS_NET_CACHE_SUFFIX) else {
        return;
    };
    if row.group_path.as_ref() != call.method.receiver
        || actors.class_at(row).is_none()
        || (!call.method.component && actors.class_at(row) != Some(class))
    {
        return;
    }
    let (category, label) = match call.method.name {
        "ForceRegenPoolUpdate" => (RegenShield, "regen_pool_update"),
        "MulticastRegenStart" => (RegenShield, "regen_start"),
        "MulticastRegenEnd" => (RegenShield, "regen_end"),
        "MulticastShieldDepleted" => (RegenShield, "shield_depleted"),
        "MulticastOnPoolDepleted" => (RegenShield, "pool_depleted"),
        "OnArmorBreak" => (ArmorBreak, "armor_break"),
        "MulticastCreateShield" => (Other, "shield_created"),
        "MulticastTriggerWidgetShieldBreakAnim" => (ArmorBreak, "shield_break_animation"),
        "CallPlayerMovingInSlowField" => (Slow, "slow_field"),
        "Trigger HUD Notification" if class.ends_with(".GameObject_Cashew_4_SonarPing_C") => {
            (Reveal, "sonar_ping")
        }
        "Trigger HUD Notification"
            if class.ends_with(".Gameobject_Grenadier_E_SuppressionPulse_C") =>
        {
            (Suppress, "suppression_pulse")
        }
        "Expand Sphere" if class.ends_with(".Gameobject_Grenadier_E_SuppressionPulse_C") => {
            (Suppress, "suppression_expand")
        }
        "ActivateDropPod" | "OnActivateDropPod" => (Stim, "stim_beacon"),
        "Initialize Tracking Target" => (Other, "tracking_target"),
        "Multicast Update Tether Data" => (Other, "tether_update"),
        "MulticastNotifySetLife" if class.ends_with(".DamageSection_Smonk_4_TempHealth_C") => {
            (Overheal, "temporary_health")
        }
        "MulticastSetNewDamageOwner" if class.ends_with(".DamageSection_Smonk_4_TempHealth_C") => {
            (Overheal, "temporary_health_attach")
        }
        "MulticastClearDamageOwner" if class.ends_with(".DamageSection_Smonk_4_TempHealth_C") => {
            (Overheal, "temporary_health_clear")
        }
        _ => return,
    };
    let at = RecordProvenance::of(row);
    let mut p = Pending::new(ordinal, at, category, label);
    p.event.source_class = Some(class.into());
    p.event.source_actor_guid = Some(at.actor_net_guid);
    if class == PLASMA || label == "armor_break" {
        p.event.target_actor_guid = attachment.owner;
    }
    match label {
        "regen_start" | "regen_end" => p.phase(
            Window::Regen(at.actor_net_guid, attachment.changed),
            if label == "regen_start" {
                StatusPhase::Start
            } else {
                StatusPhase::End
            },
        ),
        "regen_pool_update" => {
            if let Some(Value::F64(v)) = call.scalar(0) {
                p.event.magnitude = Some(*v);
            }
        }
        "temporary_health" | "temporary_health_attach" | "temporary_health_clear" => {
            p.event.target_actor_guid = Some(at.actor_net_guid);
            if let Some(Value::F32(v)) = call.scalar(0) {
                p.event.magnitude = Some(f64::from(*v));
            }
        }
        "slow_field" => {
            if let Some(Value::Flag(v)) = call.scalar(0) {
                p.event.magnitude = Some(f64::from(u8::from(*v)));
            }
        }
        "tracking_target" => {
            if let Some(Value::NetGuid(id)) = call.scalar(0) {
                p.event.target_actor_guid = Some(*id).filter(|id| *id != 0);
            }
        }
        "suppression_pulse" | "sonar_ping" => {
            let before = out.len();
            if let Some(array) = call.array(0) {
                for member in array.delta.edits.iter().flat_map(|e| &e.members) {
                    if let MemberValue::Scalar(Value::NetGuid(id)) = member.value {
                        if id != 0 {
                            p.event.target_actor_guid = Some(id);
                            out.push(p.clone());
                        }
                    }
                }
            }
            if out.len() > before {
                return;
            }
        }
        _ => {}
    }
    out.push(p);
}

pub(super) fn property(
    decoder: Decoder,
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    ordinal: u64,
    actors: &Actors,
    open: Option<&ActorRecord>,
) -> Option<Pending> {
    let at = RecordProvenance::of(row);
    let actor = at.actor_net_guid;
    if row.group_path.as_ref() == BLOOD {
        actors.class_at(row)?;
        let call = decoder
            .instance_call(schema, row, Scope::Main, open)?
            .ok()?;
        let label = match call.method.name {
            "MulticastNotifySetLife" => "blood_armor_life",
            "MulticastClearDamageOwner" => "blood_armor_clear",
            "MulticastSetNewDamageOwner" => "blood_armor_attach",
            _ => return None,
        };
        let mut p = Pending::new(ordinal, at, Overheal, label);
        p.event.target_actor_guid = Some(actor);
        p.event.source_class = Some(BLOOD.into());
        p.event.magnitude = call.life().and_then(|v| v.0).map(f64::from);
        return Some(p);
    }
    let name = row.field_name.as_deref()?;
    if name == "CurrentRegenPool"
        && matches!(row.handle, 14 | 15)
        && row.object_net_guid.is_none()
        && row.group_path.as_ref() == PLASMA
        && actors.class_at(row) == Some(PLASMA)
        && schema.declaration(row)?.compatible_checksum == 2_095_197_785
    {
        let mut p = Pending::new(ordinal, at, RegenShield, "regen_pool");
        p.event.source_actor_guid = Some(actor);
        p.event.source_class = Some(PLASMA.into());
        p.event.magnitude = Some(rpc::double(row).filter(|v| *v >= 0.)?);
        return Some(p);
    }
    if !matches!(
        name,
        "ConcussLevel" | "Target" | "Has Succesfully Hit" | "Active Tether"
    ) {
        return None;
    }
    let update = decoder.scalar(schema, row, Scope::Main)?.ok()?;
    let class = update.binding.receiver;
    let (category, label) = match (name, class.rsplit('.').next()?) {
        ("ConcussLevel", "Comp_Actor_Concussable_C") => (Concuss, "concuss_level"),
        ("Target", "GameObject_RemovableObject_GumshoeTrackingDart_C") => (Reveal, "tracking_dart"),
        ("Target", "GameObject_Hunter_E_Drone_RevealDart_C") => (Reveal, "reveal_dart"),
        ("Target", "NetTossRemovableDebuff_C") => (Other, "net_toss"),
        ("Active Tether", "Actor_FishingHook_C") => (Other, "active_tether"),
        ("Has Succesfully Hit", "Patch_Deadeye_E_Slow_Large_C") => (Slow, "slow_field_hit"),
        _ => return None,
    };
    let mut p = Pending::new(ordinal, at, category, label);
    p.event.source_class = Some(class.into());
    let live = actors.class_at(row)?;
    if category == Concuss {
        let object = at.object_net_guid?;
        if schema.guid(object) != Some(("Comp_Actor_Concussable", Some(actor))) {
            return None;
        }
        let Value::F64(level) = update.value else {
            return None;
        };
        p.event.target_actor_guid = Some(actor);
        p.event.magnitude = Some(level);
        p.phase(
            Window::Concuss(actor, object),
            if level > 0. {
                StatusPhase::Start
            } else {
                StatusPhase::End
            },
        );
    } else {
        if live != class {
            return None;
        }
        p.event.source_actor_guid = Some(actor);
        match update.value {
            Value::NetGuid(id) if name == "Target" && id != 0 => {
                p.event.target_actor_guid = Some(id)
            }
            Value::NetGuid(id) if name == "Active Tether" && id != 0 => {}
            Value::Flag(true) => {}
            _ => return None,
        }
    }
    Some(p)
}
