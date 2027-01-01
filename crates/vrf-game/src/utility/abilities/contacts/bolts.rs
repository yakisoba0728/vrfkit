#![forbid(unsafe_code)]

//! Certify an entire bolt only with one owner, a complete sequence of
//! bounces and an unambiguous hit or range termination. Keep independently
//! verifiable parts even if the full certificate fails.
use super::{
    Bolt, BoltIssue as Problem, Collision, Cue, CueRole, EXPLOSIVE, Field, History, Indicator,
    IndicatorRole, Issue, Lifetime, Motion, PartialBolt, Position, RECON, REVEAL, Refusal,
    Ricochet, Status, Stop, Terminal, Trail, before_packet, bolt, capture::Index, exact,
};
use crate::{actors::Actors, projection::one};
use std::collections::BTreeMap;

#[derive(Default)]
struct Trace<'a> {
    stops: Vec<Stop>,
    indicators: Vec<Indicator>,
    cues: Vec<&'a Cue>,
    trails: Vec<Trail>,
    counters: Vec<Collision>,
    motion: Vec<Motion>,
    limits: Vec<Position>,
    contested: bool,
}
#[derive(Default)]
struct Bounces {
    before: Vec<Indicator>,
    after: Vec<Indicator>,
    unordered: bool,
}

fn single<T: Copy>(items: &[T], issue: Problem) -> Result<T, Problem> {
    match items {
        [value] => Ok(*value),
        _ => Err(issue),
    }
}
impl Trace<'_> {
    fn partition(&self, stop: Stop) -> Bounces {
        let mut parts = Bounces::default();
        for &v in self
            .indicators
            .iter()
            .filter(|v| v.role == IndicatorRole::Bounce)
        {
            if before_packet(v.at, stop.at) {
                parts.before.push(v);
            } else if before_packet(stop.at, v.at) && v.at.source.time_ms == stop.at.source.time_ms
            {
                parts.after.push(v);
            } else {
                parts.unordered = true;
            }
        }
        parts
    }
    fn bounce(&self, indicator: Indicator) -> Result<Ricochet, Problem> {
        let at = indicator.at;
        let time = at.source.time_ms;
        let cue = one(self.cues.iter().copied().filter(|c| {
            c.status == Status::Live
                && c.role == CueRole::Ricochet
                && c.last.source.time_ms == time
                && before_packet(c.last, at)
        }))
        .ok_or(Problem::Cue)?;
        let trail = one(self.trails.iter().skip(1).filter(|t| {
            t.at.source.time_ms == time
                && before_packet(at, t.at)
                && exact(t.location, cue.location)
        }))
        .copied()
        .ok_or(Problem::Trail)?;
        let counter = one(self
            .counters
            .iter()
            .filter(|n| n.at.source.time_ms == time && before_packet(at, n.at)))
        .copied()
        .ok_or(Problem::Counter)?;
        let movement = one(self.motion.iter().filter(|v| v.at.source.time_ms == time))
            .copied()
            .ok_or(Problem::Movement)?;
        Ok(Ricochet {
            indicator,
            cue: cue.clone(),
            counter,
            trail,
            movement,
        })
    }
    fn destroy(&self, life: &Lifetime) -> Result<Indicator, Problem> {
        one(self
            .indicators
            .iter()
            .filter(|v| v.role == IndicatorRole::Destroy))
        .copied()
        .filter(|v| life.end_ms == Some(v.at.source.time_ms))
        .ok_or(Problem::Destroy)
    }
    fn hit(
        &self,
        stop: Stop,
        destroy: Indicator,
        after: &[Indicator],
    ) -> Result<Terminal, Problem> {
        let hit = one(self.cues.iter().copied().filter(|c| c.role == CueRole::Hit))
            .ok_or(Problem::Hit)?;
        let indicator = single(after, Problem::Terminal)?;
        if hit.status != Status::Live
            || !self.limits.is_empty()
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
    fn complete(&self, life: &Lifetime, index: &Index, actors: &Actors) -> Result<Bolt, Problem> {
        if self.contested {
            return Err(Problem::Rival);
        }
        let Some(&[(owner_write, Some(id))]) = index.owners.get(&life.actor).map(Vec::as_slice)
        else {
            return Err(Problem::Owner);
        };
        let recon = life.path.as_ref() == RECON;
        let class = if recon { REVEAL } else { EXPLOSIVE };
        let owner = index
            .life(actors, id)
            .filter(|v| v.includes(owner_write) && v.path.as_ref() == class)
            .ok_or(Problem::Owner)?;
        let selection = index
            .states
            .get(&id)
            .and_then(|writes| writes.iter().rfind(|(at, _)| at.precedes(owner_write)))
            .and_then(|(_, v)| *v);
        let stop = single(&self.stops, Problem::Stop)?;
        if !owner_write.precedes(stop.at) {
            return Err(Problem::Stop);
        }
        let destroy = self.destroy(life)?;
        if !before_packet(stop.at, destroy.at) {
            return Err(Problem::Destroy);
        }
        let parts = self.partition(stop);
        if parts.unordered {
            return Err(Problem::PacketOrder);
        }
        let launch = self
            .trails
            .first()
            .copied()
            .filter(|v| v.at.source.time_ms == life.start_ms)
            .ok_or(Problem::Launch)?;
        if self.trails.len() != parts.before.len() + 1 {
            return Err(Problem::TrailCount);
        }
        let mut bounces = 0;
        let mut has_hit = false;
        for cue in &self.cues {
            match (cue.status, cue.role) {
                (Status::Live, CueRole::Ricochet) => bounces += 1,
                (Status::Live, CueRole::Hit) => has_hit = true,
                _ => return Err(Problem::Cue),
            }
        }
        if bounces != parts.before.len() {
            return Err(Problem::Cue);
        }
        let mut ricochets = Vec::with_capacity(bounces);
        for (ind, trail) in parts.before.into_iter().zip(&self.trails[1..]) {
            let step = self.bounce(ind)?;
            if step.trail.at != trail.at {
                return Err(Problem::Trail);
            }
            ricochets.push(step);
        }
        let (terminal, maximum_range) = if has_hit || !parts.after.is_empty() {
            (Some(self.hit(stop, destroy, &parts.after)?), None)
        } else {
            let bound = single(&self.limits, Problem::MaximumRange)?;
            if !before_packet(stop.at, bound) || !before_packet(bound, destroy.at) {
                return Err(Problem::MaximumRange);
            }
            (None, Some(bound))
        };
        let expected = ricochets.len() + usize::from(recon && terminal.is_some());
        if self.counters.last().map_or(0, |n| n.count as usize) != expected
            || self.counters.first().is_some_and(|n| n.count == 0)
            || self
                .counters
                .iter()
                .skip(1)
                .any(|n| n.delta().is_none_or(|d| d == 0))
        {
            return Err(Problem::CounterTotal);
        }
        Ok(Bolt {
            projectile: life.clone(),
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

    fn partial(&self, life: &Lifetime, issue: Problem) -> PartialBolt {
        let mut result = PartialBolt {
            projectile: life.clone(),
            issue,
            stop: None,
            ricochets: Vec::new(),
            terminal: None,
        };
        if matches!(issue, Problem::Rival | Problem::Owner | Problem::Stop) {
            return result;
        }
        let [stop] = self.stops.as_slice() else {
            return result;
        };
        result.stop = Some(*stop);
        let parts = self.partition(*stop);
        if self
            .trails
            .first()
            .is_some_and(|v| v.at.source.time_ms == life.start_ms)
        {
            let mut singletons = BTreeMap::new();
            for v in parts.before {
                singletons
                    .entry(v.at.source.time_ms)
                    .and_modify(|ind| *ind = None)
                    .or_insert(Some(v));
            }
            result.ricochets = singletons
                .into_values()
                .flatten()
                .filter_map(|v| self.bounce(v).ok())
                .collect();
        }
        result.terminal = self
            .destroy(life)
            .and_then(|destroy| self.hit(*stop, destroy, &parts.after))
            .ok();
        result
    }
    fn first(&self, owner: Option<Position>) -> Option<Position> {
        [
            owner,
            self.trails.first().map(|t| t.at),
            self.stops.first().map(|s| s.at),
            self.indicators.first().map(|i| i.at),
        ]
        .into_iter()
        .flatten()
        .min_by_key(|p| p.field_row_ordinal)
    }
}

pub(super) fn collect(h: &mut History, index: &Index, actors: &Actors) {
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
                t.contested = true;
            }
        }
    }
    for cue in &h.cues {
        if let Some(t) = traces.get_mut(&cue.projectile.actor) {
            t.cues.push(cue);
        }
    }
    for &p in &h.maximum_range {
        if let Some(t) = traces.get_mut(&p.source.actor_net_guid) {
            t.limits.push(p);
        }
    }
    macro_rules! gather {
        ($from:ident,$to:ident) => {
            for &v in &h.$from {
                if let Some(trace) = traces.get_mut(&v.at.source.actor_net_guid) {
                    trace.$to.push(v);
                }
            }
        };
    }
    gather!(stops, stops);
    gather!(trails, trails);
    gather!(collisions, counters);
    gather!(movement, motion);
    gather!(indicators, indicators);

    for life in &h.projectiles {
        let id = life.actor;
        let Some(trace) = traces.get(&id) else {
            continue;
        };
        match trace.complete(life, index, actors) {
            Ok(verified) => h.bolts.push(verified),
            Err(issue) => {
                h.partial_bolts.push(trace.partial(life, issue));
                let owner = index
                    .owners
                    .get(&id)
                    .and_then(|w| w.first())
                    .map(|(at, _)| *at);
                if let Some(at) = trace.first(owner) {
                    h.refused.push(Refusal {
                        at,
                        field: Field::Bolt,
                        projectile: Some(id),
                        issue: Issue::Incomplete(issue),
                    });
                }
            }
        }
    }
}
