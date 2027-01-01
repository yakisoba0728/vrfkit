#![forbid(unsafe_code)]

//! Separate checkpoint populations with cumulative row ranges. No
//! identity, ownership or mutable array baseline crosses a checkpoint.
mod capture;
mod links;
pub use super::Error;
use crate::{
    abilities::phases, blinds, counters::Position, economy::streaks, items, spike,
    ultimates::rewards,
};
pub use capture::Builder;
pub use links::{Identity, Ownership};
use std::ops::Range;
use vrf_decode::replicated::RewardWrite;
use vrf_engine::{CheckpointMode, ReadOptions, Routes};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Selection {
    pub reports: bool,
    pub spike: bool,
    pub rewards: bool,
    pub streaks: bool,
    pub items: bool,
    pub phases: bool,
    pub blinds: bool,
}
impl Selection {
    pub const fn all() -> Self {
        Self {
            reports: true,
            spike: true,
            rewards: true,
            streaks: true,
            items: true,
            phases: true,
            blinds: true,
        }
    }
    pub fn extend_options(self, options: ReadOptions) -> ReadOptions {
        let options = options.with_checkpoints(CheckpointMode::Include);
        if self.blinds {
            options.with_routes(
                options
                    .routes()
                    .union(Routes::only(blinds::Builder::WIRE_ROUTES)),
            )
        } else {
            options
        }
    }
    pub fn options(self) -> ReadOptions {
        self.extend_options(crate::counts_only())
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Pair {
    pub round_index: u32,
    pub report_index: u32,
    pub interaction_index: u32,
    pub round_number: Option<u32>,
    pub participant_row: Option<u64>,
    pub participant: Option<u32>,
    pub same_time_participant: Option<Identity>,
    pub dealt_regions: usize,
    pub received_regions: usize,
    pub assist_type: Option<(u64, u8)>,
    pub killer: Option<(u64, u32)>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Report {
    pub fields: Range<u64>,
    pub position: Position,
    pub reporter: Option<u32>,
    pub same_time_reporter: Option<Ownership>,
    pub pairs: Vec<Pair>,
}
#[derive(Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Reports {
    pub windows: Vec<Report>,
    pub refused: Vec<u64>,
}
#[derive(Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct Spike {
    pub writes: Vec<spike::Write>,
    pub clocks: Vec<spike::Clock>,
    pub refused: Vec<u64>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Slot {
    pub position: Position,
    pub binding: rewards::Binding,
    pub first_row: u64,
    pub presence: u16,
    pub value: RewardWrite,
}
impl Slot {
    pub fn transmitted_word(&self, word: usize) -> Option<u32> {
        if word >= 9 || self.presence & (1 << word) == 0 {
            return None;
        }
        self.value.words[word].map(u32::from_le_bytes)
    }
}
#[derive(Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Rewards {
    pub slots: Vec<Slot>,
    pub windows: u64,
    pub transmitted_words: u64,
    pub zero_words: u64,
    pub refused: Vec<u64>,
}
impl Rewards {
    fn project(h: rewards::History) -> Self {
        let slots = h
            .edits
            .into_iter()
            .map(|e| Slot {
                position: e.position,
                binding: e.binding,
                first_row: e.first_row,
                presence: e.presence,
                value: e.value,
            })
            .collect();
        Self {
            slots,
            windows: h.windows,
            transmitted_words: h.transmitted_words,
            zero_words: h.zero_words,
            refused: h.refused,
        }
    }
}
impl Rewards {
    pub fn for_player(&self, state: u32) -> impl Iterator<Item = &Slot> {
        self.slots
            .iter()
            .filter(move |s| s.binding.player() == Some(state))
    }
}

#[derive(Debug, PartialEq)]
#[non_exhaustive]
pub struct Checkpoint {
    pub index: u32,
    pub fields: Range<u64>,
    pub actors: Range<u64>,
    pub reports: Option<Reports>,
    pub spike: Option<Spike>,
    pub rewards: Option<Rewards>,
    pub streaks: Option<streaks::History>,
    pub items: Option<items::SavedTargets>,
    pub phases: Option<phases::Properties>,
    pub blinds: Option<Result<blinds::Snapshot, blinds::Error>>,
}
impl Checkpoint {
    /// Convert a local snapshot index to a cumulative checkpoint field position.
    pub fn blind_position(&self, update: usize) -> Option<Position> {
        let mut at = self
            .blinds
            .as_ref()?
            .as_ref()
            .ok()?
            .updates()
            .get(update)?
            .position;
        at.field_row_ordinal = at.field_row_ordinal.checked_add(self.fields.start)?;
        self.fields.contains(&at.field_row_ordinal).then_some(at)
    }
}
#[derive(Debug, PartialEq)]
#[non_exhaustive]
pub struct History {
    pub selected: Selection,
    pub checkpoints: Vec<Checkpoint>,
}
impl History {
    pub fn checkpoint(&self, index: u32) -> Option<&Checkpoint> {
        self.checkpoints
            .get(index as usize)
            .filter(|c| c.index == index)
    }
    pub fn for_field(&self, row: u64) -> Option<&Checkpoint> {
        let index = self.checkpoints.partition_point(|cp| cp.fields.end <= row);
        self.checkpoints
            .get(index)
            .filter(|cp| cp.fields.contains(&row))
    }
}
selected_history!();
