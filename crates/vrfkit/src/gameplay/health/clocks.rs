//! Keep replay, transform and network clocks independent. The transform
//! field can share its replay millisecond with several calls and writes.

use super::{Call, Coverage, Evidence, EvidenceKind, EvidenceValue, History, Update};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ClockBasis {
    /// Exactly one valid transform write on the same channel in the tick.
    Unique,
    /// Every call and clock in the tick alternated in packet and row order.
    Alternating,
}

/// A corroborating transform write. The ordinal indexes the main fields.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Reading {
    pub basis: ClockBasis,
    pub row_ordinal: u64,
    pub transform_time: f32,
}

/// All candidate field ordinals and the chosen clock, when unambiguous.
#[derive(Debug, Default, Clone, PartialEq)]
#[non_exhaustive]
pub struct Clock {
    pub rows: Vec<u64>,
    pub reading: Option<Reading>,
}

/// Times between two adjacent leading observations from the same source.
/// A zero or negative elapsed time supplies no rate.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Interval {
    /// Indices in [`History::calls`].
    pub call: usize,
    pub previous: usize,
    pub section_net_guid: u32,
    pub change_for_comparison: f64,
    pub balance_difference: f64,
    pub replay_ms: u32,
    pub transform_seconds: Option<f64>,
    pub net_seconds: Option<f64>,
}

impl Interval {
    fn rate(&self, seconds: f64) -> Option<f64> {
        (seconds > 0.).then(|| self.change_for_comparison / seconds)
    }

    /// Comparison change per replay second.
    #[must_use]
    pub fn per_replay_second(&self) -> Option<f64> {
        self.rate(f64::from(self.replay_ms) / 1000.)
    }

    #[must_use]
    pub fn per_transform_second(&self) -> Option<f64> {
        self.rate(self.transform_seconds?)
    }

    #[must_use]
    pub fn per_net_second(&self) -> Option<f64> {
        self.rate(self.net_seconds?)
    }
}

#[derive(Debug, Default)]
pub(super) struct Tick {
    calls: Vec<usize>,
    writes: Vec<usize>,
}

pub(super) type Ticks = BTreeMap<(u32, u32), Tick>;

impl Tick {
    // A refusal also participates in the matching tick. Otherwise filtering
    // could make an ambiguous pair look like a unique clock.
    pub(super) fn collect(calls: &[Call], evidence: &mut Vec<Evidence>) -> Ticks {
        let mut ticks = Ticks::new();
        for (i, c) in calls.iter().enumerate() {
            if !matches!(c.update(), Some(Update::Damage(_))) {
                ticks
                    .entry((c.source.actor_net_guid, c.source.time_ms))
                    .or_default()
                    .calls
                    .push(i);
            }
        }
        let mut index = 0;
        evidence.retain(|e| {
            if e.kind == EvidenceKind::TransformTime {
                let Some(tick) = ticks.get_mut(&(e.source.actor_net_guid, e.source.time_ms)) else {
                    return false;
                };
                tick.writes.push(index);
            }
            index += 1;
            true
        });
        ticks
    }

    fn reading(&self, calls: &[Call], index: usize, evidence: &[Evidence]) -> Option<Reading> {
        let current = &calls[index];
        let time = |e: &Evidence| match e.value {
            Some(EvidenceValue::TransformTime(t)) => Some(t),
            _ => None,
        };
        if let &[one] = self.writes.as_slice() {
            let e = &evidence[one];
            return (e.source.channel_index == current.source.channel_index).then_some(Reading {
                basis: ClockBasis::Unique,
                row_ordinal: e.row_ordinal,
                transform_time: time(e)?,
            });
        }
        if !matches!(self.writes.len(), 2 | 3)
            || self.calls.len() != self.writes.len()
            || !matches!(
                current.update(),
                Some(Update::Heal(_) | Update::OverhealDecay(_))
            )
        {
            return None;
        }
        let mut previous: Option<(&Evidence, f32)> = None;
        let mut result = None;
        for (&i, &w) in self.calls.iter().zip(&self.writes) {
            let call = &calls[i];
            let row = &evidence[w];
            let now = time(row)?;
            if call.result.is_err()
                || call.route != current.route
                || call.source.channel_index != row.source.channel_index
                || call.fields.end > row.row_ordinal
                || call.source.packet_id >= row.source.packet_id
                || previous.is_some_and(|(p, t)| {
                    p.row_ordinal >= call.fields.start
                        || p.source.packet_id >= call.source.packet_id
                        || t >= now
                })
            {
                return None;
            }
            if i == index {
                result = Some(Reading {
                    basis: ClockBasis::Alternating,
                    row_ordinal: row.row_ordinal,
                    transform_time: now,
                });
            }
            previous = Some((row, now));
        }
        result
    }

    pub(super) fn clock(
        &self,
        calls: &[Call],
        index: usize,
        evidence: &[Evidence],
        stats: &mut Coverage,
    ) -> Clock {
        let reading = self.reading(calls, index, evidence);
        match reading.map(|r| r.basis) {
            Some(ClockBasis::Unique) => stats.unique_clocks += 1,
            Some(ClockBasis::Alternating) => stats.alternating_clocks += 1,
            None if self.writes.len() > 1 => stats.ambiguous_clocks += 1,
            None => stats.missing_clocks += 1,
        }
        Clock {
            rows: self
                .writes
                .iter()
                .map(|&i| evidence[i].row_ordinal)
                .collect(),
            reading,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    Section(u32, i32),
    Heal(u32, u32, u32),
    Decay(u32, u32, u32),
}

fn source(c: &Call) -> Option<Source> {
    match c.update()? {
        Update::SectionLifeChange(s)
            if s.character == c.source.actor_net_guid && s.character != 0 =>
        {
            Some(Source::Section(s.character, s.respawn_number))
        }
        Update::Heal(h) => Some(Source::Heal(
            h.event_instigator?,
            h.event_instigator_pawn?,
            h.heal_causer?,
        )),
        Update::OverhealDecay(d) => Some(Source::Decay(
            d.event_instigator,
            d.event_instigator_pawn,
            d.decay_causer,
        )),
        _ => None,
    }
    .filter(|s| match *s {
        Source::Section(..) => true,
        Source::Heal(a, b, c) | Source::Decay(a, b, c) => a != 0 && b != 0 && c != 0,
    })
}

fn net(c: &Call) -> Option<f64> {
    match c.update()? {
        Update::SectionLifeChange(s) => Some(f64::from(s.net_timestamp)),
        _ => None,
    }
}

impl History {
    pub(super) fn compare_intervals(&mut self) {
        let mut latest = BTreeMap::new();
        for link in &self.links {
            let c = &self.calls[link.call];
            let Some(first) = self.balances[c.balances.clone()].first() else {
                continue;
            };
            let section = first.section.component_net_guid;
            if first.repeated_reference || section == 0 {
                continue;
            }
            let Some(sender) = source(c) else { continue };
            let key = (c.source.actor_net_guid, c.source.object_net_guid, section);
            let clock = link.clock.reading.map(|r| f64::from(r.transform_time));
            let Some((prior, other, before)) = latest.insert(key, (link.call, sender, clock))
            else {
                continue;
            };
            let Some(previous) = first.previous.map(|p| &self.balances[p]) else {
                continue;
            };
            if prior != previous.call || other != sender {
                continue;
            }
            let last = &self.calls[prior];
            self.intervals.push(Interval {
                call: link.call,
                previous: prior,
                section_net_guid: section,
                change_for_comparison: first.change_for_comparison,
                balance_difference: f64::from(first.section.life_result)
                    - f64::from(previous.section.life_result),
                replay_ms: c.source.time_ms - last.source.time_ms,
                transform_seconds: clock.zip(before).map(|(a, b)| a - b),
                net_seconds: net(c).zip(net(last)).map(|(a, b)| a - b),
            });
        }
    }
}
