#![forbid(unsafe_code)]

//! Opt-in runtime tunings, game rules and match modifiers. A setting says
//! nothing about the match queue. All indices are physical write indices.
//! Main observations and checkpoints have independent actor lifetimes.
//!
//! [Builder::requirements] requests the complete RPC and tuning routes and
//! includes checkpoints. Use [read_checkpoint] for one indexed snapshot.
//! Retain the [Observation] when a value is refused.
//! Treat replay-supplied tag, class and localized text as private input.

mod modifiers;
mod tunings;

use crate::support::stream::capture::{self, Extract, Packet};
pub use modifiers::{Argument, Change, Enablement, Flag, Modifier, Notification};
use vrf_data::Scope;
pub use vrf_decode::wire::AbilityTuning;
use vrf_decode::wire::{Route, health::field_float, reflection::Rule};
use vrf_records::FieldRecord;

capture::reader!();

const TUNING: u32 = 1_374_206_702;
const RADIUS: u32 = 3_152_283_665;
const RULES: u32 = 2_281_685_007;
const TOGGLES: u32 = 1_274_837_508;
const CONFIG: u32 = 413_142_538;
const ENABLED: u32 = 2_834_432_806;

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Value {
    /// Resolved tags and all six raw members, retaining sparse array indices.
    AbilityTunings(Array<AbilityTuning>),
    RuntimeRadius(f32),
    /// A code is retained as transmitted, including zero.
    GameRuleBoolValues(Array<u8>),
    GameFeatureToggleValues(Array<u8>),
    /// The static index differs from the live field handle.
    GameFeatureFloatConfig {
        index: u32,
        value: f32,
    },
    Flag {
        flag: Flag,
        value: bool,
    },
    EnabledForPlayerList {
        modifier: Modifier,
        players: Array<Enablement>,
    },
    Notification(Notification),
    ModifierArgument {
        modifier: Modifier,
        argument: Argument,
    },
}

impl Extract for Value {
    const ROUTES: &'static [Route] = &[Route::AbilityTunings, Route::DeclaredRpc];

    fn field(packet: &Packet<'_>, index: usize) -> Option<(&'static str, Result<Self, Refusal>)> {
        let row = &packet.rows.fields[index];
        let name = match row.compatible_checksum {
            Some(TUNING) => "ReplicatedAbilityTunings",
            Some(RADIUS) => "RuntimeRadius",
            Some(RULES) => "GameRuleBoolValues",
            Some(TOGGLES) => "GameFeatureToggleValues",
            Some(CONFIG) => "GameFeatureFloatConfigValues",
            Some(ENABLED) => "EnabledForPlayerList",
            crc => {
                let Some(flag) = crc.and_then(Flag::from_crc) else {
                    return modifiers::notification(packet, index);
                };
                return Some((flag.name(), flag.read(packet, row)));
            }
        };
        let result = if row.field_name.as_deref() != Some(name)
            || packet.rows.schema.declaration(row).is_none()
        {
            Err(Refusal::Declaration)
        } else {
            match row.compatible_checksum? {
                TUNING => tunings::read(packet, index),
                RADIUS => radius(packet, row),
                ENABLED => modifiers::players(packet, row),
                _ => rule(packet, row),
            }
        };
        Some((name, result))
    }
}

fn radius(packet: &Packet<'_>, row: &FieldRecord) -> Result<Value, Refusal> {
    if packet.scope != Scope::Main {
        return Err(Refusal::Scope);
    }
    if row.group_path.as_ref() != "/Script/ShooterGame.AbilityRadiusComponent"
        || row.handle != 2
        || packet.rows.schema.slot_count(&row.group_path) != Some(4)
        || packet.actors.class_at(row).is_none()
    {
        return Err(Refusal::Receiver);
    }
    packet.component(row, "AbilityRadius")?;
    Ok(Value::RuntimeRadius(
        field_float(row).map_err(|_| Refusal::Payload)?,
    ))
}

fn rule(packet: &Packet<'_>, row: &FieldRecord) -> Result<Value, Refusal> {
    // The placed feature owner can be registered without a dynamic open.
    if row.group_path.as_ref() != "/Script/ShooterGame.GameFeatureTogglesComponent"
        || (row.actor_net_guid & 1 != 0 && packet.rows.schema.guid(row.actor_net_guid).is_none())
        || (row.actor_net_guid & 1 == 0 && packet.actors.class_at(row).is_none())
    {
        return Err(Refusal::Receiver);
    }
    packet.component(row, "GameFeatureTogglesComponent")?;
    if row.compatible_checksum == Some(CONFIG) {
        let (index, value) = packet
            .scalar(row)?
            .feature_float()
            .ok_or(Refusal::Payload)?;
        return Ok(Value::GameFeatureFloatConfig { index, value });
    }
    let update = packet.array(row)?;
    let mut edits = Vec::with_capacity(update.delta.edits.len());
    for (i, rule) in update.match_rules().ok_or(Refusal::Declaration)? {
        let code = match rule {
            Rule::GameRule(code) | Rule::Feature(code) => code,
            _ => return Err(Refusal::Payload),
        };
        edits.push((i, code));
    }
    if edits.len() != update.delta.edits.len() {
        return Err(Refusal::Payload);
    }
    let array = Array {
        capacity: update.delta.capacity,
        edits,
    };
    Ok(if row.compatible_checksum == Some(RULES) {
        Value::GameRuleBoolValues(array)
    } else {
        Value::GameFeatureToggleValues(array)
    })
}
