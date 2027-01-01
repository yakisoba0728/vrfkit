#![forbid(unsafe_code)]

//! Interleave full damage calls with scalar state changes in physical order.
use super::{
    Action, Builder, Counter, Error, Hit, Position, Reason, Reference, Side, Team, Write,
    source::{self, Key, owned},
};
use crate::{
    counters::declared,
    groups::{SKIRMISH_PLAYER, SKIRMISH_RPC, STATE_RPC, SWIFT_RPC, player_state},
    health::{Evidence, EvidenceKind},
};
use vrf_decode::{
    Observation, Route, Value,
    wire::health::{self, Update},
};
use vrf_engine::ReplayRecords;
use vrf_records::{FieldRecord, PacketSchema};

const RESPAWN: &str = "/Script/ShooterGame.AresGameStateBase:MulticastResetForRespawn";
const TARGET: &str = "MulticastResetForRespawn.ShooterCharacter";

impl Builder {
    pub(super) fn packet(&mut self, rows: ReplayRecords<'_>) -> Result<(), Error> {
        if !Self::WIRE_ROUTES
            .iter()
            .all(|&r| rows.wire_routes.contains(r))
        {
            return Err(Error::MissingWire);
        }
        let observations = rows.wire_values.ok_or(Error::MissingWire)?;
        let base = self.stream.record(rows).ok_or(Error::Incomplete)?;
        let mut next = 0;
        for obs in observations {
            if !Self::WIRE_ROUTES.contains(&obs.route) {
                continue;
            }
            let start = obs.fields.start;
            if start >= rows.fields.len() || start < next {
                return Err(Error::Incomplete);
            }
            for i in next..start {
                self.field(rows.schema, &rows.fields[i], base + i as u64)?;
            }
            self.hit(rows, obs, base)?;
            next = obs.fields.end;
        }
        for i in next..rows.fields.len() {
            self.field(rows.schema, &rows.fields[i], base + i as u64)?;
        }
        Ok(())
    }

    #[inline]
    fn field(&mut self, schema: PacketSchema<'_>, f: &FieldRecord, row: u64) -> Result<(), Error> {
        let state = f.actor_net_guid;
        let name = f.field_name.as_deref().unwrap_or_default();
        let path = f.group_path.as_ref();
        let binding = if (name == "SpawnedCharacter" || f.handle == self.layout.spawn)
            && path == SKIRMISH_PLAYER
        {
            if self.stream.actors.class_at(f) != Some(path)
                || !declared(
                    schema,
                    f,
                    self.layout.spawn,
                    "SpawnedCharacter",
                    crate::identity::SPAWN_CHECKSUM,
                )
            {
                return Err(Error::Binding { row });
            }
            let target = crate::roster::skirmish_spawn(f).map_err(|_| Error::Binding { row })?;
            Some(Evidence {
                row_ordinal: row,
                source: crate::RecordProvenance::of(f),
                kind: EvidenceKind::SpawnedCharacter,
                value: Some(crate::health::EvidenceValue::Reference(target)),
            })
        } else {
            Evidence::binding(&self.stream.actors, self.layout.spawn, f, schema, row)
        };
        if let Some(e) = binding {
            let edge = Reference::from_binding(e).ok_or(Error::Binding { row })?;
            if e.kind == EvidenceKind::PlayerState {
                self.links.insert(state, edge);
            } else {
                self.spawns.insert(state, edge);
                if edge.target != 0 {
                    self.actions.push(Action::Participation(
                        edge.position,
                        state,
                        Reason::Spawned {
                            character: edge.target,
                        },
                    ));
                }
            }
            return Ok(());
        }
        let function = (f.handle == self.layout.reset && matches!(path, STATE_RPC | SWIFT_RPC))
            || (f.handle == 30 && path == SKIRMISH_RPC);
        let crc = Some(3_160_740_819);
        if name == TARGET
            || function
                && (f.compatible_checksum == crc
                    || name == "MulticastResetForRespawn" && f.bit_count != 0)
        {
            if !function
                || name != TARGET
                || f.object_net_guid.is_some()
                || f.compatible_checksum != crc
                || self.stream.actors.class_at(f) != path.strip_suffix("_ClassNetCache")
                || schema.field(path, f.handle) != Some(("MulticastResetForRespawn", 3_355_081_948))
                || schema.field(RESPAWN, 0) != Some(("ShooterCharacter", 3_160_740_819))
            {
                return Err(Error::Field { row, field: TARGET });
            }
            let invalid = Error::Binding { row };
            let character = health::field_guid(f).map_err(|_| invalid)?;
            let position = Position::new(f, row);
            let (player, link) = self.pawn(character, position).ok_or(invalid)?;
            self.actions.push(Action::Participation(
                position,
                player,
                Reason::Respawn { character, link },
            ));
        } else if let Some(key) = self.layout.property(f) {
            self.property(schema, f, row, key)?;
        }
        Ok(())
    }

    #[inline(never)]
    fn property(
        &mut self,
        schema: PacketSchema<'_>,
        f: &FieldRecord,
        row: u64,
        (slot, field, crc): Key,
    ) -> Result<(), Error> {
        let state = f.actor_net_guid;
        let position = Position::new(f, row);
        let binding = Error::Binding { row };
        let malformed = Error::Field { row, field };
        if !declared(schema, f, slot, field, crc) {
            return Err(malformed);
        }
        let class = self
            .stream
            .actors
            .class_at(f)
            .filter(|c| player_state(c))
            .ok_or(binding)?;
        if field == "PlayerScoreComponent" {
            let id = health::field_guid(f).map_err(|_| malformed)?;
            if class != f.group_path.as_ref()
                || f.object_net_guid.is_some()
                || !owned(schema, state, id, field)
                || self
                    .components
                    .insert(state, id)
                    .is_some_and(|old| old != id)
            {
                return Err(binding);
            }
            return Ok(());
        }
        let id = f
            .object_net_guid
            .filter(|&id| id != 0 && id != state && id & 1 == 0)
            .ok_or(binding)?;
        match f.group_path.as_ref() {
            source::TEAM => {
                let team = match (f.bit_count, f.raw_bits.as_deref()) {
                    (8, Some([0])) if f.value.is_none() || f.value_i64() == Some(0) => Team::Red,
                    (8, Some([1])) if f.value.is_none() || f.value_i64() == Some(1) => Team::Blue,
                    _ => return Err(malformed),
                };
                if !owned(schema, state, id, "BombTeam") {
                    return Err(binding);
                }
                let first = self
                    .history
                    .sides
                    .entry(state)
                    .or_insert(Side { team, position });
                if first.team != team || first.position.source.object_net_guid != Some(id) {
                    return Err(binding);
                }
            }
            source::SCORE | source::COUNTERS => {
                let counter = if field == "Score" {
                    if !owned(schema, state, id, "PlayerScoreComponent")
                        || self.components.get(&state) != Some(&id)
                    {
                        return Err(binding);
                    }
                    Counter::Score
                } else {
                    if !owned(schema, state, id, source::BASIC) {
                        return Err(binding);
                    }
                    source::kda(slot).ok_or(malformed)?
                };
                let value = health::field_int(f).map_err(|_| malformed)?;
                self.actions
                    .push(Action::Write(counter, Write { position, value }));
            }
            _ => {
                if schema
                    .guid(id)
                    .is_some_and(|(_, owner)| owner != Some(state))
                {
                    return Err(binding);
                }
                let penalized = health::field_bool(f).map_err(|_| malformed)?;
                self.actions.push(Action::Participation(
                    position,
                    state,
                    Reason::Away { penalized },
                ));
            }
        }
        Ok(())
    }

    fn pawn(&self, pawn: u32, at: Position) -> Option<(u32, Position)> {
        let edge = self.links.get(&pawn)?;
        if edge.target == 0
            || !edge.position.precedes(at)
            || !self.stream.actors.get(pawn)?.active(at.source)
        {
            return None;
        }
        let state = self.stream.actors.get(edge.target)?;
        (state.active(at.source) && player_state(&state.class))
            .then_some((edge.target, edge.position))
    }

    fn corroborate(&self, pawn: u32, state: u32, at: Position) -> Option<Position> {
        let mut claims = self.spawns.values().filter(|r| {
            r.target == pawn
                && r.position.precedes(at)
                && self
                    .stream
                    .actors
                    .get(r.position.source.actor_net_guid)
                    .is_some_and(|a| a.active(at.source))
        });
        let edge = claims.next()?;
        (edge.position.source.actor_net_guid == state && claims.next().is_none())
            .then_some(edge.position)
    }

    fn side(&self, state: u32, at: Position) -> Option<Team> {
        let entry = self.history.sides.get(&state)?;
        (entry.position.precedes(at) && self.stream.actors.get(state)?.active(at.source))
            .then_some(entry.team)
    }

    fn hit(&mut self, rows: ReplayRecords<'_>, obs: &Observation, base: u64) -> Result<(), Error> {
        let params = obs.source(rows.fields).ok_or(Error::Incomplete)?;
        let first = params.first().ok_or(Error::Incomplete)?;
        let fields = base + obs.fields.start as u64..base + obs.fields.end as u64;
        let invalid = Error::Damage { row: fields.start };
        let Ok(Value::Health(call)) = &obs.value else {
            return Err(invalid);
        };
        let Update::Damage(damage) = &call.update else {
            return Err(invalid);
        };
        let point = obs.route == Route::DamagePoint;
        if point != damage.point.is_some() {
            return Err(invalid);
        }
        self.history
            .coverage
            .wire
            .get_mut(obs.route)
            .observe(params, &obs.value);
        let find = |crc| {
            params
                .iter()
                .enumerate()
                .find(|(_, p)| p.compatible_checksum == Some(crc))
                .map(|(i, p)| Position::new(p, fields.start + i as u64))
        };
        let position = find(if point { 3_039_481_810 } else { 1_975_676_705 }).ok_or(invalid)?;
        let at = Position::new(first, fields.start);
        let Some((victim_player_state, player_state_link)) = self.pawn(damage.character, at) else {
            self.history.coverage.without_player += 1;
            return Ok(());
        };
        if damage.character != position.source.actor_net_guid {
            return Err(invalid);
        }
        let assists_position = find(785_905_880);
        if assists_position.is_some() != damage.assists.is_some()
            || assists_position.is_some_and(|p| {
                !damage.killed_target
                    || damage.damage_type == 0
                    || p.field_row_ordinal <= position.field_row_ordinal
            })
        {
            return Err(invalid);
        }
        let class = self.stream.actors.class_at(first).ok_or(invalid)?;
        let (suppression, bomb_explosion) =
            source::exceptions(rows.schema, class, damage).ok_or(invalid)?;
        let victim_spawn = self.corroborate(damage.character, victim_player_state, at);
        let prior_opposition = victim_spawn.and_then(|_| {
            Some(
                self.side(victim_player_state, at)?
                    != self.side(damage.damager_player_state, at)?,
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
