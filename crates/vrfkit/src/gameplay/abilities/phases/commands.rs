//! Unique, independently scoped EffectManager operations. Preserve a
//! competing identity even if the rest of that call failed validation.
mod argument;
use super::recipients::{Command, Rule};
use crate::{
    FieldRecord, PacketSchema, ReplayRecords,
    gameplay::{actors::Actors, counters::Position, review::rpc},
    wire::{EffectSource, Value, health},
};
use argument::Pair;
use std::collections::BTreeMap;
use vrf_decode::continuous_effects::Layout;

const MANAGER: &str = "/Script/ShooterGame.EffectManagerComponent_ClassNetCache";
const PARAMS: &str = "/Script/ShooterGame.EffectManagerComponent:MulticastPlayContinuousEffect";
const PLAY: &str = "MulticastPlayContinuousEffect";
const CONTAINER: &str = "MulticastPlayContinuousEffect.EffectContainer";
const ID: &str = "MulticastPlayContinuousEffect.EffectID";
const STOP_ID: &str = "MulticastStopContinuousEffect.EffectID";
const CLIENT_ID: &str = "MulticastPlayContinuousEffectFromClient.EffectID";

pub(super) fn asset(s: PacketSchema<'_>, id: u32) -> Option<&str> {
    let (name, Some(parent)) = s.guid(id)? else {
        return None;
    };
    let (package, None) = s.guid(parent)? else {
        return None;
    };
    (id & 1 == 1
        && parent & 1 == 1
        && package.starts_with("/Game/")
        && package.rsplit('/').next()? == name.strip_suffix("_C")?)
    .then_some(package)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
    fn named(path: &str) -> Option<Self> {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Identity {
    pub id: i64,
    pub source: EffectSource,
    pub local: bool,
    pub transient: bool,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Anchor {
    pub point: Command,
    pub key: Identity,
    pub cue: Cue,
    pub location: Option<[f64; 3]>,
    pub initial: bool,
    pub timestamp: Option<f32>,
    pub actor_context: Option<u32>,
    pub duration: Option<f32>,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Stop {
    pub point: Command,
    pub key: Identity,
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
    pub fn observe(&mut self, actors: &Actors, batch: ReplayRecords<'_>, first: u64, branch: &str) {
        let Some(layout) = Layout::for_branch(branch) else {
            return;
        };
        let rows = batch.fields;
        for (i, f) in rows.iter().enumerate() {
            let name = f.field_name.as_deref();
            if name == Some(CONTAINER) && f.group_path.as_ref() == MANAGER {
                let Some(cue) = health::field_guid(f)
                    .ok()
                    .and_then(|id| asset(batch.schema, id))
                    .and_then(Cue::named)
                else {
                    continue;
                };
                let mut end = i + 1;
                while end < rows.len()
                    && rows[end].field_name.as_deref().is_some_and(|n| {
                        n.starts_with("MulticastPlayContinuousEffect.") && n != CONTAINER
                    })
                {
                    end += 1;
                }
                if let Some(anchor) = play(
                    actors,
                    batch.schema,
                    &rows[i..end],
                    first + i as u64,
                    layout,
                    cue,
                ) {
                    self.effects.entry(anchor.key.id).or_default().anchor = Some(anchor);
                }
            }
            if f.compatible_checksum != Some(2340855891)
                && !matches!(name, Some(ID | STOP_ID | CLIENT_ID))
            {
                continue;
            }
            let raw = argument::raw_id(f);
            let typed = f.value_i64().filter(|n| Some(*n) != raw);
            for id in raw.into_iter().chain(typed).filter(|n| *n > 0) {
                let c = self.effects.entry(id).or_default();
                let manager = f.group_path.as_ref() == MANAGER;
                c.plays += usize::from(name == Some(ID) || manager && f.handle == 0);
                c.stops += usize::from(name == Some(STOP_ID) || manager && f.handle == 2);
                c.client += usize::from(name == Some(CLIENT_ID));
            }
        }
        for o in batch.wire_values.unwrap_or_default() {
            let Ok(value) = &o.value else {
                continue;
            };
            let Some(f) = rows.get(o.fields.start) else {
                continue;
            };
            let first = Position::new(f, first + o.fields.start as u64);
            let mut point = Command {
                first,
                last_row: first.field_row_ordinal + o.fields.len().saturating_sub(1) as u64,
                movement_time: None,
                difference_ticks: None,
            };
            match value {
                Value::ActiveBlinds(delta) => {
                    for id in delta.writes.iter().filter_map(|w| w.blind_config_net_guid) {
                        let rule = asset(batch.schema, id).and_then(Rule::config);
                        self.configs
                            .entry(id)
                            .and_modify(|old| {
                                if *old != rule {
                                    *old = None;
                                }
                            })
                            .or_insert(rule);
                    }
                }
                Value::EffectStop(stop) if actors.class_at(f).is_some() => {
                    point.movement_time = stop.stop_movement_time;
                    let key = Identity {
                        id: stop.effect_id,
                        source: stop.source_id,
                        local: stop.local,
                        transient: stop.transient,
                    };
                    self.effects.entry(key.id).or_default().commands.push(Stop {
                        point,
                        key,
                        code: stop.stop_effect_type,
                    });
                }
                Value::ActiveEffects(items) => {
                    for item in items {
                        let entry = self.effects.entry(item.effect_id).or_default();
                        entry.initial += 1;
                        if actors.class_at(f).is_none() {
                            continue;
                        }
                        let Some(cue) =
                            asset(batch.schema, item.effect_type_net_guid).and_then(Cue::named)
                        else {
                            continue;
                        };
                        let (Some(source), Some(local), Some(transient)) =
                            (item.source_id, item.local, item.transient)
                        else {
                            continue;
                        };
                        let key = Identity {
                            id: item.effect_id,
                            source,
                            local,
                            transient,
                        };
                        entry.anchor = Some(Anchor {
                            point,
                            key,
                            cue,
                            location: None,
                            initial: true,
                            timestamp: Some(item.start_time_stamp),
                            actor_context: None,
                            duration: None,
                        });
                    }
                }
                _ => {}
            }
        }
    }
}

fn slot(index: u32, layout: Layout) -> Option<(&'static str, u32)> {
    Some(match index {
        0 => ("EffectContainer", 2464220081),
        1 => ("WaitOnReplicationActor", 320507500),
        2 => ("FloatValues", 1776347100),
        6 => ("VectorValues", 303434240),
        10 => ("ObjectValues", 2603685570),
        22 => ("249", 747197698),
        23 => ("Translation", 2235276067),
        24 => ("Scale3D", 2983776962),
        26 | 27 if (index == 27) == layout.source_first() => ("EffectID", 2340855891),
        26 | 27 => ("SourceID", 3091751246),
        28 => ("bLocalEffect", 3706366729),
        29 => ("bTransient", 2114604817),
        30 => ("ClientControllerThatTriggered", 176186666),
        31 => ("StartMovementTime", 2613419017),
        32 => ("AllianceFilter", 2270825073),
        _ => return None,
    })
}

fn play(
    actors: &Actors,
    s: PacketSchema<'_>,
    rows: &[FieldRecord],
    ordinal: u64,
    layout: Layout,
    cue: Cue,
) -> Option<Anchor> {
    let f = rows.first()?;
    let obj = f.object_net_guid?;
    if f.handle != 0
        || actors.class_at(f).is_none()
        || obj == 0
        || obj & 1 != 0
        || obj == f.actor_net_guid
        || s.guid(obj) != Some(("EffectManager", Some(f.actor_net_guid)))
        || f.group_path.as_ref() != MANAGER
        || s.field(MANAGER, 0) != Some((PLAY, 2600637629))
    {
        return None;
    }
    let mut args = [None; 33];
    let mut prev = None;
    for row in rows {
        let d = s.declaration(row)?;
        let h = d.handle;
        if d.group_path != PARAMS
            || slot(h, layout)? != (d.name, d.compatible_checksum)
            || !rpc::same(f, row)
            || prev.is_some_and(|p| p >= h)
        {
            return None;
        }
        prev = Some(h);
        args[h as usize] = Some(row);
    }
    if args[0].is_none()
        || health::field_guid(args[1]?).ok()? != 0
        || argument::vector(args[22]?)? != [0.; 3]
        || argument::vector(args[23]?)? != [0.; 3]
        || argument::vector(args[24]?)? != [1.; 3]
        || rpc::raw_byte(args[32]?, 3)? != 3
    {
        return None;
    }
    let source = layout.source_id();
    let offset = usize::from(layout.source_first());
    let id = argument::id(args[26 + offset]?)?;
    argument::source(args[27 - offset]?, source)?;
    let key = Identity {
        id,
        source,
        local: health::field_bool(args[28]?).ok()?,
        transient: health::field_bool(args[29]?).ok()?,
    };
    if key.local || key.transient {
        return None;
    }
    if let Some(controller) = args[30] {
        let id = health::field_guid(controller).ok()?;
        if id == 0 || id & 1 != 0 {
            return None;
        }
    }
    let point = Command {
        first: Position::new(f, ordinal),
        last_row: ordinal + rows.len() as u64 - 1,
        movement_time: match args[31] {
            Some(r) => Some(health::field_float(r).ok()?),
            None => None,
        },
        difference_ticks: None,
    };
    let mut a = Anchor {
        point,
        key,
        cue,
        location: None,
        initial: false,
        timestamp: None,
        actor_context: None,
        duration: None,
    };
    if matches!(cue, Cue::Blind(_)) {
        if args[2].is_some() || args[10].is_some() {
            return None;
        }
        let Pair::Location(value) = argument::pair(args[6]?, s, 6)? else {
            return None;
        };
        a.location = Some(value);
    } else {
        if args[6].is_some() || args[30].is_some() || args[2].is_some() != (cue == Cue::Aggrobot) {
            return None;
        }
        let Pair::Context(actor) = argument::pair(args[10]?, s, 10)? else {
            return None;
        };
        a.actor_context = Some(actor);
        if let Some(row) = args[2] {
            let Pair::Duration(duration) = argument::pair(row, s, 2)? else {
                return None;
            };
            a.duration = Some(duration);
        }
    }
    Some(a)
}
