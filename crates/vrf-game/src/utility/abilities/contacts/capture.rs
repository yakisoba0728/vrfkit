#![forbid(unsafe_code)]

//! Match wire observations to the class and component in force at the
//! time of each write. A rejected counter or selection breaks continuity.
use super::{
    Collision, EXPLOSIVE, Field, HOOK, History, Issue, Lifetime, Position, REVEAL, Refusal,
    Selection, WARNING, bolts, commands, forecast, groups, placements, values,
};
use crate::{actors::Actors, classes};
use std::collections::BTreeMap;
use vrf_engine::ReplayRecords;
use vrf_records::{FieldRecord, PacketSchema};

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
    fn open(&mut self, actors: &Actors, rows: ReplayRecords<'_>) {
        for op in rows.actors.iter().filter(|r| r.event == "open") {
            let id = op.actor_net_guid;
            if id == 0 || id % 2 == 1 || self.channels.contains_key(&id) {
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
            self.channels.insert(id, op.channel_index);
            if class.category == classes::Category::Projectile {
                if let Some(p) = self.life(actors, id) {
                    self.projectiles.insert(id, p);
                }
            } else if let (Some(x), Some(y), Some(z)) = (op.spawn_x, op.spawn_y, op.spawn_z) {
                let v = [x, y, z];
                if v != [0.; 3] && v.into_iter().all(f32::is_finite) {
                    self.spawns.insert(id, v);
                }
            }
        }
    }
    fn reference(&mut self, key: Field, p: Position, v: Option<u32>) {
        let log = if key == Field::Owner {
            &mut self.owners
        } else {
            &mut self.instigators
        };
        log.entry(p.source.actor_net_guid).or_default().push((p, v));
    }
    pub fn life(&self, actors: &Actors, id: u32) -> Option<Lifetime> {
        Lifetime::read(actors, id, *self.channels.get(&id)?)
    }
    fn applies(&self, actors: &Actors, s: PacketSchema<'_>, row: &FieldRecord, key: Field) -> bool {
        let id = row.actor_net_guid;
        if !self.channels.contains_key(&id) {
            return false;
        }
        match key {
            Field::Owner | Field::Instigator | Field::Initialize => true,
            Field::Selection => {
                matches!(actors.class_at(row), Some(REVEAL | EXPLOSIVE))
                    && matches!(
                        row.object_net_guid.and_then(|n| s.guid(n)),
                        Some((values::SELECT, _))
                    )
            }
            _ => self.projectiles.contains_key(&id),
        }
    }
}

fn classify(name: &str) -> Option<Field> {
    Some(match name {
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
        _ => return None,
    })
}
fn end(fields: &[FieldRecord], i: usize, prefix: &str, head: &str) -> usize {
    i + fields[i..]
        .iter()
        .take_while(|f| {
            f.field_name
                .as_deref()
                .is_some_and(|n| n.starts_with(prefix) && !n.starts_with(head))
        })
        .count()
}

#[derive(Default)]
pub(crate) struct Builder {
    index: Index,
    history: History,
    forecasts: forecast::Collector,
    calls: Vec<commands::Pending>,
    clocks: BTreeMap<u32, Position>,
    previous: BTreeMap<u32, Option<Collision>>,
}
impl Builder {
    pub fn observe(&mut self, actors: &Actors, batch: ReplayRecords<'_>, base: u64, version: &str) {
        self.index.open(actors, batch);
        let (fields, s) = (batch.fields, batch.schema);
        let mut i = 0;
        while let Some(row) = fields.get(i) {
            let start = i;
            i += 1;
            let Some(name) = row.field_name.as_deref() else {
                continue;
            };
            if name.starts_with(commands::PREFIX) {
                i = end(fields, i, commands::PREFIX, commands::HEAD);
                self.command(
                    actors,
                    s,
                    &fields[start..i],
                    Position::new(row, base + start as u64),
                    version,
                );
                continue;
            }
            let Some(key) = classify(name) else {
                continue;
            };
            if !self.index.applies(actors, s, row, key) {
                continue;
            }
            let mut focus = start;
            if key == Field::Prediction {
                while fields[i - 1].field_name.as_deref() != Some(forecast::PATH)
                    && fields
                        .get(i)
                        .and_then(|f| f.field_name.as_deref())
                        .is_some_and(|n| n.starts_with(forecast::PATH))
                {
                    i += 1;
                }
                focus = i - 1;
            } else if key == Field::Initialize {
                i = end(fields, i, forecast::INITIALIZE, forecast::INIT_HEAD);
            }
            let at = Position::new(&fields[focus], base + focus as u64);
            let result = actors
                .class_at(&fields[focus])
                .ok_or(Issue::Actor)
                .and_then(|class| self.read(s, &fields[start..i], at, key, class, version));
            if let Err(issue) = result {
                let id = row.actor_net_guid;
                let projectile = self.index.projectiles.contains_key(&id).then_some(id);
                self.history.refused.push(Refusal {
                    at,
                    field: key,
                    issue,
                    projectile,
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
        fields: &[FieldRecord],
        at: Position,
        version: &str,
    ) {
        match commands::read(actors, s, fields, at, version) {
            Ok(Some(call)) => self.calls.push(call),
            Ok(None) => {}
            Err(issue) => {
                let mut rivals = fields.iter().filter_map(commands::rival).peekable();
                let refusal = |projectile| Refusal {
                    at,
                    field: Field::Cue,
                    projectile,
                    issue,
                };
                if rivals.peek().is_none() {
                    self.history.refused.push(refusal(None));
                }
                self.history
                    .refused
                    .extend(rivals.map(|id| refusal(Some(id))));
            }
        }
    }

    fn read(
        &mut self,
        s: PacketSchema<'_>,
        fields: &[FieldRecord],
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
        let f = &fields[0];
        let h = &mut self.history;
        match key {
            Field::Owner | Field::Instigator => {
                self.index
                    .reference(key, at, Some(values::source(s, f, class, key)?))
            }
            Field::Counter => {
                let n = values::counter(s, f, at, class, self.previous.get(&id))?;
                self.previous.insert(id, Some(n));
                h.collisions.push(n);
            }
            Field::Movement => h.movement.push(values::movement(s, f, at, class)?),
            Field::Stop => h.stops.push(values::stop(s, f, at, class)?),
            Field::MaximumRange => {
                values::maximum(s, f)?;
                h.maximum_range.push(at);
            }
            Field::Trail => h.trails.push(values::trail(s, f, at, class, version)?),
            Field::Selection => {
                let pick = values::selection(s, f, at)?;
                self.index
                    .states
                    .entry(id)
                    .or_default()
                    .push((at, Some(pick)));
                h.selections.push(pick);
            }
            Field::Indicator => h.indicators.push(values::indicator(s, f, at, class)?),
            Field::Prediction => {
                let p = forecast::prediction(s, fields, at, class)?;
                if p.children == forecast::Expansion::Invalid {
                    h.refused.push(Refusal {
                        at,
                        field: Field::Children,
                        projectile: Some(id),
                        issue: Issue::Projection,
                    });
                }
                h.paths.push(p);
            }
            Field::Warnings if class == HOOK => self.forecasts.links(s, f, at)?,
            Field::Forecast if class == HOOK => self.forecasts.call(s, f, at)?,
            Field::Initialize if class == WARNING => self.forecasts.initialize(s, fields, at)?,
            _ => return Err(Issue::Actor),
        }
        Ok(())
    }

    pub fn finish(mut self, actors: &Actors) -> History {
        let index = &mut self.index;
        index.projectiles.retain(|&id, p| {
            let Some(updated) =
                Lifetime::read(actors, id, p.channel).filter(|v| v.opening == p.opening)
            else {
                return false;
            };
            *p = updated;
            true
        });
        let mut h = self.history;
        h.projectiles = index.projectiles.values().cloned().collect();
        h.projectiles.sort_unstable_by_key(|p| p.opening);
        h.maximum_range.retain(|p| actors.consistent(p.source));
        h.collisions.retain(|v| actors.consistent(v.at.source));
        h.movement.retain(|v| actors.consistent(v.at.source));
        h.stops.retain(|v| actors.consistent(v.at.source));
        h.trails.retain(|v| actors.consistent(v.at.source));
        h.selections.retain(|v| actors.consistent(v.at.source));
        h.indicators.retain(|v| actors.consistent(v.at.source));
        h.paths.retain(|v| actors.consistent(v.at.source));
        h.forecasts = self.forecasts.finish(actors);
        for call in self.calls {
            let (at, target) = (call.first, call.target);
            let projectile = index
                .projectiles
                .get(&target)
                .filter(|_| actors.consistent(at.source))
                .ok_or(Issue::Actor);
            match projectile.and_then(|p| call.resolve(p)) {
                Ok(cue) => h.cues.push(cue),
                Err(issue) => h.refused.push(Refusal {
                    at,
                    field: Field::Cue,
                    projectile: Some(target),
                    issue,
                }),
            }
        }
        h.groups = groups::build(&h);
        bolts::collect(&mut h, index, actors);
        h.placements = placements::collect(&h, index, actors);
        h.refused.sort_by_key(|r| r.at.field_row_ordinal);
        h
    }
}
