#![forbid(unsafe_code)]

use super::{
    ActorReference, BTreeMap, DAMAGE, FieldRecord, Part, Projection, RecordProvenance, actor,
    batches, split_index,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum DamageKind {
    Point,
    Base,
}

#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct LifeChange {
    pub index: usize,
    pub changed_component: Option<ActorReference>,
    pub life_result: Option<f64>,
    pub delta_life: Option<f64>,
    pub alive_after_change: Option<bool>,
}

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct DamageEvent {
    pub source: RecordProvenance,
    pub kind: DamageKind,
    pub damage_taken: Option<f64>,
    pub damage_dealt: Option<f64>,
    pub character: Option<ActorReference>,
    pub event_instigator: Option<ActorReference>,
    pub event_instigator_pawn: Option<ActorReference>,
    pub damager_player_state: Option<ActorReference>,
    pub kill_credit_player_state: Option<ActorReference>,
    pub damage_causer: Option<ActorReference>,
    pub equippable_used: Option<ActorReference>,
    pub killed_target: Option<bool>,
    pub alive_after_damage: Option<bool>,
    pub wall_penetration: Option<bool>,
    pub damaged_bone: Option<String>,
    pub life_changes: Vec<LifeChange>,
}

pub fn damage_events(fields: &[FieldRecord]) -> Projection<DamageEvent> {
    let mut out = Projection::default();
    let families = [
        "MulticastNotifyDamage_Point.",
        "MulticastNotifyDamage_Base.",
    ];
    batches(fields, DAMAGE, &families, |i, rows, refused| {
        if refused {
            out.refused += 1;
        } else {
            out.append(project([DamageKind::Point, DamageKind::Base][i], rows));
        }
    });
    out
}

fn project(kind: DamageKind, rows: &[Part<'_>]) -> Option<DamageEvent> {
    let mut changes = BTreeMap::new();
    let mut damage = DamageEvent {
        source: RecordProvenance::of(rows.first()?.1),
        kind,
        damage_taken: None,
        damage_dealt: None,
        character: None,
        event_instigator: None,
        event_instigator_pawn: None,
        damager_player_state: None,
        kill_credit_player_state: None,
        damage_causer: None,
        equippable_used: None,
        killed_target: None,
        alive_after_damage: None,
        wall_penetration: None,
        damaged_bone: None,
        life_changes: Vec::new(),
    };
    for &(key, value) in rows {
        match key {
            "Character" => damage.character = Some(actor(value)?),
            "DamageCauser" => damage.damage_causer = Some(actor(value)?),
            "DamagerPlayerState" => damage.damager_player_state = Some(actor(value)?),
            "KillCreditPlayerState" => damage.kill_credit_player_state = Some(actor(value)?),
            "EventInstigator" => damage.event_instigator = Some(actor(value)?),
            "EventInstigatorPawn" => damage.event_instigator_pawn = Some(actor(value)?),
            "EquippableUsed" => damage.equippable_used = Some(actor(value)?),
            "DamageTaken" => damage.damage_taken = Some(value.value_f64()?),
            "DamageDealt" => damage.damage_dealt = Some(value.value_f64()?),
            "DamagedBone" => damage.damaged_bone = Some(value.value_str()?.into()),
            "bIsWallPenetration" => damage.wall_penetration = Some(value.value_bool()?),
            "bAliveAfterDamage" => damage.alive_after_damage = Some(value.value_bool()?),
            "bDamageKilledTarget" => damage.killed_target = Some(value.value_bool()?),
            _ => {
                let Some((index, name)) =
                    key.strip_prefix("LifeChangeEvents").and_then(split_index)
                else {
                    continue;
                };
                let slot = changes.entry(index);
                let change = move || {
                    slot.or_insert_with(|| LifeChange {
                        index,
                        ..Default::default()
                    })
                };
                match name {
                    "DeltaLife" => change().delta_life = Some(value.value_f64()?),
                    "LifeResult" => change().life_result = Some(value.value_f64()?),
                    "ChangedComponent" => change().changed_component = Some(actor(value)?),
                    "bAliveAfterChange" => change().alive_after_change = Some(value.value_bool()?),
                    _ => {}
                }
            }
        }
    }
    damage.life_changes.extend(changes.into_values());
    Some(damage)
}
