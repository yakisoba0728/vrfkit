#![forbid(unsafe_code)]

//! Track the provenance of word five independently from its cumulative
//! value. Omitted words are not grants. An invalid window clears only its
//! information actor's slots.
mod capture;
use super::Position;
use crate::rewards::merge;
pub(crate) use capture::Builder;
use std::collections::BTreeMap;
use vrf_decode::replicated::{RewardWrite, TrackedRewards};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Role {
    Kill,
    Death,
    Plant,
    Defuse,
    Orb,
}
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Binding {
    pub direct: Option<Position>,
    pub shared_owner_state: Option<u32>,
}
impl Binding {
    pub fn player(self) -> Option<u32> {
        let id = self.direct?.source.actor_net_guid;
        self.shared_owner_state
            .is_none_or(|other| other == id)
            .then_some(id)
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlotWitness {
    pub slot: u8,
    pub position: Position,
    pub first_row: u64,
}
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Edit {
    pub position: Position,
    pub binding: Binding,
    pub first_row: u64,
    pub presence: u16,
    pub value: RewardWrite,
    pub previous_r5: Option<u32>,
    pub prior_slot: Option<SlotWitness>,
}

fn word_five(write: &RewardWrite) -> Option<u32> {
    write.words[5].map(u32::from_le_bytes)
}
fn presence(write: &RewardWrite) -> u16 {
    let metadata = [
        write.name.is_some(),
        write.localized_name.is_some(),
        write.instances.is_some(),
        write.grant_strategy.is_some(),
        write.source.is_some(),
    ];
    write
        .words
        .iter()
        .map(Option::is_some)
        .chain(metadata)
        .enumerate()
        .fold(0, |mask, (i, set)| mask | (u16::from(set) << i))
}
impl Edit {
    pub fn transmitted(&self, word: usize) -> bool {
        word < 9 && self.presence & (1 << word) != 0
    }
    pub fn amount(&self) -> Option<u32> {
        if !self.transmitted(5) {
            return None;
        }
        let start = if self.first_row == self.position.field_row_ordinal {
            0
        } else {
            self.previous_r5?
        };
        word_five(&self.value)?
            .checked_sub(start)
            .filter(|&n| n > 0)
    }
    pub fn role(&self) -> Option<Role> {
        if self.value.grant_strategy != Some(0) {
            return None;
        }
        match (self.value.name.as_deref()?, self.value.source?) {
            ("Kill", 1) => Some(Role::Kill),
            ("Death", 2) => Some(Role::Death),
            ("SP1-K3 Inititated", 3) => Some(Role::Plant),
            ("BombDefused", 3) => Some(Role::Defuse),
            _ => None,
        }
    }
    fn moved(&self, old: &[usize], slots: &Slots, log: &[Edit]) -> Option<SlotWitness> {
        self.amount()?;
        self.role()?;
        let actor = self.binding.player()?;
        let row = &self.value;
        row.instances?;
        if row.words.iter().any(Option::is_none) {
            return None;
        }
        let equal = |&&i: &&usize| {
            let sample = &log[i].value;
            sample.words == row.words
                && sample.name == row.name
                && sample.instances == row.instances
                && sample.grant_strategy == row.grant_strategy
                && sample.source == row.source
        };
        let mut matches = old.iter().filter(equal);
        let prev = &log[*matches.next()?];
        if matches.next().is_some()
            || slots.values().filter(equal).count() != 1
            || prev.value.index == row.index
            || prev.binding.player() != Some(actor)
            || prev.position.source.actor_net_guid != self.position.source.actor_net_guid
            || !prev.position.precedes(self.position)
        {
            return None;
        }
        Some(SlotWitness {
            slot: prev.value.index,
            position: prev.position,
            first_row: prev.first_row,
        })
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Renamed,
    Truncated,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Retirement {
    pub at: Position,
    pub slot: u8,
    pub first_row: u64,
    pub reason: Reason,
}
#[derive(Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct History {
    pub edits: Vec<Edit>,
    pub retirements: Vec<Retirement>,
    pub windows: u64,
    pub transmitted_words: u64,
    pub zero_words: u64,
    pub refused: Vec<u64>,
}
type Slots = BTreeMap<u8, usize>;
impl History {
    pub fn pulses(&self) -> impl Iterator<Item = (&Edit, u32)> {
        self.edits.iter().filter_map(|e| e.amount().map(|n| (e, n)))
    }
    pub fn slot_repeats(&self) -> impl Iterator<Item = (&Edit, SlotWitness)> {
        self.edits
            .iter()
            .filter_map(|e| e.prior_slot.map(|s| (e, s)))
    }
    pub fn life(&self, info: u32, slot: u8, first_row: u64) -> impl Iterator<Item = &Edit> {
        self.edits.iter().filter(move |v| {
            v.position.source.actor_net_guid == info
                && v.value.index == slot
                && v.first_row == first_row
        })
    }
    fn apply(
        &mut self,
        slots: &mut Slots,
        position: Position,
        binding: Binding,
        patch: TrackedRewards,
    ) {
        self.windows += 1;
        let begin = self.edits.len();
        let mut before = Vec::new();
        if patch
            .writes
            .iter()
            .any(|w| word_five(w).is_some_and(|n| n > 0))
        {
            before.extend(slots.values().copied());
        }
        for (slot, i) in slots.split_off(&patch.capacity) {
            self.retirements.push(Retirement {
                at: position,
                slot,
                first_row: self.edits[i].first_row,
                reason: Reason::Truncated,
            });
        }
        for w in patch.writes {
            let mask = presence(&w);
            for (_, n) in w.word_writes() {
                self.transmitted_words += 1;
                self.zero_words += u64::from(n == 0);
            }
            let slot = w.index;
            let mut first_row = position.field_row_ordinal;
            let prior = slots.insert(slot, self.edits.len()).map(|i| &self.edits[i]);
            let previous_r5 = prior.and_then(|e| word_five(&e.value));
            let value = match prior {
                None => w,
                Some(old) => {
                    if w.name.is_some() && w.name != old.value.name {
                        self.retirements.push(Retirement {
                            at: position,
                            slot,
                            first_row: old.first_row,
                            reason: Reason::Renamed,
                        });
                    } else {
                        first_row = old.first_row;
                    }
                    let mut value = old.value.clone();
                    merge(&mut value, w);
                    value
                }
            };
            self.edits.push(Edit {
                position,
                binding,
                first_row,
                presence: mask,
                value,
                previous_r5,
                prior_slot: None,
            });
        }
        if !before.is_empty() {
            for i in begin..self.edits.len() {
                let witness = self.edits[i].moved(&before, slots, &self.edits);
                self.edits[i].prior_slot = witness;
            }
        }
    }
}
