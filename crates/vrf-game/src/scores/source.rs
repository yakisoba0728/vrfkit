#![forbid(unsafe_code)]

//! Build-sensitive field keys. Recognize both names and handles before
//! validating so that a changed declaration is rejected instead of skipped.
use super::{Counter, Suppression};
use crate::{classes::Agent, groups::player_state, identity::spawn_slot};
use vrf_decode::{reset_pose, wire::health::Damage};
use vrf_records::{FieldRecord, PacketSchema};

pub(super) const TEAM: &str = "/Script/ShooterGame.BombTeamComponent";
pub(super) const SCORE: &str = "/Script/ShooterGame.PlayerScoreComponent";
pub(super) const COUNTERS: &str = "/Script/ShooterGame.BasicCombatStatsComponent";
pub(super) const BASIC: &str = "BasicCombatStatsComponent";
const AWAY: &str = "/Script/ShooterGame.RoundBasedAFKDetectionComponent";
const PERCENTAGE: &str = "/Game/GameModes/Components/Comp_AFKDetection_RoundPercentage.Comp_AFKDetection_RoundPercentage_C";

#[derive(Clone, Copy, Default)]
pub(super) struct Layout {
    pub spawn: u32,
    pub reset: u32,
    pointer: u32,
    team: u32,
}

pub(super) type Key = (u32, &'static str, u32);
const ASSIGNMENTS: [Key; 3] = [
    (2, "AggregateKills", 1_809_942_570),
    (3, "AggregateDeaths", 2_265_733_878),
    (4, "AggregateAssists", 4_072_814_933),
];

impl Layout {
    pub fn new(branch: &str) -> Option<Self> {
        let version = vrf_decode::measured_version(branch)?;
        let spawn = spawn_slot(version);
        let reset = reset_pose::Layout::for_branch(branch)?.function_handle();
        Some(Self {
            spawn,
            reset,
            pointer: if spawn == 198 { 37 } else { 34 },
            team: if matches!(version, "12.10" | "12.11") {
                3
            } else {
                2
            },
        })
    }

    pub fn property(self, row: &FieldRecord) -> Option<Key> {
        let name = row.field_name.as_deref().unwrap_or_default();
        let candidate = |&(slot, field, _): &Key| row.handle == slot || name == field;
        let key = match row.group_path.as_ref() {
            TEAM => (self.team, "241", 965_928_656),
            AWAY | PERCENTAGE => (2, "bIsPenalizedForBeingAway", 3_910_849_007),
            SCORE => (2, "Score", 2_734_335_126),
            COUNTERS => return ASSIGNMENTS.into_iter().find(candidate),
            path if (row.handle == self.pointer || name == "PlayerScoreComponent")
                && player_state(path) =>
            {
                (self.pointer, "PlayerScoreComponent", 2_775_027_286)
            }
            _ => return None,
        };
        candidate(&key).then_some(key)
    }
}

pub(super) fn kda(slot: u32) -> Option<Counter> {
    match slot {
        2 => Some(Counter::Kills),
        3 => Some(Counter::Deaths),
        4 => Some(Counter::Assists),
        _ => None,
    }
}

pub(super) fn owned(schema: PacketSchema<'_>, state: u32, id: u32, name: &str) -> bool {
    id != 0 && id != state && id & 1 == 0 && schema.guid(id) == Some((name, Some(state)))
}

pub(super) fn exceptions(
    schema: PacketSchema<'_>,
    class: &str,
    hit: &Damage,
) -> Option<(Option<Suppression>, bool)> {
    let mut explosion = false;
    if hit.damage_type != 0 {
        let (name, Some(parent)) = schema.guid(hit.damage_type)? else {
            return None;
        };
        let (package, None) = schema.guid(parent)? else {
            return None;
        };
        if parent & hit.damage_type & 1 == 0 {
            return None;
        }
        match name {
            "DmgType_FallDamage_C" => {
                return (package == "/Game/DamageTypesShared/DmgType_FallDamage")
                    .then_some((Some(Suppression::FallDamage), false));
            }
            "DmgType_ObjectiveBombPlantExplosion_C" => {
                if !matches!(
                    package,
                    "/Game/DmgType_ObjectiveBombPlantExplosion"
                        | "/Game/GameModes/Bomb/DmgType_ObjectiveBombPlantExplosion"
                ) {
                    return None;
                }
                explosion = true;
            }
            _ => {}
        }
    }
    if class == Agent::Grenadier.character_class() {
        if let Some([_, .., health, extra]) = hit.life_changes.as_deref() {
            if extra.delta_life < 0.0 && schema.guid(extra.component_net_guid).is_none() {
                return owned(
                    schema,
                    hit.character,
                    health.component_net_guid,
                    "HealthDamageSection",
                )
                .then_some((Some(Suppression::GrenadierAuxiliarySection), explosion));
            }
        }
    }
    Some((None, explosion))
}
