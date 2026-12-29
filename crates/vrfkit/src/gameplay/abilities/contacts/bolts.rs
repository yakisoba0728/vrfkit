//! Ordered proof for Hunter bolts. In particular, the same millisecond
//! may contain a ricochet, a stop and then a terminal bounce indicator.
use super::{
    Bolt, BoltIssue as Problem, Collision, Cue, CueRole, EXPLOSIVE, Field, History, Indicator,
    IndicatorRole, Issue, Lifetime, Motion, PartialBolt, RECON, REVEAL, Refusal, Ricochet, Status,
    Stop, Terminal, Trail, before_packet, bolt, capture::Index, exact,
};
use crate::gameplay::{actors::Actors, counters::Position};
use std::collections::BTreeMap;

#[derive(Default)]
struct Trace<'a> {
    stops: Vec<Stop>,
    indicators: Vec<Indicator>,
    cues: Vec<&'a Cue>,
    trails: Vec<Trail>,
    counts: Vec<Collision>,
    moves: Vec<Motion>,
    maximum: Vec<Position>,
    invalid: bool,
}

fn one<T>(values: impl IntoIterator<Item = T>, reason: Problem) -> Result<T, Problem> {
    let mut it = values.into_iter();
    let first = it.next().ok_or(reason)?;
    it.next().is_none().then_some(first).ok_or(reason)
}

impl Trace<'_> {
    fn ricochet(&self, indicator: Indicator) -> Result<Ricochet, Problem> {
        let p = indicator.at;
        let t = p.source.time_ms;
        let cue = one(
            self.cues.iter().copied().filter(|c| {
                c.status == Status::Live
                    && c.role == CueRole::Ricochet
                    && c.last.source.time_ms == t
                    && before_packet(c.last, p)
            }),
            Problem::Cue,
        )?;
        let trail = one(
            self.trails.iter().skip(1).copied().filter(|v| {
                v.at.source.time_ms == t
                    && before_packet(p, v.at)
                    && exact(cue.location, v.location)
            }),
            Problem::Trail,
        )?;
        let counter = one(
            self.counts
                .iter()
                .copied()
                .filter(|v| v.at.source.time_ms == t && before_packet(p, v.at)),
            Problem::Counter,
        )?;
        let movement = one(
            self.moves
                .iter()
                .copied()
                .filter(|m| m.at.source.time_ms == t),
            Problem::Movement,
        )?;
        Ok(Ricochet {
            cue: cue.clone(),
            indicator,
            trail,
            counter,
            movement,
        })
    }

    fn terminal(
        &self,
        stop: Stop,
        destroy: Indicator,
        post: Vec<Indicator>,
    ) -> Result<Terminal, Problem> {
        let hit = one(
            self.cues.iter().copied().filter(|c| c.role == CueRole::Hit),
            Problem::Hit,
        )?;
        let indicator = one(post, Problem::Terminal)?;
        if hit.status != Status::Live
            || !self.maximum.is_empty()
            || hit.last.source.time_ms != stop.at.source.time_ms
            || !before_packet(hit.last, stop.at)
            || !before_packet(indicator.at, destroy.at)
            || !exact(indicator.location, destroy.location)
        {
            return Err(Problem::Terminal);
        }
        Ok(Terminal {
            hit: hit.clone(),
            indicator,
            destroy,
        })
    }

    fn destroy(&self, p: &Lifetime) -> Result<Indicator, Problem> {
        let destroyed = one(
            self.indicators
                .iter()
                .copied()
                .filter(|v| v.role == IndicatorRole::Destroy),
            Problem::Destroy,
        )?;
        if Some(destroyed.at.source.time_ms) != p.end_ms {
            return Err(Problem::Destroy);
        }
        Ok(destroyed)
    }

    fn indicators(&self) -> impl Iterator<Item = Indicator> + '_ {
        self.indicators
            .iter()
            .copied()
            .filter(|v| v.role == IndicatorRole::Bounce)
    }

    fn read(&self, p: &Lifetime, x: &Index, actors: &Actors) -> Result<Bolt, Problem> {
        if self.invalid {
            return Err(Problem::Rival);
        }
        let owner = x.owners.get(&p.actor).ok_or(Problem::Owner)?;
        let &[(owner_write, Some(id))] = owner.as_slice() else {
            return Err(Problem::Owner);
        };
        let owner = x.life(actors, id).ok_or(Problem::Owner)?;
        let recon = p.path.as_ref() == RECON;
        if !owner.includes(owner_write)
            || owner.path.as_ref() != if recon { REVEAL } else { EXPLOSIVE }
        {
            return Err(Problem::Owner);
        }
        let selection = x
            .states
            .get(&id)
            .and_then(|v| v.iter().rev().find(|(at, _)| at.precedes(owner_write)))
            .and_then(|(_, s)| *s);
        let stop = one(self.stops.iter().copied(), Problem::Stop)?;
        if !owner_write.precedes(stop.at) {
            return Err(Problem::Stop);
        }
        let destroy = self.destroy(p)?;
        if !before_packet(stop.at, destroy.at) {
            return Err(Problem::Destroy);
        }
        let (mut pre, mut post) = (Vec::new(), Vec::new());
        for v in self.indicators() {
            if before_packet(v.at, stop.at) {
                pre.push(v);
            } else if before_packet(stop.at, v.at) && v.at.source.time_ms == stop.at.source.time_ms
            {
                post.push(v);
            } else {
                return Err(Problem::PacketOrder);
            }
        }
        let launch = *self
            .trails
            .first()
            .filter(|t| t.at.source.time_ms == p.start_ms)
            .ok_or(Problem::Launch)?;
        if self.trails.len() != pre.len() + 1 {
            return Err(Problem::TrailCount);
        }
        if self.cues.iter().any(|c| {
            c.status != Status::Live || !matches!(c.role, CueRole::Ricochet | CueRole::Hit)
        }) || self
            .cues
            .iter()
            .filter(|c| c.role == CueRole::Ricochet)
            .count()
            != pre.len()
        {
            return Err(Problem::Cue);
        }
        let mut ricochets = Vec::new();
        for (i, ind) in pre.into_iter().enumerate() {
            let r = self.ricochet(ind)?;
            if r.trail.at != self.trails[i + 1].at {
                return Err(Problem::Trail);
            }
            ricochets.push(r);
        }
        let (terminal, maximum_range) =
            if post.is_empty() && self.cues.iter().all(|c| c.role != CueRole::Hit) {
                let maximum = one(self.maximum.iter().copied(), Problem::MaximumRange)?;
                if !before_packet(stop.at, maximum) || !before_packet(maximum, destroy.at) {
                    return Err(Problem::MaximumRange);
                }
                (None, Some(maximum))
            } else {
                (Some(self.terminal(stop, destroy, post)?), None)
            };
        let expected = ricochets.len() + usize::from(recon && terminal.is_some());
        if self.counts.last().map_or(0, |c| c.count as usize) != expected
            || self
                .counts
                .iter()
                .skip(1)
                .any(|c| c.delta().is_none_or(|v| v == 0))
            || self.counts.first().is_some_and(|c| c.count == 0)
        {
            return Err(Problem::CounterTotal);
        }
        Ok(Bolt {
            projectile: p.clone(),
            owner,
            owner_write,
            selection,
            launch,
            ricochets,
            stop,
            destroy,
            terminal,
            maximum_range,
        })
    }

    fn partial(&self, p: &Lifetime, issue: Problem) -> PartialBolt {
        let mut part = PartialBolt {
            projectile: p.clone(),
            issue,
            stop: None,
            ricochets: Vec::new(),
            terminal: None,
        };
        if matches!(issue, Problem::Rival | Problem::Owner | Problem::Stop) {
            return part;
        }
        let [stop] = self.stops.as_slice() else {
            return part;
        };
        part.stop = Some(*stop);
        let mut pre = BTreeMap::<u32, Vec<Indicator>>::new();
        let mut post = Vec::new();
        for v in self.indicators() {
            if before_packet(v.at, stop.at) {
                pre.entry(v.at.source.time_ms).or_default().push(v);
            } else if before_packet(stop.at, v.at) && v.at.source.time_ms == stop.at.source.time_ms
            {
                post.push(v);
            }
        }
        if self
            .trails
            .first()
            .is_some_and(|v| v.at.source.time_ms == p.start_ms)
        {
            for list in pre.values() {
                if let [v] = list.as_slice() {
                    if let Ok(r) = self.ricochet(*v) {
                        part.ricochets.push(r);
                    }
                }
            }
        }
        if let Ok(destroy) = self.destroy(p) {
            part.terminal = self.terminal(*stop, destroy, post).ok();
        }
        part
    }

    fn first(&self, owner: Option<Position>) -> Option<Position> {
        [
            owner,
            self.trails.first().map(|v| v.at),
            self.stops.first().map(|v| v.at),
            self.indicators.first().map(|v| v.at),
        ]
        .into_iter()
        .flatten()
        .min_by_key(|p| p.field_row_ordinal)
    }
}

pub(super) fn collect(h: &mut History, x: &Index, actors: &Actors) {
    let mut traces: BTreeMap<_, _> = h
        .projectiles
        .iter()
        .filter(|p| bolt(&p.path))
        .map(|p| (p.actor, Trace::default()))
        .collect();
    if traces.is_empty() {
        return;
    }
    for r in &h.refused {
        if matches!(
            r.field,
            Field::Stop
                | Field::Indicator
                | Field::MaximumRange
                | Field::Counter
                | Field::Trail
                | Field::Cue
        ) {
            if let Some(t) = r.projectile.and_then(|id| traces.get_mut(&id)) {
                t.invalid = true;
            }
        }
    }
    for v in &h.cues {
        if let Some(t) = traces.get_mut(&v.projectile.actor) {
            t.cues.push(v);
        }
    }
    for &at in &h.maximum_range {
        if let Some(t) = traces.get_mut(&at.source.actor_net_guid) {
            t.maximum.push(at);
        }
    }
    for &v in &h.stops {
        if let Some(t) = traces.get_mut(&v.at.source.actor_net_guid) {
            t.stops.push(v);
        }
    }
    for &v in &h.trails {
        if let Some(t) = traces.get_mut(&v.at.source.actor_net_guid) {
            t.trails.push(v);
        }
    }
    for &v in &h.collisions {
        if let Some(t) = traces.get_mut(&v.at.source.actor_net_guid) {
            t.counts.push(v);
        }
    }
    for &v in &h.movement {
        if let Some(t) = traces.get_mut(&v.at.source.actor_net_guid) {
            t.moves.push(v);
        }
    }
    for &v in &h.indicators {
        if let Some(t) = traces.get_mut(&v.at.source.actor_net_guid) {
            t.indicators.push(v);
        }
    }
    for p in &h.projectiles {
        let Some(t) = traces.get(&p.actor) else {
            continue;
        };
        match t.read(p, x, actors) {
            Ok(b) => h.bolts.push(b),
            Err(issue) => {
                h.partial_bolts.push(t.partial(p, issue));
                let owner = x.owners.get(&p.actor).and_then(|v| v.first()).map(|v| v.0);
                if let Some(at) = t.first(owner) {
                    h.refused.push(Refusal {
                        at,
                        field: Field::Bolt,
                        projectile: Some(p.actor),
                        issue: Issue::Incomplete(issue),
                    });
                }
            }
        }
    }
}
