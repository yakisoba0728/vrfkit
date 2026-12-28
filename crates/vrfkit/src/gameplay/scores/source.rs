//! Scope and declaration checks before each physical observation is queued.

use super::{
    Action, Builder, Counter, Error, Hit, Position, Reason, Side, Suppression, Team, Write,
};
use crate::gameplay::{
    PHASE_GROUP, PHASE_SWIFT_PLAY_GROUP,
    counters::{Reference, declared, player},
    health::{Evidence, EvidenceKind},
    identity::spawn_slot,
};
use crate::wire::{
    Observation, Route, Value,
    health::{self, Damage, Update},
};
use crate::{FieldRecord, PacketSchema, ReplayRecords};

const TEAM: &str = "/Script/ShooterGame.BombTeamComponent";
const SCORE: &str = "/Script/ShooterGame.PlayerScoreComponent";
pub(super) const COUNTERS: &str = "/Script/ShooterGame.BasicCombatStatsComponent";
const AWAY: &str = "/Script/ShooterGame.RoundBasedAFKDetectionComponent";
const PERCENTAGE: &str = "/Game/GameModes/Components/Comp_AFKDetection_RoundPercentage.Comp_AFKDetection_RoundPercentage_C";
const RESPAWN: &str = "/Script/ShooterGame.AresGameStateBase:MulticastResetForRespawn";
const TARGET: &str = "MulticastResetForRespawn.ShooterCharacter";

#[derive(Default)]
pub(super) struct Layout {
    spawn: u32,
    pointer: u32,
    team: u32,
    reset: u32,
}

impl Layout {
    pub fn new(branch: &str) -> Option<Self> {
        let version = vrf_decode::measured_version(branch)?;
        let spawn = spawn_slot(version);
        Some(Self {
            spawn,
            pointer: if spawn == 198 { 37 } else { 34 },
            team: if matches!(version, "12.10" | "12.11") {
                3
            } else {
                2
            },
            reset: vrf_decode::reset_pose::Layout::for_branch(branch)?.function_handle(),
        })
    }

    pub(super) fn property(&self, f: &FieldRecord, name: &str) -> Option<(u32, &'static str, u32)> {
        Some(match f.group_path.as_ref() {
            TEAM if f.handle == self.team || name == "241" => (self.team, "241", 965_928_656),
            AWAY | PERCENTAGE if f.handle == 2 || name == "bIsPenalizedForBeingAway" => {
                (2, "bIsPenalizedForBeingAway", 3_910_849_007)
            }
            SCORE if f.handle == 2 || name == "Score" => (2, "Score", 2_734_335_126),
            COUNTERS if f.handle == 2 || name == "AggregateKills" => {
                (2, "AggregateKills", 1_809_942_570)
            }
            COUNTERS if f.handle == 3 || name == "AggregateDeaths" => {
                (3, "AggregateDeaths", 2_265_733_878)
            }
            COUNTERS if f.handle == 4 || name == "AggregateAssists" => {
                (4, "AggregateAssists", 4_072_814_933)
            }
            _ if (f.handle == self.pointer || name == "PlayerScoreComponent")
                && player(&f.group_path) =>
            {
                (self.pointer, "PlayerScoreComponent", 2_775_027_286)
            }
            _ => return None,
        })
    }
}

pub(super) fn owned(schema: PacketSchema<'_>, actor: u32, id: u32, name: &str) -> bool {
    id != 0 && id != actor && id & 1 == 0 && schema.guid(id) == Some((name, Some(actor)))
}

impl Builder {
    pub(super) fn records(&mut self, batch: ReplayRecords<'_>) -> Result<(), Error> {
        if !Self::WIRE_ROUTES
            .iter()
            .all(|&r| batch.wire_routes.contains(r))
        {
            return Err(Error::MissingWire);
        }
        let mut calls = batch
            .wire_values
            .ok_or(Error::MissingWire)?
            .iter()
            .filter(|o| Self::WIRE_ROUTES.contains(&o.route))
            .peekable();
        let start = self.stream.record(batch).ok_or(Error::Incomplete)?;
        let mut end = 0;
        for (i, f) in batch.fields.iter().enumerate() {
            if let Some(call) = calls.next_if(|o| o.fields.start == i) {
                if i < end {
                    return Err(Error::Incomplete);
                }
                end = call.fields.end;
                self.hit(batch, call, start)?;
            }
            if i >= end {
                self.field(f, batch.schema, start + i as u64)?;
            }
        }
        if calls.next().is_some() {
            return Err(Error::Incomplete);
        }
        Ok(())
    }

    fn field(&mut self, f: &FieldRecord, schema: PacketSchema<'_>, row: u64) -> Result<(), Error> {
        let path = f.group_path.as_ref();
        let name = f.field_name.as_deref().unwrap_or_default();
        let state = f.actor_net_guid;
        let at = || Position::new(f, row);
        let invalid = Error::Binding { row };
        if let Some(e) = Evidence::binding(&self.stream.actors, self.layout.spawn, f, schema, row) {
            let link = Reference::from_binding(e).ok_or(invalid)?;
            if e.kind == EvidenceKind::PlayerState {
                self.links.insert(state, link);
            } else {
                self.spawns.insert(state, link);
                if link.target != 0 {
                    self.actions.push(Action::Participation(
                        link.position,
                        state,
                        Reason::Spawned {
                            character: link.target,
                        },
                    ));
                }
            }
            return Ok(());
        }
        if name == TARGET
            || (matches!(path, PHASE_GROUP | PHASE_SWIFT_PLAY_GROUP)
                && f.handle == self.layout.reset
                && (f.compatible_checksum == Some(3_160_740_819)
                    || (name == "MulticastResetForRespawn" && f.bit_count != 0)))
        {
            let slot = self.layout.reset;
            if !matches!(path, PHASE_GROUP | PHASE_SWIFT_PLAY_GROUP)
                || name != TARGET
                || f.handle != slot
                || f.object_net_guid.is_some()
                || self.stream.actors.class_at(f) != path.strip_suffix("_ClassNetCache")
                || f.compatible_checksum != Some(3_160_740_819)
                || schema.field(path, slot) != Some(("MulticastResetForRespawn", 3_355_081_948))
                || schema.field(RESPAWN, 0) != Some(("ShooterCharacter", 3_160_740_819))
            {
                return Err(Error::Field { row, field: TARGET });
            }
            let character = health::field_guid(f).map_err(|_| invalid)?;
            let (who, link) = self.pawn(character, at()).ok_or(invalid)?;
            self.actions.push(Action::Participation(
                at(),
                who,
                Reason::Respawn { character, link },
            ));
            return Ok(());
        }

        if let Some((slot, field, crc)) = self.layout.property(f, name) {
            self.property(f, schema, row, slot, field, crc)?;
        }
        Ok(())
    }

    fn property(
        &mut self,
        f: &FieldRecord,
        schema: PacketSchema<'_>,
        row: u64,
        slot: u32,
        field: &'static str,
        crc: u32,
    ) -> Result<(), Error> {
        let state = f.actor_net_guid;
        let path = f.group_path.as_ref();
        let at = Position::new(f, row);
        let invalid = Error::Binding { row };
        let malformed = Error::Field { row, field };
        if !declared(schema, f, slot, field, crc) {
            return Err(malformed);
        }
        if !self.stream.actors.class_at(f).is_some_and(player) {
            return Err(invalid);
        }
        if field == "PlayerScoreComponent" {
            let id = health::field_guid(f).map_err(|_| malformed)?;
            if f.object_net_guid.is_some()
                || self.stream.actors.class_at(f) != Some(path)
                || !owned(schema, state, id, "PlayerScoreComponent")
                || self
                    .components
                    .insert(state, id)
                    .is_some_and(|prior| prior != id)
            {
                return Err(invalid);
            }
            return Ok(());
        }
        let id = f
            .object_net_guid
            .filter(|&v| v != 0 && v != state && v & 1 == 0)
            .ok_or(invalid)?;
        match path {
            TEAM => {
                let team = match (f.raw_bits.as_deref(), f.bit_count) {
                    (Some([0]), 8) if f.value.is_none() || f.value_i64() == Some(0) => Team::Red,
                    (Some([1]), 8) if f.value.is_none() || f.value_i64() == Some(1) => Team::Blue,
                    _ => return Err(malformed),
                };
                if !owned(schema, state, id, "BombTeam") {
                    return Err(invalid);
                }
                let prior = self
                    .history
                    .sides
                    .entry(state)
                    .or_insert(Side { position: at, team });
                if prior.team != team || prior.position.source.object_net_guid != Some(id) {
                    return Err(invalid);
                }
            }
            AWAY | PERCENTAGE => {
                // These dynamic subobjects can be absent from the path table.
                if schema
                    .guid(id)
                    .is_some_and(|(_, outer)| outer != Some(state))
                {
                    return Err(invalid);
                }
                let penalized = health::field_bool(f).map_err(|_| malformed)?;
                self.actions
                    .push(Action::Participation(at, state, Reason::Away { penalized }));
            }
            _ => {
                let counter = match field {
                    "Score" => Counter::Score,
                    "AggregateKills" => Counter::Kills,
                    "AggregateDeaths" => Counter::Deaths,
                    _ => Counter::Assists,
                };
                let component = if counter == Counter::Score {
                    "PlayerScoreComponent"
                } else {
                    "BasicCombatStatsComponent"
                };
                if !owned(schema, state, id, component)
                    || (counter == Counter::Score && self.components.get(&state) != Some(&id))
                {
                    return Err(invalid);
                }
                let value = health::field_int(f).map_err(|_| malformed)?;
                self.actions.push(Action::Write(
                    counter,
                    Write {
                        position: at,
                        value,
                    },
                ));
            }
        }
        Ok(())
    }

    fn pawn(&self, character: u32, at: Position) -> Option<(u32, Position)> {
        let &Reference {
            target: state,
            position: prior,
        } = self.links.get(&character)?;
        (state != 0
            && prior.precedes(at)
            && self.stream.actors.get(character)?.active(at.source)
            && self
                .stream
                .actors
                .get(state)
                .is_some_and(|a| player(&a.class) && a.active(at.source)))
        .then_some((state, prior))
    }

    fn victim_spawn(&self, pawn: u32, victim: u32, at: Position) -> Option<Position> {
        let mut claims = self.spawns.values().filter(|link| {
            link.target == pawn
                && link.position.precedes(at)
                && self
                    .stream
                    .actors
                    .get(link.position.source.actor_net_guid)
                    .is_some_and(|a| a.active(at.source))
        });
        let first = claims.next()?.position;
        (first.source.actor_net_guid == victim && claims.next().is_none()).then_some(first)
    }

    fn team_before(&self, state: u32, at: Position) -> Option<Team> {
        let side = self.history.sides.get(&state)?;
        (side.position.precedes(at) && self.stream.actors.get(state)?.active(at.source))
            .then_some(side.team)
    }

    fn hit(
        &mut self,
        batch: ReplayRecords<'_>,
        observation: &Observation,
        start: u64,
    ) -> Result<(), Error> {
        let rows = observation
            .source(batch.fields)
            .filter(|r| !r.is_empty())
            .ok_or(Error::Incomplete)?;
        let fields = start + observation.fields.start as u64..start + observation.fields.end as u64;
        let invalid = Error::Damage { row: fields.start };
        let Ok(Value::Health(call)) = &observation.value else {
            return Err(invalid);
        };
        let Update::Damage(damage) = &call.update else {
            return Err(invalid);
        };
        if damage.point.is_some() != (observation.route == Route::DamagePoint) {
            return Err(invalid);
        }
        self.history
            .coverage
            .wire
            .get_mut(observation.route)
            .observe(rows, &observation.value);
        let find = |crc| {
            let index = rows
                .iter()
                .position(|r| r.compatible_checksum == Some(crc))?;
            Some(Position::new(&rows[index], fields.start + index as u64))
        };
        let position = find(if damage.point.is_some() {
            3_039_481_810
        } else {
            1_975_676_705
        })
        .ok_or(invalid)?;
        let at = Position::new(&rows[0], fields.start);
        let Some((victim_player_state, player_state_link)) = self.pawn(damage.character, at) else {
            self.history.coverage.without_player += 1;
            return Ok(());
        };
        if damage.character != position.source.actor_net_guid {
            return Err(invalid);
        }
        let assists_position = find(785_905_880);
        if damage.assists.is_some() != assists_position.is_some()
            || assists_position.is_some_and(|p| {
                p.field_row_ordinal <= position.field_row_ordinal
                    || !damage.killed_target
                    || damage.damage_type == 0
            })
        {
            return Err(invalid);
        }
        let class = self.stream.actors.class_at(&rows[0]).ok_or(invalid)?;
        let (suppression, bomb_explosion) =
            exceptions(batch.schema, class, damage).ok_or(invalid)?;
        let victim_spawn = self.victim_spawn(damage.character, victim_player_state, at);
        let prior_opposition = victim_spawn.and_then(|_| {
            Some(
                self.team_before(damage.damager_player_state, at)?
                    != self.team_before(victim_player_state, at)?,
            )
        });
        if victim_spawn.is_none() {
            self.history.coverage.without_reciprocal += 1;
        } else if prior_opposition.is_none() {
            self.history.coverage.without_prior_teams += 1;
        }
        self.actions.push(Action::Hit(self.history.hits.len()));
        self.history.hits.push(Hit {
            fields,
            position,
            assists_position,
            player_state_link,
            victim_spawn,
            prior_opposition,
            victim_player_state,
            damage: damage.clone(),
            suppression,
            bomb_explosion,
        });
        Ok(())
    }
}

pub(super) fn exceptions(
    schema: PacketSchema<'_>,
    class: &str,
    d: &Damage,
) -> Option<(Option<Suppression>, bool)> {
    let mut suppression = None;
    let mut bomb = false;
    if d.damage_type != 0 {
        let (name, parent) = schema.guid(d.damage_type)?;
        let parent = parent?;
        let (package, root) = schema.guid(parent)?;
        if parent & 1 == 0 || d.damage_type & 1 == 0 || root.is_some() {
            return None;
        }
        if name == "DmgType_FallDamage_C" {
            if package != "/Game/DamageTypesShared/DmgType_FallDamage" {
                return None;
            }
            suppression = Some(Suppression::FallDamage);
        } else if name == "DmgType_ObjectiveBombPlantExplosion_C" {
            if !matches!(
                package,
                "/Game/DmgType_ObjectiveBombPlantExplosion"
                    | "/Game/GameModes/Bomb/DmgType_ObjectiveBombPlantExplosion"
            ) {
                return None;
            }
            bomb = true;
        }
    }
    if suppression.is_none() && class == crate::groups::GRENADIER {
        if let Some([_, .., health, last]) = d.life_changes.as_deref() {
            if schema.guid(last.component_net_guid).is_none() && last.delta_life < 0. {
                if !owned(
                    schema,
                    d.character,
                    health.component_net_guid,
                    "HealthDamageSection",
                ) {
                    return None;
                }
                suppression = Some(Suppression::GrenadierAuxiliarySection);
            }
        }
    }
    Some((suppression, bomb))
}
