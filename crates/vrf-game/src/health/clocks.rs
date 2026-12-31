#![forbid(unsafe_code)]

//! Transform readings are comparable only within an unambiguous tick.
//! Distinct replay, transform and net clocks never substitute for one another.
use super::{Call, Coverage, Evidence, EvidenceKind, EvidenceValue, History, Update};
use vrf_records::FxHashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ClockBasis {
    Unique,
    Alternating,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reading {
    pub basis: ClockBasis,
    pub row_ordinal: u64,
    pub transform_time: f32,
}

#[derive(Clone, Default, Debug, PartialEq)]
pub struct Clock {
    pub rows: Vec<u64>,
    pub reading: Option<Reading>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Interval {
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
        (seconds > 0.0).then(|| self.change_for_comparison / seconds)
    }
    pub fn per_replay_second(&self) -> Option<f64> {
        self.rate(f64::from(self.replay_ms) / 1000.0)
    }
    pub fn per_transform_second(&self) -> Option<f64> {
        self.rate(self.transform_seconds?)
    }
    pub fn per_net_second(&self) -> Option<f64> {
        self.rate(self.net_seconds?)
    }
}

#[derive(Default)]
pub(super) struct Tick {
    calls: Vec<usize>,
    writes: Vec<usize>,
}

pub(super) fn index(calls: &[Call], writes: &mut Vec<Evidence>) -> FxHashMap<(u32, u32), Tick> {
    let mut ticks = FxHashMap::<_, Tick>::default();
    for (i, call) in calls.iter().enumerate() {
        if !matches!(call.update(), Some(Update::Damage(_))) {
            ticks
                .entry((call.source.actor_net_guid, call.source.time_ms))
                .or_default()
                .calls
                .push(i);
        }
    }
    let mut retained = 0;
    writes.retain(|e| {
        if e.kind == EvidenceKind::TransformTime {
            let Some(tick) = ticks.get_mut(&(e.source.actor_net_guid, e.source.time_ms)) else {
                return false;
            };
            tick.writes.push(retained);
        }
        retained += 1;
        true
    });
    ticks
}

fn reading(call: &Call, row: &Evidence, basis: ClockBasis) -> Option<Reading> {
    let EvidenceValue::TransformTime(transform_time) = row.value? else {
        return None;
    };
    (call.source.channel_index == row.source.channel_index).then_some(Reading {
        basis,
        transform_time,
        row_ordinal: row.row_ordinal,
    })
}

impl Tick {
    fn resolve(&self, calls: &[Call], index: usize, writes: &[Evidence]) -> Option<Reading> {
        let current = &calls[index];
        if let &[i] = self.writes.as_slice() {
            return reading(current, &writes[i], ClockBasis::Unique);
        }
        if !(2..=3).contains(&self.writes.len())
            || self.calls.len() != self.writes.len()
            || !matches!(
                current.update(),
                Some(Update::Heal(_) | Update::OverhealDecay(_))
            )
        {
            return None;
        }
        let mut last: Option<(Reading, u32)> = None;
        let mut answer = None;
        for (&i, &w) in self.calls.iter().zip(&self.writes) {
            let (call, write) = (&calls[i], &writes[w]);
            let next = reading(call, write, ClockBasis::Alternating)?;
            if call.result.is_err()
                || call.route != current.route
                || call.fields.end > write.row_ordinal
                || call.source.packet_id >= write.source.packet_id
                || last.is_some_and(|(r, p)| {
                    r.row_ordinal >= call.fields.start
                        || p >= call.source.packet_id
                        || r.transform_time >= next.transform_time
                })
            {
                return None;
            }
            if i == index {
                answer = Some(next);
            }
            last = Some((next, write.source.packet_id));
        }
        answer
    }

    pub(super) fn clock(
        &self,
        calls: &[Call],
        index: usize,
        writes: &[Evidence],
        coverage: &mut Coverage,
    ) -> Clock {
        let reading = self.resolve(calls, index, writes);
        match reading.map(|r| r.basis) {
            Some(ClockBasis::Unique) => coverage.unique_clocks += 1,
            Some(ClockBasis::Alternating) => coverage.alternating_clocks += 1,
            None if self.writes.len() > 1 => coverage.ambiguous_clocks += 1,
            None => coverage.missing_clocks += 1,
        }
        Clock {
            reading,
            rows: self.writes.iter().map(|&i| writes[i].row_ordinal).collect(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    Section(u32, i32),
    Heal([u32; 3]),
    Decay([u32; 3]),
}

fn source(call: &Call) -> Option<Source> {
    match call.update()? {
        Update::SectionLifeChange(s)
            if s.character != 0 && s.character == call.source.actor_net_guid =>
        {
            Some(Source::Section(s.character, s.respawn_number))
        }
        Update::Heal(h) => {
            let values = [
                h.event_instigator?,
                h.event_instigator_pawn?,
                h.heal_causer?,
            ];
            (!values.contains(&0)).then_some(Source::Heal(values))
        }
        Update::OverhealDecay(d) => {
            let values = [d.event_instigator, d.event_instigator_pawn, d.decay_causer];
            (!values.contains(&0)).then_some(Source::Decay(values))
        }
        _ => None,
    }
}

fn net(call: &Call) -> Option<f64> {
    let Update::SectionLifeChange(section) = call.update()? else {
        return None;
    };
    Some(f64::from(section.net_timestamp))
}

impl History {
    pub(super) fn compare_intervals(&mut self) {
        let mut latest = FxHashMap::default();
        for link in &self.links {
            let row = &self.calls[link.call];
            let Some(first) = self.balances[row.balances.clone()].first() else {
                continue;
            };
            let section = first.section.component_net_guid;
            if section == 0 || first.repeated_reference {
                continue;
            }
            let Some(sender) = source(row) else { continue };
            let key = (
                row.source.actor_net_guid,
                row.source.object_net_guid,
                section,
            );
            let time = link.clock.reading.map(|r| f64::from(r.transform_time));
            let Some((previous, old_source, old_time)) =
                latest.insert(key, (link.call, sender, time))
            else {
                continue;
            };
            let Some(last) = first.previous.map(|p| &self.balances[p]) else {
                continue;
            };
            if previous != last.call || old_source != sender {
                continue;
            }
            let prior = &self.calls[previous];
            self.intervals.push(Interval {
                call: link.call,
                previous,
                section_net_guid: section,
                change_for_comparison: first.change_for_comparison,
                balance_difference: f64::from(first.section.life_result)
                    - f64::from(last.section.life_result),
                replay_ms: row.source.time_ms - prior.source.time_ms,
                transform_seconds: time.zip(old_time).map(|(a, b)| a - b),
                net_seconds: net(row).zip(net(prior)).map(|(a, b)| a - b),
            });
        }
    }
}
