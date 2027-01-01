#![forbid(unsafe_code)]

//! Match cumulative HealingDone statistics to positive heal calls with a
//! unique prefix sum. Once a series loses its baseline it stays unresolved.
use super::{Delta, Error, History, Result, RoundStart, Slot, Statistic, health, loadout::Loadout};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Binding {
    NoOrigin,
    NoSender,
    NoController,
    NoRecipient,
    NoRound,
    NoInventory,
    Bound,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Counter {
    pub change: usize,
    pub target: usize,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Heal {
    pub link: usize,
    pub round: Option<RoundStart>,
    pub inventory: Option<Slot>,
    pub binding: Binding,
    pub counter: Option<Counter>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Reason {
    NoCaster,
    InheritedValue,
    PriorUnresolved,
    AmbiguousTarget,
    Nonincrease,
    NoPrecedingCall,
    NoEqualSum,
    AmbiguousSum,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct Comparison {
    pub from_zero: bool,
    pub equal_prefixes: usize,
    pub all_preceding: Option<f32>,
    pub minus_100_ms: Option<f32>,
    pub plus_100_ms: Option<f32>,
}
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Proof {
    pub comparison: Comparison,
    pub calls: Vec<usize>,
    pub lag_ms: u32,
    pub first_minus_observation_ms: i64,
    pub one_fewer: f32,
    pub one_more: Option<f32>,
}
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Prefix {
    Unique(Proof),
    Unchanged,
    Unresolved(Reason, Option<Comparison>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    pawn: u32,
    state: u32,
    round: i64,
    slot: u8,
    recipient: u32,
}
impl Key {
    fn new(body: health::Body, round: impl Into<i64>, slot: u8, recipient: u32) -> Self {
        Self {
            pawn: body.character_net_guid,
            state: body.player_state_net_guid,
            round: round.into(),
            slot,
            recipient,
        }
    }
}
#[derive(Clone, Copy)]
struct Point {
    row: u64,
    ms: u32,
    packet: u32,
}
impl Point {
    fn precedes(self, at: Self) -> bool {
        self.row < at.row && self.ms <= at.ms && self.packet <= at.packet
    }
}
struct Contribution {
    index: usize,
    end: Point,
    value: f32,
}
#[derive(Default)]
struct Series {
    calls: Vec<Contribution>,
    used: usize,
    prior: Option<Point>,
    broken: bool,
}
impl Series {
    fn record(&mut self, index: usize, call: &health::Call, value: f32) -> Result<()> {
        let start = Point {
            row: call.fields.start,
            ms: call.source.time_ms,
            packet: call.source.packet_id,
        };
        if call.fields.is_empty()
            || !value.is_finite()
            || value <= 0.
            || self.calls.last().is_some_and(|c| !c.end.precedes(start))
        {
            return Err(Error::Counter);
        }
        let end = Point {
            row: call.fields.end - 1,
            ..start
        };
        self.calls.push(Contribution { index, end, value });
        Ok(())
    }

    fn resolve(&mut self, delta: Delta, at: Point, observed: u32) -> Result<Prefix> {
        if self.prior.replace(at).is_some_and(|p| !p.precedes(at)) {
            return Err(Error::Counter);
        }
        let mut proof = Comparison {
            from_zero: delta.previous.is_none(),
            ..Comparison::default()
        };
        let calls = &self.calls[self.used..];
        let before = calls.partition_point(|c| c.end.precedes(at));
        let initial = delta.previous.map_or(0., |p| p.value);
        let target = delta.current.value;
        let failure = if self.broken {
            Reason::PriorUnresolved
        } else if delta.ambiguous {
            Reason::AmbiguousTarget
        } else if target <= initial {
            Reason::Nonincrease
        } else if before == 0 {
            Reason::NoPrecedingCall
        } else {
            let early = calls.partition_point(|c| u64::from(c.end.ms) + 100 <= u64::from(at.ms));
            let late = calls.partition_point(|c| c.end.ms <= at.ms.saturating_add(100));
            let limit = late.max(before + 1).min(calls.len());
            // Compute in f32 and in call order. Rounding can make two
            // positive prefixes equal, which invalidates uniqueness.
            let mut sum = initial;
            let mut hit = 0;
            let mut smaller = 0.;
            let mut larger = None;
            if early == 0 {
                proof.minus_100_ms = Some(initial)
            }
            for (i, c) in calls.iter().take(limit).enumerate() {
                let prior = sum;
                sum += c.value;
                if !sum.is_finite() {
                    return Err(Error::Counter);
                }
                let n = i + 1;
                if n == early {
                    proof.minus_100_ms = Some(sum)
                }
                if n == late {
                    proof.plus_100_ms = Some(sum)
                }
                if n == before {
                    proof.all_preceding = Some(sum)
                }
                if i == hit && hit != 0 {
                    larger = Some(sum)
                }
                if n <= before && sum == target {
                    proof.equal_prefixes += 1;
                    smaller = prior;
                    hit = n;
                }
            }
            match proof.equal_prefixes {
                0 => Reason::NoEqualSum,
                1 => {
                    self.used += hit;
                    return Ok(Prefix::Unique(Proof {
                        comparison: proof,
                        calls: calls[..hit].iter().map(|c| c.index).collect(),
                        lag_ms: at.ms - calls[hit - 1].end.ms,
                        first_minus_observation_ms: i64::from(calls[0].end.ms)
                            - i64::from(observed),
                        one_fewer: smaller,
                        one_more: larger,
                    }));
                }
                _ => Reason::AmbiguousSum,
            }
        };
        self.broken = true;
        Ok(Prefix::Unresolved(failure, Some(proof)))
    }
}

fn round_at(rounds: &[RoundStart], time: u32) -> Option<RoundStart> {
    let index = rounds.binary_search_by_key(&time, |r| r.time_ms).err()?;
    rounds[..index].last().copied()
}

impl History {
    fn bind(&mut self, loadout: &Loadout) -> Result<BTreeMap<Key, Series>> {
        let mut groups = BTreeMap::<Key, Series>::new();
        for (i, link) in self.health.links().iter().enumerate() {
            let call = &self.health.calls()[link.call];
            let Some(health::Update::Heal(value)) = call.update() else {
                continue;
            };
            let round = round_at(&self.rounds, call.source.time_ms);
            let inventory = link.origin.as_ref().and_then(|o| {
                loadout.find(
                    o.character_net_guid,
                    o.ability_net_guid,
                    None,
                    call.fields.start,
                    call.source,
                )
            });
            let binding = match (link.sender, link.recipient, round, inventory) {
                _ if link.origin.is_none() => Binding::NoOrigin,
                (None, ..) => Binding::NoSender,
                _ if link.controller.is_none() => Binding::NoController,
                (_, None, ..) => Binding::NoRecipient,
                (_, _, None, _) => Binding::NoRound,
                (_, _, _, None) => Binding::NoInventory,
                (Some(sender), Some(to), Some(r), Some(slot)) => {
                    let key = Key::new(sender, r.round_number, slot.slot, to.player_state_net_guid);
                    groups.entry(key).or_default().record(
                        self.heals.len(),
                        call,
                        value.heal_taken,
                    )?;
                    self.coverage.bound_heals += 1;
                    Binding::Bound
                }
            };
            self.heals.push(Heal {
                link: i,
                round,
                inventory,
                binding,
                counter: None,
            });
        }
        Ok(groups)
    }
    pub(super) fn compare(&mut self, loadout: &Loadout) -> Result<()> {
        let mut groups = self.bind(loadout)?;
        for (change, c) in self.changes.iter_mut().enumerate() {
            let frame = &self.frames[c.frame];
            let values = &frame.values;
            let effect = &values.effects[usize::from(c.effect)];
            if effect.statistic_kind() != Some(Statistic::HealingDone) {
                continue;
            }
            let update = &self.updates[frame.update];
            let first = self.frames[self.casts[frame.cast].first].update;
            let observed = self.updates[first].source.time_ms;
            for (target, t) in c.targets.iter_mut().enumerate() {
                self.coverage.healing_targets += 1;
                let delta = t.delta;
                let Some(body) = frame.source else {
                    t.healing = Some(Prefix::Unresolved(Reason::NoCaster, None));
                    continue;
                };
                if !delta.ambiguous
                    && delta
                        .previous
                        .is_some_and(|p| p.value == delta.current.value)
                {
                    t.healing = Some(Prefix::Unchanged);
                    self.coverage.unchanged_targets += 1;
                    continue;
                }
                let recipient = effect.targets[usize::from(t.index)].player_state.value;
                let key = Key::new(body, values.round.value, values.slot.value, recipient);
                let series = groups.entry(key).or_default();
                let row = delta.current.ordinal;
                if row < update.fields.start || row >= update.fields.end - 1 {
                    series.broken = true;
                    t.healing = Some(Prefix::Unresolved(Reason::InheritedValue, None));
                    continue;
                }
                let point = Point {
                    row,
                    ms: update.source.time_ms,
                    packet: update.source.packet_id,
                };
                let result = series.resolve(delta, point, observed)?;
                if let Prefix::Unique(proof) = &result {
                    self.coverage.unique_prefixes += 1;
                    self.coverage.matched_heals += proof.calls.len() as u64;
                    for &i in &proof.calls {
                        self.heals[i].counter = Some(Counter { change, target })
                    }
                }
                t.healing = Some(result);
            }
        }
        Ok(())
    }
}
