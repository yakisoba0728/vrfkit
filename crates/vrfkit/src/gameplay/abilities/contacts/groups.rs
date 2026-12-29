//! Millisecond groups preserve all source observations. A strictly later
//! motion corroborates continued movement without assigning a contact point.
use super::{CounterGroup, Field, History, Motion};
use crate::gameplay::counters::Position;
use std::collections::{BTreeMap, BTreeSet};

fn key(p: Position) -> (u32, u32) {
    (p.source.actor_net_guid, p.source.time_ms)
}

impl CounterGroup {
    fn new((actor, time_ms): (u32, u32)) -> Self {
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
        self.counters
            .first()
            .map(|c| c.at.field_row_ordinal)
            .into_iter()
            .chain(self.cues.first().map(|v| v.first.field_row_ordinal))
            .min()
            .unwrap_or(u64::MAX)
    }
    fn packet(&self) -> u32 {
        self.counters
            .iter()
            .map(|c| c.at.source.packet_id)
            .chain(self.cues.iter().map(|v| v.last.source.packet_id))
            .max()
            .unwrap_or(0)
    }
}

pub(super) fn build(h: &History) -> Vec<CounterGroup> {
    let mut groups = BTreeMap::new();
    for &c in &h.collisions {
        let k = key(c.at);
        groups
            .entry(k)
            .or_insert_with(|| CounterGroup::new(k))
            .counters
            .push(c);
    }
    for cue in h.live_bounces() {
        let k = (cue.projectile.actor, cue.first.source.time_ms);
        groups
            .entry(k)
            .or_insert_with(|| CounterGroup::new(k))
            .cues
            .push(cue.clone());
    }
    let mut stops = BTreeMap::new();
    for &stop in &h.stops {
        stops
            .entry(stop.at.source.actor_net_guid)
            .or_insert(stop.at);
        if let Some(g) = groups.get_mut(&key(stop.at)) {
            g.stops.push(stop);
        }
    }
    let mut moves = BTreeMap::<u32, Vec<Motion>>::new();
    for &v in &h.movement {
        if let Some(g) = groups.get_mut(&key(v.at)) {
            g.movement.push(v);
        }
        if v.moving() {
            let actor = v.at.source.actor_net_guid;
            if stops.get(&actor).is_none_or(|&p| {
                v.at.source.time_ms < p.source.time_ms && super::before_packet(v.at, p)
            }) {
                moves.entry(actor).or_default().push(v);
            }
        }
    }
    let mut disputed = BTreeSet::new();
    for r in &h.refused {
        let Some(id) = r.projectile else { continue };
        if matches!(r.field, Field::Movement | Field::Stop) {
            disputed.insert(id);
        }
        if matches!(r.field, Field::Counter | Field::Cue) {
            if let Some(g) = groups.get_mut(&(id, r.at.source.time_ms)) {
                g.contested = true;
            }
        }
    }
    let mut output = Vec::with_capacity(groups.len());
    for mut g in groups.into_values() {
        if !disputed.contains(&g.actor) {
            let packet = g.packet();
            if let Some(series) = moves.get(&g.actor) {
                let pos = series.partition_point(|v| {
                    v.at.source.time_ms <= g.time_ms || v.at.source.packet_id <= packet
                });
                g.later_moving = series.get(pos).copied();
            }
        }
        output.push(g);
    }
    output.sort_by_key(CounterGroup::first);
    output
}
