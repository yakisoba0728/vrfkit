#![forbid(unsafe_code)]

use super::{
    Error,
    StatusCategory::*,
    StatusPhase::*,
    timeline::{Pending, Window},
};
use crate::{RecordProvenance, effects, health};
use vrf_records::FxHashMap;

pub(super) fn health(history: &health::History, out: &mut Vec<Pending>) {
    let mut links = history.links().iter().peekable();
    for (i, call) in history.calls().iter().enumerate() {
        let link = links.next_if(|l| l.call == i);
        let at = call.source;
        let actor = at.actor_net_guid;
        let Some(update) = call.update() else {
            continue;
        };
        let mut healing = match update {
            health::Update::Heal(h) => Some((Heal, "heal", h.heal_taken, h.event_instigator_pawn)),
            health::Update::OverhealDecay(d) => Some((
                Overheal,
                "overheal_decay",
                d.decay_applied,
                Some(d.event_instigator_pawn),
            )),
            _ => None,
        };
        for b in &history.balances()[call.balances.clone()] {
            if b.section_outer_net_guid != Some(actor) || b.repeated_reference {
                continue;
            }
            let (
                Some(
                    section @ ("OverhealDamageSection"
                    | "DamageSection_Vampire_Q_BloodArmor"
                    | "DamageSection_Smonk_4_TempHealth"),
                ),
                life,
            ) = (b.section_path.as_deref(), b.section.life_result)
            else {
                continue;
            };
            if let Some((category, label, _, _)) = &mut healing {
                if *category == Heal {
                    *category = Overheal;
                    *label = "overheal";
                }
            }
            let previous = b
                .previous
                .map(|index| history.balances()[index].section.life_result);
            if previous == Some(life) || (previous.is_none() && life == 0.) {
                continue;
            }
            let label = match section {
                "DamageSection_Vampire_Q_BloodArmor" => "blood_armor",
                "DamageSection_Smonk_4_TempHealth" => "temporary_health_level",
                _ => "overheal_level",
            };
            let mut p = Pending::new(call.fields.start, at, Overheal, label);
            p.event.target_actor_guid = Some(actor);
            p.event.source_class = Some(section.into());
            p.event.magnitude = Some(f64::from(life));
            let phase = if life <= 0. {
                End
            } else if previous.is_some_and(|v| v > 0.) {
                Update
            } else {
                Start
            };
            p.phase(Window::Overheal(actor, b.section.component_net_guid), phase);
            if let Some((_, _, _, pawn)) = healing {
                p.event.source_actor_guid = pawn.filter(|&v| v != 0);
            }
            out.push(p);
        }
        if let Some((category, label, amount, pawn)) = healing {
            let mut p = Pending::new(call.fields.start, at, category, label);
            p.event.target_actor_guid = Some(actor);
            p.event.source_actor_guid = pawn.filter(|&id| id != 0);
            p.event.magnitude = Some(f64::from(amount));
            p.event.source_class = link
                .and_then(|l| l.origin.as_ref())
                .and_then(|o| o.ability_class())
                .map(|c| c.path.to_owned());
            out.push(p);
        }
    }
}

fn position(life: &effects::Lifetime, at: effects::Position) -> RecordProvenance {
    RecordProvenance {
        packet_id: at.packet_id,
        time_ms: at.time_ms,
        channel_index: at.channel_index,
        actor_net_guid: life.actor_net_guid,
        object_net_guid: Some(life.object_net_guid),
    }
}

// Prefer an explicitly named movement modifier. A lone evaluated
// magnitude is unambiguous. Do not pick arbitrary entries from a vector.
pub(super) fn magnitude(item: &vrf_decode::wire::ActiveGameplayEffect) -> Option<f64> {
    let movement = crate::projection::one(
        item.modified_attributes
            .iter()
            .filter(|a| a.name == "MovementSlow")
            .map(|a| a.total_magnitude),
    );
    movement
        .or(match item.evaluated_magnitudes.as_slice() {
            [v] => Some(*v),
            _ => None,
        })
        .map(f64::from)
        .filter(|v| v.is_finite())
}

fn reveal_credit(
    actors: &crate::actors::Actors,
    at: RecordProvenance,
    change: &effects::Change,
) -> Option<&'static str> {
    use crate::classes::{self, Agent, Slot};
    let ability = [
        change.context.associated_net_guid,
        change.context.causer_net_guid,
    ]
    .into_iter()
    .flatten()
    .find_map(|id| {
        let actor = actors.get(id).filter(|a| a.active(at))?;
        classes::lookup(&actor.class)?.ability
    })?;
    Some(match (ability.agent, ability.slot) {
        (Agent::Hunter, Slot::Ability2) => "recon_bolt_assist",
        (Agent::Hunter, Slot::Grenade) => "drone_dart_assist",
        (Agent::Gumshoe, Slot::Ultimate) => "interrogation_assist",
        (Agent::Gumshoe, Slot::Grenade) => "tripwire_assist",
        (Agent::Gumshoe, Slot::Ability2) => "camera_dart_assist",
        _ => return None,
    })
}

pub(super) fn effects(
    actors: &crate::actors::Actors,
    history: &effects::History,
    magnitudes: &[Option<f64>],
    out: &mut Vec<Pending>,
) -> Result<(), Error> {
    let changes = history.changes().ok_or(Error::Incomplete)?;
    if changes.len() != magnitudes.len() {
        return Err(Error::Incomplete);
    }
    let mut sources = FxHashMap::default();
    for (change, &magnitude) in changes.iter().zip(magnitudes) {
        let life = &history.lifetimes()[change.lifetime];
        let Some((category, label)) = classify(&life.definition_path) else {
            continue;
        };
        let at = position(life, change.at);
        let mut p = Pending::new(change.at.row_ordinal, at, category, label);
        p.event.target_actor_guid = Some(life.actor_net_guid);
        p.event.source_actor_guid = change
            .context
            .source_net_guid
            .or(change.context.causer_net_guid)
            .filter(|&id| id != 0);
        p.event.source_class = Some(life.definition_path.to_string());
        p.event.magnitude = magnitude;
        // Sova sonar and Cypher interrogation also replicate reveal
        // credit. Its expiry is not the end of the target's visibility.
        if label == "reveal_assist" || label == "recently_revealed" {
            if label == "reveal_assist" {
                p.event.kind_label = reveal_credit(actors, at, change).unwrap_or(label);
            }
            out.push(p);
            continue;
        }
        let first = sources
            .insert(change.lifetime, p.event.source_actor_guid)
            .is_none();
        p.phase(
            Window::Effect(change.lifetime),
            if first { Start } else { Update },
        );
        out.push(p);
    }
    for (i, end) in history.deletions() {
        let life = &history.lifetimes()[i];
        let Some((category, label)) = classify(&life.definition_path) else {
            continue;
        };
        let Some(&source) = sources.get(&i) else {
            continue;
        };
        let mut p = Pending::new(end.row_ordinal, position(life, end), category, label);
        p.event.target_actor_guid = Some(life.actor_net_guid);
        p.event.source_actor_guid = source;
        p.event.source_class = Some(life.definition_path.to_string());
        p.phase(Window::Effect(i), End);
        out.push(p);
    }
    Ok(())
}

// Match the exported default object exactly. Assist tails, cast windups,
// danger warnings and visual triggers do not establish active effects.
fn classify(path: &str) -> Option<(super::StatusCategory, &'static str)> {
    let name = path.strip_prefix("Default__")?.strip_suffix("_C")?;
    Some(match name {
        "Buff_Global_Concuss" => (Concuss, "concuss"),
        "Debuff_Sprinter_SphereShock" => (Concuss, "sphere_shock"),
        "Buff_Cashew_4_Suppression"
        | "Debuff_Suppression"
        | "Debuff_Grenadier_C_SuppressionLong"
        | "Debuff_Grenadier_X_Suppression" => (Suppress, "suppress"),
        "Buff_Pandemic_Decay"
        | "Buff_BountyHunter_Q_Decay"
        | "Buff_BountyHunter_X_Decay"
        | "Buff_Pine_Q_Decay"
        | "Buff_Smonk_Q_Decay" => (Decay, "decay"),
        "Buff_Pandemic_Acid_Fragile"
        | "Buff_Pandemic_Acid_Fragile_Tail"
        | "Buff_Sequoia_Q_Fragile"
        | "Buff_Killjoy_Q_Alarmbot_Fragile"
        | "Buff_Rift_4_Blackhole_Fragile" => (Vulnerable, "vulnerable"),
        "Buff_Guide_X_MovementSlow"
        | "Buff_Iris_X_SonicWave_Slow"
        | "Debuff_Mage_Q_Slow"
        | "Debuff_Mage_Slow"
        | "Debuff_Mage_Slow_Child_Infinite"
        | "Debuff_Thorne_SlowField"
        | "Debuff_Deadeye_SuppressionSlow"
        | "Debuff_Nox_BarbedWire" => (Slow, "slow"),
        "Buff_Terra_C_TimeSlowGrenade_Slow" | "Buff_Terra_X_DelayedBeam_Slow" => {
            (Slow, "time_slow")
        }
        "Buff_Guide_X_DashSlow" => (Slow, "dash_slow"),
        "Buff_Netted" => (Slow, "netted"),
        "Buff_Aggrobot_X_RollyDetain" | "Buff_Killjoy_X_ShockwaveFinal" => (Detain, "detain"),
        "Buff_Gumshoe_RecentlyRevealed" => (Reveal, "recently_revealed"),
        "Buff_Assist_Reveal" => (Reveal, "reveal_assist"),
        "Buff_Global_MapRevealed" => (Reveal, "map_revealed"),
        "Buff_Hunter_E_LockedOn" => (Reveal, "locked_on"),
        "Buff_Hunter_Ult_Revealed" | "Buff_BountyHunter_E_LoSReveal" => (Reveal, "reveal"),
        "Buff_BountyHunter_E_LeaveTrail" | "Buff_BountyHunter_X_LeaveTrail" => (Reveal, "trail"),
        "Buff_Iris_Harmonize_Empower" => (Stim, "empower"),
        "Buff_Global_Stim"
        | "Buff_GrenadierEmpowered"
        | "Buff_Sarge_E_SpeedStim"
        | "Buff_Sarge_E_SpeedStim_Child_Tail"
        | "Buff_Smonk_C_SpeedStim_NoVisuals"
        | "Buff_Terra_X_DelayedBeam_SelfStim" => (Stim, "stim"),
        "Buff_Vampire_X_Frenzy" => (Stim, "empress"),
        "Buff_Smonk_C_Haste" => (Stim, "haste"),
        "Buff_Thumper_HealOverTime"
        | "Buff_Overheal_Healing"
        | "Buff_Thorne_Q_AllyHeal_v2"
        | "Buff_Thorne_Q_SelfHeal_v2"
        | "Buff_Guide_4_Heal"
        | "Buff_Vampire_Q_Heal_Healing"
        | "Buff_Pine_X_SelfBuffHoTVers"
        | "Buff_Phoenix_4_HealingFire_Production"
        | "Buff_Phoenix_Q_HealingFire_Production" => (Heal, "healing"),
        "Buff_Overheal_Overhealing" => (Overheal, "overhealing"),
        "Buff_Overheal_Sustain" => (Overheal, "overheal_sustain"),
        "Buff_Smonk_4_TempHealth" => (Overheal, "temporary_health_buff"),
        "Buff_PlasmaArmor_Regening" => (RegenShield, "regen_effect"),
        "Buff_GumShoe_E_Chained" | "Buff_GumShoe_4_Chained" => (Other, "tether"),
        "Buff_Gumshoe_TripWire_Zapped" => (Other, "tripwire_zap"),
        "Buff_Paprika_X_BigLevitate" => (Other, "levitate"),
        "Buff_Iris_X_SonicWave_Deafen" | "Buff_BountyHunter_Deafen" | "Buff_Pine_Q_Deafen" => {
            (Other, "deafen")
        }
        "Buff_BountyHunter_Q_Paranoia_TetherGrenade" => (Other, "paranoia_tether"),
        "Buff_Breach_X_Knockup" => (Other, "knockup"),
        "Buff_Nox_X_Jammed" => (Other, "jammed"),
        "Buff_Nox_PreventFire" => (Other, "prevent_fire"),
        "Buff_Sequoia_E_Invulnerability" => (Other, "shield_protection"),
        "Buff_Pine_X_SelfBuff_Immunity" => (Other, "immunity"),
        "Buff_Vampire_E_Escaped_InvisAndInvuln"
        | "Buff_Vampire_E_Escaped_InvulnOnly"
        | "Buff_Stealth_Invulnerable" => (Other, "invulnerable"),
        "Buff_Thorne_X_ResurrectingPlayer_Invulnerability_Production"
        | "Buff_Resurrect_OneFrameDurationInvincible" => (Other, "revive_protection"),
        "Buff_Downed_DeathResist" => (Other, "death_resist"),
        "Buff_Grenadier_PoweredDown" => (Other, "powered_down"),
        "Debuff_GrievousWounds" => (Other, "grievous_wounds"),
        "Buff_Clay_E_IncreasedTagging" | "Buff_BountyHunter_4_IncreasedTagging" => {
            (Other, "increased_tagging")
        }
        "Debuff_Rift_4_Blackhole_JumpReduction" => (Other, "jump_reduction"),
        "Buff_Pine_4_Immobile" => (Other, "immobile"),
        _ => return None,
    })
}
