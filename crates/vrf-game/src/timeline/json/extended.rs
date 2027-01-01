#![forbid(unsafe_code)]

//! Explicit v2 payloads. Field names come from static declarations, replay
//! references are local numbers and arbitrary replay text is never serialized.

use super::{Label, Opt, Point, ascii, finite};
use crate::{
    RecordProvenance,
    counters::Position,
    interactions, loadout_state, melee, performance, physics_forces, random_state, recognition,
    regions, rules_tuning, saved_state,
    timeline::{RuleChange, RuleObservation, RuleValue},
    world_clock,
};
use std::fmt::Write;

macro_rules! fields {
    ($out:ident, $($key:ident = $value:expr),+ $(,)?) => {
        write!($out, concat!($( ",\"", stringify!($key), "\":{}", )+), $($value),+).unwrap()
    };
}

fn start(out: &mut String, source: RecordProvenance, ordinal: u64) {
    write!(out, "{{\"field_row_ordinal\":{ordinal}").unwrap();
    fields!(
        out,
        actor = source.actor_net_guid,
        object = Opt(source.object_net_guid)
    );
}

fn position(out: &mut String, at: Position) {
    start(out, at.source, at.field_row_ordinal);
}

pub(super) fn region(out: &mut String, r: &regions::Observation) {
    start(out, r.source, r.field_row_ordinal);
    fields!(
        out,
        kind = Label(r.kind),
        round = Opt(r.round_number),
        player = Opt(r.player_state_ref),
        region = r.region_ref
    );
    out.push('}');
}

pub(super) fn melee(out: &mut String, r: &melee::Impact) {
    start(out, r.source, r.field_row_ordinal);
    fields!(
        out,
        round = Opt(r.round_number),
        attacker = Opt(r.attacker_player_state_ref),
        victim = Opt(r.victim_player_state_ref),
        backstab = Opt(r.was_backstab),
        bone_present = r.bone_present,
        hit_actor = r.hit.actor_net_guid,
        impact_point = Point(r.hit.impact_point().map(f64::from))
    );
    out.push('}');
}

pub(super) fn performance(out: &mut String, r: &performance::Observation) {
    use performance::Reading::*;
    start(out, r.source, r.field_row_ordinal);
    match r.reading {
        Ping {
            player_state_ref,
            raw,
        } => fields!(out, player = player_state_ref, raw_ping = raw),
        ServerFrameTimeMs(v) => fields!(out, server_frame_time_ms = finite(Some(v))),
        NetServerMaxTickRate(v) => fields!(out, net_server_max_tick_rate = v),
        FixedMoveTimeStepsPerSecond(v) => fields!(out, fixed_move_time_steps_per_second = v),
        PerformanceInstabilityTrackingEnabled(v) => fields!(out, instability_tracking_enabled = v),
    }
    out.push('}');
}

pub(super) fn rule(out: &mut String, r: &RuleObservation) {
    use RuleValue::*;
    position(out, r.position);
    fields!(out, field = ascii(r.field));
    match &r.value {
        Err(reason) => fields!(out, refusal = Label(reason)),
        Ok(AbilityTunings(a)) => fields!(out, capacity = a.capacity, edits = a.edits.len()),
        Ok(GameRuleBoolValues(a) | GameFeatureToggleValues(a)) => {
            fields!(out, capacity = a.capacity, edits = a.edits.len())
        }
        Ok(RuntimeRadius(v)) => fields!(out, radius = finite(Some(*v))),
        Ok(GameFeatureFloatConfig { index, value }) => {
            fields!(out, index = index, value = finite(Some(*value)))
        }
        Ok(Flag { flag, value }) => fields!(out, flag = Label(flag), value = value),
        Ok(EnabledForPlayerList { modifier, players }) => {
            fields!(
                out,
                modifier = Label(modifier),
                capacity = players.capacity,
                edits = players.edits.len()
            )
        }
        Ok(Notification {
            modifier,
            calling_player_net_guid,
            change,
        }) => {
            fields!(
                out,
                modifier = Label(modifier),
                player = calling_player_net_guid
            );
            match change {
                RuleChange::Boolean(value) => {
                    fields!(out, change = ascii("boolean"), value = Opt(*value))
                }
                RuleChange::Choice => fields!(out, change = ascii("choice")),
                RuleChange::Triggered => fields!(out, change = ascii("triggered")),
            }
        }
        Ok(ModifierArgument { modifier, argument }) => {
            fields!(out, modifier = Label(modifier));
            match argument {
                rules_tuning::Argument::CallingPlayer(id) => fields!(out, player = id),
                rules_tuning::Argument::NewValue(value) => fields!(out, value = value),
            }
        }
    }
    out.push('}');
}

pub(super) fn saved(out: &mut String, r: &saved_state::Observation) {
    use saved_state::Value::*;
    position(out, r.position);
    fields!(out, field = ascii(r.field));
    match &r.value {
        Err(reason) => fields!(out, refusal = Label(reason)),
        Ok(RoundNumber(v) | ElapsedTime(v) | NumResetsForRespawn(v)) => fields!(out, value = v),
        Ok(WillResetMoneyNextRound(v) | MatchPoint(v)) => fields!(out, value = v),
        // Snapshot identifiers never belong in the public report.
        Ok(TeamsOnMatchPoint(a) | EndRoundTeamsOnMatchPoint(a) | SavedSnapshotIds(a)) => {
            fields!(out, capacity = a.capacity, edits = a.edits.len())
        }
    }
    out.push('}');
}

pub(super) fn clock(out: &mut String, r: &world_clock::Event) {
    use world_clock::Kind::*;
    position(out, r.position);
    match &r.kind {
        TimeDilation(v) => fields!(out, time_dilation = finite(Some(*v))),
        WorldGravityZ(v) => fields!(out, world_gravity_z = finite(Some(*v))),
        SlowTimeRequests { capacity, edits } => {
            fields!(out, slow_time_requests = capacity, edits = edits.len())
        }
        ActiveSlowTimeEffects(v) => fields!(out, active_slow_time_effects = v),
        ReplicatedWorldTimeSecondsDouble(v) => fields!(out, world_time_s = finite(Some(*v))),
    }
    out.push('}');
}

pub(super) fn interaction(out: &mut String, r: &interactions::Event) {
    use interactions::{Change, Kind::*};
    position(out, r.position);
    match &r.kind {
        User(update) => {
            let kind = match update.change {
                Change::Start { .. } => "start",
                Change::Reset { .. } => "reset",
                Change::ClockRewrite => "clock_rewrite",
                Change::ChangeOnly => "change_only",
                Change::Incomplete => "incomplete",
            };
            fields!(
                out,
                change = ascii(kind),
                character = Opt(update.character),
                using_component = Opt(update.current_using_component),
                finish_type = Opt(update.use_finish_type),
                change_id = Opt(update.change_id)
            );
            if let Change::Start { target } = update.change {
                fields!(
                    out,
                    target = target.actor_net_guid,
                    target_component = target.component_net_guid
                );
            }
        }
        CurrentUsableTarget(v) => fields!(out, usable_target = v),
        AuthUsingCharacters { capacity, edits } => {
            fields!(out, using_characters = capacity, edits = edits.len())
        }
        HighestProgress(v) => fields!(out, highest_progress = finite(Some(*v))),
        UseTime(v) => fields!(out, use_time = finite(Some(*v))),
        IsUsable(v) => fields!(out, is_usable = v),
        CorpseAvailability {
            previous,
            can_be_exploited,
        } => {
            fields!(
                out,
                previous = Opt(*previous),
                can_be_exploited = can_be_exploited
            )
        }
    }
    out.push('}');
}

pub(super) fn force(out: &mut String, r: &physics_forces::Event) {
    use physics_forces::Kind::*;
    position(out, r.position);
    fields!(out, receiver = Label(r.receiver));
    match &r.kind {
        AuthActivePredictedForceModules { capacity, edits } => {
            fields!(out, predicted_modules = capacity, edits = edits.len())
        }
        NetMulticastApplyForceModule(call) => {
            fields!(
                out,
                applied_module = call.module,
                module_type = call.module_type,
                character = call.character,
                source = Opt(call.source),
                duration = finite(call.duration),
                source_location = Point(call.source_location)
            )
        }
        PostControlVelocity(v) => fields!(out, post_control_velocity = Point(*v)),
        ProjectileGravityScale(v) => fields!(out, projectile_gravity_scale = finite(Some(*v))),
        ServerTeleportTime(v) => fields!(out, server_teleport_time = finite(Some(*v))),
        ServerMovementTime(v) => fields!(out, server_movement_time = finite(Some(*v))),
        NumCollisions(v) => fields!(out, num_collisions = v),
        RequestedIgnoreActors { capacity, edits } => {
            fields!(out, ignore_actors = capacity, edits = edits.len())
        }
        SpeedAlongSpline(v) => fields!(out, speed_along_spline = finite(Some(*v))),
    }
    out.push('}');
}

pub(super) fn recognition(out: &mut String, r: &recognition::Observation) {
    use recognition::Attribution;
    position(out, r.position);
    let (player, team) = match r.attribution {
        Some(Attribution::Player {
            player_state_net_guid,
            ..
        }) => (Some(player_state_net_guid), None),
        Some(Attribution::Team { team, .. }) => (None, Some(ascii(team.as_str()))),
        None => (None, None),
    };
    fields!(
        out,
        kind = Label(r.kind),
        call_row_ordinal = Opt(r.call_row_ordinal),
        reference = r.subject_net_guid,
        player = Opt(player),
        team = Opt(team)
    );
    out.push('}');
}

pub(super) fn loadout(out: &mut String, r: &loadout_state::Write) {
    use loadout_state::Value::*;
    position(out, r.position);
    fields!(
        out,
        receiver = Label(r.receiver),
        owner = Opt(r.owner.map(|owner| owner.net_guid)),
        character = Opt(r.character_net_guid),
        player = Opt(r.player_state_net_guid),
        respawn = Opt(r.respawn.map(|respawn| respawn.number))
    );
    match r.value {
        NumDeathStreak(v) => fields!(out, death_streak = v),
        LoadoutFinalized(v) => fields!(out, loadout_finalized = v),
        StartOfRoundMoneyCache(v) => fields!(out, start_money = v),
        StartOfRoundLoadoutValueCache(v) => fields!(out, start_loadout_value = v),
        EndOfRoundBeforeRewardsMoney(v) => fields!(out, end_money_before_rewards = v),
        CurrentTemporaryCharges(v) => fields!(out, temporary_charges = v),
        ChargesBoughtThisRound(v) => fields!(out, charges_bought = v),
        MaxCharges(v) => fields!(out, max_charges = v),
        TotalChargesAllowedToPurchaseThisRound(v) => fields!(out, purchase_limit = v),
        AuthSignatureChargeAmount(v) => fields!(out, signature_charge_amount = v),
        AuthResourceAmount(v) => fields!(out, resource_amount = v),
        AuthEquipSpeed(v) => fields!(out, equip_speed = v),
        EquipSource(v) => fields!(out, equip_source = v),
    }
    out.push('}');
}

pub(super) fn random(out: &mut String, r: &random_state::Write) {
    position(out, r.position);
    fields!(out, field = Label(r.field), change = Label(r.change));
    out.push('}');
}
