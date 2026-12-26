//! Compare consecutive heal calls to reported per-player counter writes.
//! Matching sums establish arithmetic agreement only. No call carries a
//! reference to a particular cast.

use super::{
    Delta, Error, History, Result, RoundStart, Slot, health, loadout::Loadout, window::REPORT,
};
use std::collections::BTreeMap;

/// The first missing independent link for a heal, or a complete binding.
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

/// One matching target. Indices refer to the output lists, where repeated
/// keys can appear in a different order from the current target array.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Counter {
    pub change: usize,
    pub target: usize,
}

/// One entry for each original heal, including calls with no binding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Heal {
    /// Index in [`health::History::links`]. The link identifies the original call.
    pub link: usize,
    /// Missing before the first round and exactly at any round start.
    pub round: Option<RoundStart>,
    pub inventory: Option<Slot>,
    pub binding: Binding,
    /// Set only when a unique prefix consumes this call.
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

/// Arithmetic controls use the same starting value. Only the unshifted
/// preceding calls can establish a match.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct Comparison {
    /// A first observation was compared to an accumulator starting at zero.
    pub from_zero: bool,
    pub equal_prefixes: usize,
    pub all_preceding: Option<f32>,
    pub minus_100_ms: Option<f32>,
    pub plus_100_ms: Option<f32>,
}

/// Exactly one consecutive prefix gave the transmitted value when each
/// addition rounded to binary32. Forward controls can use later calls.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Proof {
    pub comparison: Comparison,
    /// Indices in [`History::heals`], in physical order.
    pub calls: Vec<usize>,
    /// Observation time minus the last consumed call's time.
    pub lag_ms: u32,
    /// The first consumed call can precede the first observation of the cast.
    pub first_minus_observation_ms: i64,
    pub one_fewer: f32,
    pub one_more: Option<f32>,
}

/// Comparison of one reported healing counter to preceding calls.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Prefix {
    Unique(Proof),
    Unchanged,
    /// Absent controls mean that a source or explicit counter write was missing.
    Unresolved(Reason, Option<Comparison>),
}

#[derive(Clone, Copy)]
struct Point {
    ordinal: u64,
    time: u32,
    packet: u32,
}

impl Point {
    fn before(self, at: Self) -> bool {
        self.ordinal < at.ordinal && self.time <= at.time && self.packet <= at.packet
    }
}

struct Contribution {
    heal: usize,
    last: Point,
    amount: f32,
}

// Source character, PlayerState, round, slot and affected PlayerState.
// A recipient can have several characters within the same round.
type Key = (u32, u32, i64, u8, u32);

#[derive(Default)]
struct Series {
    calls: Vec<Contribution>,
    consumed: usize,
    last: Option<Point>,
    broken: bool,
}

impl Series {
    fn push(&mut self, index: usize, call: &health::Call, amount: f32) -> Result<()> {
        let first = call.fields.start;
        let last = Point {
            ordinal: call.fields.end.checked_sub(1).ok_or(Error::Counter)?,
            time: call.source.time_ms,
            packet: call.source.packet_id,
        };
        if last.ordinal < first
            || !amount.is_finite()
            || amount <= 0.
            || self.calls.last().is_some_and(|c| {
                !c.last.before(Point {
                    ordinal: first,
                    ..last
                })
            })
        {
            return Err(Error::Counter);
        }
        self.calls.push(Contribution {
            heal: index,
            last,
            amount,
        });
        Ok(())
    }

    fn compare(&mut self, delta: Delta, at: Point, first_seen: u32) -> Result<Prefix> {
        if self.last.is_some_and(|last| !last.before(at)) {
            return Err(Error::Counter);
        }
        self.last = Some(at);
        let mut comparison = Comparison {
            from_zero: delta.previous.is_none(),
            equal_prefixes: 0,
            all_preceding: None,
            minus_100_ms: None,
            plus_100_ms: None,
        };
        let base = delta.previous.map_or(0., |v| v.value);
        let target = delta.current.value;
        let calls = &self.calls[self.consumed..];
        let before = calls.partition_point(|c| c.last.before(at));
        let reason = if self.broken {
            Reason::PriorUnresolved
        } else if delta.ambiguous {
            Reason::AmbiguousTarget
        } else if target <= base {
            Reason::Nonincrease
        } else if before == 0 {
            Reason::NoPrecedingCall
        } else {
            let early =
                calls.partition_point(|c| u64::from(c.last.time) + 100 <= u64::from(at.time));
            let late = calls.partition_point(|c| c.last.time <= at.time.saturating_add(100));
            let end = (before + 1).max(late).min(calls.len());
            let mut sums = Vec::with_capacity(end + 1);
            let mut total = base;
            let mut count = 0;
            sums.push(total);
            for call in &calls[..end] {
                total += call.amount;
                if !total.is_finite() {
                    return Err(Error::Counter);
                }
                if sums.len() <= before && total == target {
                    comparison.equal_prefixes += 1;
                    count = sums.len();
                }
                sums.push(total);
            }
            comparison.all_preceding = Some(sums[before]);
            comparison.minus_100_ms = Some(sums[early]);
            comparison.plus_100_ms = Some(sums[late]);
            match comparison.equal_prefixes {
                0 => Reason::NoEqualSum,
                1 => {
                    self.consumed += count;
                    return Ok(Prefix::Unique(Proof {
                        comparison,
                        calls: calls[..count].iter().map(|c| c.heal).collect(),
                        lag_ms: at.time - calls[count - 1].last.time,
                        first_minus_observation_ms: i64::from(calls[0].last.time)
                            - i64::from(first_seen),
                        one_fewer: sums[count - 1],
                        one_more: sums.get(count + 1).copied(),
                    }));
                }
                _ => Reason::AmbiguousSum,
            }
        };
        self.broken = true;
        Ok(Prefix::Unresolved(reason, Some(comparison)))
    }
}

fn round_at(rounds: &[RoundStart], ms: u32) -> Option<RoundStart> {
    let i = rounds.partition_point(|r| r.time_ms < ms);
    if rounds.get(i).is_some_and(|r| r.time_ms == ms) {
        return None;
    }
    rounds[..i].last().copied()
}

impl History {
    fn bind(&mut self, loadout: &Loadout) -> Result<BTreeMap<Key, Series>> {
        let mut groups = BTreeMap::<Key, Series>::new();
        for (index, link) in self.health.links().iter().enumerate() {
            let call = &self.health.calls()[link.call];
            let Some(health::Update::Heal(heal)) = call.update() else {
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
            let binding = match (
                &link.origin,
                link.sender,
                link.controller,
                link.recipient,
                round,
                inventory,
            ) {
                (None, ..) => Binding::NoOrigin,
                (_, None, ..) => Binding::NoSender,
                (_, _, None, ..) => Binding::NoController,
                (_, _, _, None, ..) => Binding::NoRecipient,
                (_, _, _, _, None, _) => Binding::NoRound,
                (_, _, _, _, _, None) => Binding::NoInventory,
                (_, Some(sender), _, Some(recipient), Some(start), Some(slot)) => {
                    let key = (
                        sender.character_net_guid,
                        sender.player_state_net_guid,
                        i64::from(start.round_number),
                        slot.slot,
                        recipient.player_state_net_guid,
                    );
                    groups
                        .entry(key)
                        .or_default()
                        .push(self.heals.len(), call, heal.heal_taken)?;
                    self.coverage.bound_heals += 1;
                    Binding::Bound
                }
            };
            self.heals.push(Heal {
                link: index,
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
        for (i, change) in self.changes.iter_mut().enumerate() {
            let frame = &self.frames[change.frame];
            let values = &frame.values;
            let effect = &values.effects[usize::from(change.effect)];
            let label = &effect.label.value;
            if effect.statistic.value != 9
                || label.table != REPORT
                || label.key.as_ref() != "HealingDone"
            {
                continue;
            }
            let update = &self.updates[frame.update];
            let first = &self.frames[self.casts[frame.cast].first];
            let first_seen = self.updates[first.update].source.time_ms;
            for (j, target) in change.targets.iter_mut().enumerate() {
                self.coverage.healing_targets += 1;
                let Some(body) = frame.source else {
                    target.healing = Some(Prefix::Unresolved(Reason::NoCaster, None));
                    continue;
                };
                let delta = target.delta;
                if !delta.ambiguous
                    && delta
                        .previous
                        .is_some_and(|p| p.value == delta.current.value)
                {
                    self.coverage.unchanged_targets += 1;
                    target.healing = Some(Prefix::Unchanged);
                    continue;
                }
                let player = effect.targets[usize::from(target.index)].player_state.value;
                let key = (
                    body.character_net_guid,
                    body.player_state_net_guid,
                    i64::from(values.round.value),
                    values.slot.value,
                    player,
                );
                let series = groups.entry(key).or_default();
                let ordinal = delta.current.ordinal;
                if !(update.fields.start..update.fields.end - 1).contains(&ordinal) {
                    series.broken = true;
                    target.healing = Some(Prefix::Unresolved(Reason::InheritedValue, None));
                    continue;
                }
                let at = Point {
                    ordinal,
                    time: update.source.time_ms,
                    packet: update.source.packet_id,
                };
                let result = series.compare(delta, at, first_seen)?;
                if let Prefix::Unique(proof) = &result {
                    self.coverage.unique_prefixes += 1;
                    self.coverage.matched_heals += proof.calls.len() as u64;
                    for &index in &proof.calls {
                        self.heals[index].counter = Some(Counter {
                            change: i,
                            target: j,
                        });
                    }
                }
                target.healing = Some(result);
            }
        }
        Ok(())
    }
}
