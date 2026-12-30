#![forbid(unsafe_code)]

//! Count all plausible command identifiers, including conflicting typed
//! projections. Only an unambiguous command can anchor an effect.
mod argument;
mod play;
use super::recipients::{Command, Rule};
use crate::{actors::Actors, counters::Position, rpc};
use std::collections::BTreeMap;
use vrf_decode::{
    Value,
    continuous_effects::{EffectId, Layout},
    wire::health,
};
use vrf_engine::ReplayRecords;
use vrf_records::FieldRecord;

const MANAGER: &str = "/Script/ShooterGame.EffectManagerComponent_ClassNetCache";
const PARAMS: &str = "/Script/ShooterGame.EffectManagerComponent:MulticastPlayContinuousEffect";
const CONTAINER: &str = "MulticastPlayContinuousEffect.EffectContainer";
const PLAY: &str = "MulticastPlayContinuousEffect.EffectID";
const STOP: &str = "MulticastStopContinuousEffect.EffectID";
const CLIENT: &str = "MulticastPlayContinuousEffectFromClient.EffectID";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Cue {
    Blind(Rule),
    Stealth,
    Cloud,
    Phoenix,
    Sarge,
    Deadeye,
    Aggrobot,
    Thorne,
}
impl Cue {
    fn from_asset(path: &str) -> Option<Self> {
        Some(match path {
            "/Game/Characters/Killjoy/S0/Ability_Q/FXC_Killjoy_Q_StealthArmed" => Self::Stealth,
            "/Game/Characters/Pandemic/S0/Ability_4/FXC_Pandemic_GRN_Activate_and_Loop" => {
                Self::Cloud
            }
            "/Game/Characters/Phoenix/S0/Ability_4/Production/NewMolotov/FXC_Phoenix_4_Molotov_Active" => {
                Self::Phoenix
            }
            "/Game/Characters/Sarge/S0/Ability_Molotov/FXC_Sarge_Q_Active_Production" => {
                Self::Sarge
            }
            "/Game/Characters/Deadeye/S0/Ability_4/FXC_Deadeye_SlowField_Audio_3P" => Self::Deadeye,
            "/Game/Characters/AggroBot/S0/Ability_4/FXC_Aggrobot_C_PatchActive" => Self::Aggrobot,
            "/Game/Characters/Thorne/S0/Ability_4/FXC_Thorne_4_PlayerMovingInSlowField_Production" => {
                Self::Thorne
            }
            _ => Self::Blind(Rule::effect(path)?),
        })
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Anchor {
    pub point: Command,
    pub key: EffectId,
    pub cue: Cue,
    pub location: Option<[f64; 3]>,
    pub initial: bool,
    pub timestamp: Option<f32>,
    pub actor_context: Option<u32>,
    pub duration: Option<f32>,
}
#[derive(Debug, Clone, Copy)]
pub(super) struct Stop {
    pub point: Command,
    pub key: EffectId,
    pub code: Option<u8>,
}
#[derive(Default)]
pub(super) struct Candidates {
    pub plays: usize,
    pub stops: usize,
    pub initial: usize,
    pub client: usize,
    pub anchor: Option<Anchor>,
    pub commands: Vec<Stop>,
}
#[derive(Default)]
pub(super) struct Collector {
    pub effects: BTreeMap<i64, Candidates>,
    pub configs: BTreeMap<u32, Option<Rule>>,
}
impl Collector {
    fn note_id(&mut self, row: &FieldRecord) {
        let name = row.field_name.as_deref();
        if row.compatible_checksum != Some(2_340_855_891)
            && !matches!(name, Some(PLAY | STOP | CLIENT))
        {
            return;
        }
        let raw = argument::raw_id(row);
        let typed = row.value_i64().filter(|id| Some(*id) != raw);
        let manager = row.group_path.as_ref() == MANAGER;
        for id in raw.into_iter().chain(typed).filter(|&n| n > 0) {
            let set = self.effects.entry(id).or_default();
            set.plays += usize::from(name == Some(PLAY) || (manager && row.handle == 0));
            set.stops += usize::from(name == Some(STOP) || (manager && row.handle == 2));
            set.client += usize::from(name == Some(CLIENT));
        }
    }

    pub fn observe(&mut self, actors: &Actors, batch: ReplayRecords<'_>, base: u64, branch: &str) {
        let Some(layout) = Layout::for_branch(branch) else {
            return;
        };
        let schema = batch.schema;
        let cue = |id| rpc::asset(schema, id).and_then(Cue::from_asset);
        for (i, row) in batch.fields.iter().enumerate() {
            let named = row.field_name.as_deref();
            if named == Some(CONTAINER) && row.group_path.as_ref() == MANAGER {
                let Some(effect) = health::field_guid(row).ok().and_then(cue) else {
                    continue;
                };
                let rest = &batch.fields[i + 1..];
                let len = rest
                    .iter()
                    .take_while(|r| {
                        r.field_name.as_deref().is_some_and(|n| {
                            n.starts_with("MulticastPlayContinuousEffect.") && n != CONTAINER
                        })
                    })
                    .count();
                if let Some(anchor) = play::parse(
                    actors,
                    schema,
                    &batch.fields[i..=i + len],
                    base + i as u64,
                    layout,
                    effect,
                ) {
                    self.effects.entry(anchor.key.effect_id).or_default().anchor = Some(anchor);
                }
            }
            self.note_id(row);
        }
        for observation in batch.wire_values.unwrap_or_default() {
            let Ok(value) = &observation.value else {
                continue;
            };
            let Some(row) = batch.fields.get(observation.fields.start) else {
                continue;
            };
            let first = Position::new(row, base + observation.fields.start as u64);
            let last_row =
                first.field_row_ordinal + observation.fields.len().saturating_sub(1) as u64;
            let point = Command {
                first,
                last_row,
                movement_time: None,
                difference_ticks: None,
            };
            match value {
                Value::ActiveBlinds(delta) => {
                    for config in delta.writes.iter().filter_map(|w| w.blind_config_net_guid) {
                        let rule = rpc::asset(schema, config).and_then(Rule::config);
                        let stored = self.configs.entry(config).or_insert(rule);
                        if *stored != rule {
                            *stored = None;
                        }
                    }
                }
                Value::EffectStop(stop) if actors.class_at(row).is_some() => {
                    let key = EffectId {
                        effect_id: stop.effect_id,
                        source_id: stop.source_id,
                        local: stop.local,
                        transient: stop.transient,
                    };
                    let point = Command {
                        movement_time: stop.stop_movement_time,
                        ..point
                    };
                    self.effects
                        .entry(key.effect_id)
                        .or_default()
                        .commands
                        .push(Stop {
                            point,
                            key,
                            code: stop.stop_effect_type,
                        });
                }
                Value::ActiveEffects(values) => {
                    for v in values {
                        let entry = self.effects.entry(v.effect_id).or_default();
                        entry.initial += 1;
                        if actors.class_at(row).is_none() {
                            continue;
                        }
                        let Some(cue) = cue(v.effect_type_net_guid) else {
                            continue;
                        };
                        let (Some(source_id), Some(local), Some(transient)) =
                            (v.source_id, v.local, v.transient)
                        else {
                            continue;
                        };
                        let key = EffectId {
                            effect_id: v.effect_id,
                            source_id,
                            local,
                            transient,
                        };
                        entry.anchor = Some(Anchor {
                            point,
                            key,
                            cue,
                            location: None,
                            initial: true,
                            timestamp: Some(v.start_time_stamp),
                            actor_context: argument::tagged(
                                schema,
                                v.objects.as_deref(),
                                "FXC.EffectContext",
                            ),
                            duration: argument::tagged(schema, v.floats.as_deref(), "FXC.Duration"),
                        });
                    }
                }
                _ => {}
            }
        }
    }
}
