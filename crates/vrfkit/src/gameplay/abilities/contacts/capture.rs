//! Capture raw operands while declarations and channel assignments are live.
//! Only the completed lifetime index can distinguish a later opening from
//! an actor present on the controller's packet.
use super::{
    EXPLOSIVE, Field, HOOK, History, Issue, Lifetime, REVEAL, Refusal, Selection, WARNING, bolts,
    commands, forecast, groups, placements, values,
};
use crate::{
    FieldRecord, PacketSchema, ReplayRecords,
    gameplay::{actors::Actors, classes, counters::Position},
};
use std::collections::BTreeMap;

pub(super) type Writes<T> = BTreeMap<u32, Vec<(Position, Option<T>)>>;

#[derive(Default)]
pub(super) struct Index {
    pub channels: BTreeMap<u32, u32>,
    pub spawns: BTreeMap<u32, [f32; 3]>,
    pub owners: Writes<u32>,
    pub instigators: Writes<u32>,
    pub states: Writes<Selection>,
    pub projectiles: BTreeMap<u32, Lifetime>,
}

impl Index {
    fn open(&mut self, actors: &Actors, batch: ReplayRecords<'_>) {
        for op in batch.actors {
            let actor = op.actor_net_guid;
            if op.event != "open"
                || actor == 0
                || actor & 1 != 0
                || self.channels.contains_key(&actor)
            {
                continue;
            }
            let Some(class) = op
                .class_path
                .as_deref()
                .and_then(classes::lookup)
                .filter(|c| c.ability.is_some())
            else {
                continue;
            };
            self.channels.insert(actor, op.channel_index);
            if class.category == classes::Category::Projectile {
                if let Some(lifetime) = Lifetime::read(actors, actor, op.channel_index) {
                    self.projectiles.insert(actor, lifetime);
                }
            } else if let [Some(x), Some(y), Some(z)] = [op.spawn_x, op.spawn_y, op.spawn_z] {
                let pos = [x, y, z];
                if pos != [0.; 3] && pos.iter().all(|v| v.is_finite()) {
                    self.spawns.insert(actor, pos);
                }
            }
        }
    }
    fn reference(&mut self, field: Field, at: Position, target: Option<u32>) {
        let map = if field == Field::Owner {
            &mut self.owners
        } else {
            &mut self.instigators
        };
        map.entry(at.source.actor_net_guid)
            .or_default()
            .push((at, target));
    }

    pub fn life(&self, actors: &Actors, id: u32) -> Option<Lifetime> {
        Lifetime::read(actors, id, *self.channels.get(&id)?)
    }
}

#[derive(Default)]
pub(in crate::gameplay) struct Builder {
    index: Index,
    history: History,
    forecasts: forecast::Collector,
    calls: Vec<commands::Pending>,
    clocks: BTreeMap<u32, Position>,
    previous: BTreeMap<u32, Option<super::Collision>>,
}

fn same_function(f: &FieldRecord, prefix: &str, head: &str) -> bool {
    f.field_name
        .as_deref()
        .is_some_and(|name| name.starts_with(prefix) && !name.starts_with(head))
}

impl Builder {
    pub fn observe(
        &mut self,
        actors: &Actors,
        batch: ReplayRecords<'_>,
        first: u64,
        version: &str,
    ) {
        self.index.open(actors, batch);
        let mut i = 0;
        while let Some(f) = batch.fields.get(i) {
            let start = i;
            i += 1;
            let Some(name) = f.field_name.as_deref() else {
                continue;
            };
            let mut at = Position::new(f, first + start as u64);
            if name.starts_with(commands::PREFIX) {
                while batch
                    .fields
                    .get(i)
                    .is_some_and(|v| same_function(v, commands::PREFIX, commands::HEAD))
                {
                    i += 1;
                }
                self.command(actors, batch.schema, &batch.fields[start..i], at, version);
                continue;
            }
            let key = match name {
                "NumCollisions" => Field::Counter,
                "ReplicatedMovement" => Field::Movement,
                "MulticastStopProjectile" => Field::Stop,
                "MulticastOnMaximumRangeReached" => Field::MaximumRange,
                "MulticastTriggerExplodeIndicator.IndicatorLocation" => Field::Indicator,
                "TrailPosition" => Field::Trail,
                "CurrentState" => Field::Selection,
                "Owner" => Field::Owner,
                "Instigator" => Field::Instigator,
                "Trajectory Warning Segments" => Field::Warnings,
                "Multicast Update Segment Data.Trajectory Segment Data" => Field::Forecast,
                _ if name.starts_with(forecast::PATH) => Field::Prediction,
                _ if name.starts_with(forecast::INITIALIZE) => Field::Initialize,
                _ => continue,
            };
            let id = f.actor_net_guid;
            let projectile = self.index.projectiles.contains_key(&id);
            if !projectile
                && !matches!(
                    key,
                    Field::Owner | Field::Instigator | Field::Selection | Field::Initialize
                )
            {
                continue;
            }
            if !self.index.channels.contains_key(&id) {
                continue;
            }
            if key == Field::Selection
                && (!matches!(actors.class_at(f), Some(REVEAL | EXPLOSIVE))
                    || f.object_net_guid
                        .and_then(|n| batch.schema.guid(n))
                        .is_none_or(|(name, _)| name != values::SELECT))
            {
                continue;
            }
            if key == Field::Prediction {
                while batch.fields[i - 1].field_name.as_deref() != Some(forecast::PATH)
                    && batch
                        .fields
                        .get(i)
                        .and_then(|v| v.field_name.as_deref())
                        .is_some_and(|n| n.starts_with(forecast::PATH))
                {
                    i += 1;
                }
                at = Position::new(&batch.fields[i - 1], first + i as u64 - 1);
            }
            if key == Field::Initialize {
                while batch
                    .fields
                    .get(i)
                    .is_some_and(|v| same_function(v, forecast::INITIALIZE, forecast::INIT_HEAD))
                {
                    i += 1;
                }
            }
            let rows = &batch.fields[start..i];
            let current = if key == Field::Prediction {
                &rows[rows.len() - 1]
            } else {
                f
            };
            let result = actors
                .class_at(current)
                .ok_or(Issue::Actor)
                .and_then(|class| self.read(batch.schema, rows, at, key, class, version));
            if let Err(issue) = result {
                self.history.refused.push(Refusal {
                    at,
                    field: key,
                    issue,
                    projectile: projectile.then_some(id),
                });
                match key {
                    Field::Counter => {
                        self.previous.insert(id, None);
                    }
                    Field::Selection => self.index.states.entry(id).or_default().push((at, None)),
                    Field::Owner | Field::Instigator => self.index.reference(key, at, None),
                    _ => {}
                }
            }
        }
    }

    fn command(
        &mut self,
        actors: &Actors,
        s: PacketSchema<'_>,
        rows: &[FieldRecord],
        at: Position,
        version: &str,
    ) {
        match commands::read(actors, s, rows, at, version) {
            Ok(Some(c)) => self.calls.push(c),
            Ok(None) => {}
            Err(issue) => {
                let mut found = false;
                for id in rows.iter().filter_map(commands::rival) {
                    found = true;
                    self.history.refused.push(Refusal {
                        at,
                        field: Field::Cue,
                        issue,
                        projectile: Some(id),
                    });
                }
                if !found {
                    self.history.refused.push(Refusal {
                        at,
                        field: Field::Cue,
                        issue,
                        projectile: None,
                    });
                }
            }
        }
    }

    fn read(
        &mut self,
        s: PacketSchema<'_>,
        rows: &[FieldRecord],
        at: Position,
        key: Field,
        class: &str,
        version: &str,
    ) -> Result<(), Issue> {
        let id = at.source.actor_net_guid;
        if self.clocks.get(&id).is_some_and(|p| !p.precedes(at)) {
            return Err(Issue::Order);
        }
        self.clocks.insert(id, at);
        let f = &rows[0];
        let history = &mut self.history;
        match key {
            Field::Owner | Field::Instigator => {
                self.index
                    .reference(key, at, Some(values::source(s, f, class, key)?))
            }
            Field::Counter => {
                let count = values::counter(s, f, at, class, self.previous.get(&id))?;
                self.previous.insert(id, Some(count));
                history.collisions.push(count);
            }
            Field::Movement => history.movement.push(values::movement(s, f, at, class)?),
            Field::Stop => history.stops.push(values::stop(s, f, at, class)?),
            Field::MaximumRange => {
                values::maximum(s, f)?;
                history.maximum_range.push(at);
            }
            Field::Trail => history
                .trails
                .push(values::trail(s, f, at, class, version)?),
            Field::Selection => {
                let pick = values::selection(s, f, at)?;
                self.index
                    .states
                    .entry(id)
                    .or_default()
                    .push((at, Some(pick)));
                history.selections.push(pick);
            }
            Field::Indicator => history.indicators.push(values::indicator(s, f, at, class)?),
            Field::Prediction => {
                let path = forecast::prediction(s, rows, at, class)?;
                if path.children == forecast::Expansion::Invalid {
                    history.refused.push(Refusal {
                        at,
                        field: Field::Children,
                        projectile: Some(id),
                        issue: Issue::Projection,
                    });
                }
                history.paths.push(path);
            }
            Field::Warnings if class == HOOK => self.forecasts.links(s, f, at)?,
            Field::Forecast if class == HOOK => self.forecasts.call(s, f, at)?,
            Field::Initialize if class == WARNING => self.forecasts.initialize(s, rows, at)?,
            _ => return Err(Issue::Actor),
        }
        Ok(())
    }

    pub fn finish(mut self, actors: &Actors) -> History {
        let x = &mut self.index;
        x.projectiles.retain(|&id, p| {
            let Some(life) = Lifetime::read(actors, id, p.channel) else {
                return false;
            };
            if p.opening != life.opening {
                return false;
            }
            *p = life;
            true
        });
        let mut h = self.history;
        h.projectiles = x.projectiles.values().cloned().collect();
        h.projectiles.sort_by_key(|p| p.opening);
        h.collisions.retain(|v| actors.consistent(v.at.source));
        h.movement.retain(|v| actors.consistent(v.at.source));
        h.stops.retain(|v| actors.consistent(v.at.source));
        h.maximum_range.retain(|v| actors.consistent(v.source));
        h.trails.retain(|v| actors.consistent(v.at.source));
        h.selections.retain(|v| actors.consistent(v.at.source));
        h.indicators.retain(|v| actors.consistent(v.at.source));
        h.paths.retain(|v| actors.consistent(v.at.source));
        h.forecasts = self.forecasts.finish(actors);
        for c in self.calls {
            let (at, id) = (c.first, c.target);
            let result = x
                .projectiles
                .get(&id)
                .filter(|_| actors.consistent(at.source))
                .ok_or(Issue::Actor)
                .and_then(|p| c.resolve(p));
            match result {
                Ok(cue) => h.cues.push(cue),
                Err(issue) => h.refused.push(Refusal {
                    at,
                    field: Field::Cue,
                    issue,
                    projectile: Some(id),
                }),
            }
        }
        h.groups = groups::build(&h);
        bolts::collect(&mut h, x, actors);
        h.placements = placements::collect(&h, x, actors);
        h.refused.sort_by_key(|r| r.at.field_row_ordinal);
        h
    }
}
