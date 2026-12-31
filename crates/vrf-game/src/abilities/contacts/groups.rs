#![forbid(unsafe_code)]

//! A cue is related to the target projectile, not its reporting actor.
//! Continuation requires a strictly later moving packet before the first stop.
use super::{CounterGroup, Field, History, Motion, Position, before_packet};
use std::collections::{BTreeMap, BTreeSet};
type Key = (u32, u32);
fn key(at: Position) -> Key {
    (at.source.actor_net_guid, at.source.time_ms)
}
impl CounterGroup {
    fn new((actor, time_ms): Key) -> Self {
        Self {
            actor,
            time_ms,
            counters: Vec::new(),
            cues: Vec::new(),
            movement: Vec::new(),
            stops: Vec::new(),
            later_moving: None,
            contested: false,
        }
    }
    fn first(&self) -> u64 {
        let a = self.counters.first().map(|v| v.at);
        let b = self.cues.first().map(|v| v.first);
        a.into_iter()
            .chain(b)
            .map(|at| at.field_row_ordinal)
            .min()
            .unwrap_or(u64::MAX)
    }
    fn latest_packet(&self) -> u32 {
        self.cues
            .iter()
            .map(|c| c.last)
            .chain(self.counters.iter().map(|n| n.at))
            .map(|p| p.source.packet_id)
            .max()
            .unwrap_or(0)
    }
}
pub(super) fn build(h: &History) -> Vec<CounterGroup> {
    let mut groups = BTreeMap::new();
    for &n in &h.collisions {
        let k = key(n.at);
        groups
            .entry(k)
            .or_insert_with(|| CounterGroup::new(k))
            .counters
            .push(n);
    }
    for cue in h.live_bounces() {
        let k = (cue.projectile.actor, cue.first.source.time_ms);
        groups
            .entry(k)
            .or_insert_with(|| CounterGroup::new(k))
            .cues
            .push(cue.clone());
    }
    let mut blocked = BTreeSet::new();
    for r in &h.refused {
        let Some(id) = r.projectile else {
            continue;
        };
        match r.field {
            Field::Stop | Field::Movement => {
                blocked.insert(id);
            }
            Field::Cue | Field::Counter => {
                if let Some(group) = groups.get_mut(&(id, r.at.source.time_ms)) {
                    group.contested = true;
                }
            }
            _ => {}
        }
    }
    let mut limits = BTreeMap::new();
    for &stop in &h.stops {
        limits
            .entry(stop.at.source.actor_net_guid)
            .or_insert(stop.at);
        if let Some(group) = groups.get_mut(&key(stop.at)) {
            group.stops.push(stop);
        }
    }
    let mut active = BTreeMap::<u32, Vec<Motion>>::new();
    for &m in &h.movement {
        let k = key(m.at);
        if let Some(group) = groups.get_mut(&k) {
            group.movement.push(m);
        }
        if m.moving()
            && !blocked.contains(&k.0)
            && limits
                .get(&k.0)
                .is_none_or(|&stop| k.1 < stop.source.time_ms && before_packet(m.at, stop))
        {
            active.entry(k.0).or_default().push(m);
        }
    }
    let mut records: Vec<_> = groups.into_values().collect();
    for g in &mut records {
        if let Some(motions) = active.get(&g.actor) {
            let last = g.latest_packet();
            let i = motions.partition_point(|m| {
                m.at.source.time_ms <= g.time_ms || m.at.source.packet_id <= last
            });
            g.later_moving = motions.get(i).copied();
        }
    }
    records.sort_by_key(CounterGroup::first);
    records
}
