//! Independent checkpoint properties for review.
//!
//! A snapshot is a fresh population. Repeated reward words, round reports,
//! passive targets and phase flags never add grants, combat events, receipts
//! or active windows. All field and actor rows index the complete checkpoint
//! tables. The original [`blinds::Snapshot`] keeps local field ordinals for
//! compatibility. Use [`Checkpoint::blind_position`] to convert those rows.
//!
//! ```no_run
//! use vrfkit::gameplay::review::saved;
//! let select = saved::Selection { rewards: true, items: true, ..Default::default() };
//! let (history, _) = saved::read_path("match.vrf", select)?;
//! for snapshot in &history.checkpoints {
//!     if let Some(rewards) = &snapshot.rewards {
//!         println!("{} recorded slots", rewards.slots.len());
//!     }
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod capture;
mod links;
#[cfg(test)]
mod tests;

pub use super::Error;
use crate::{
    ReadError, ReadOptions, ReplayReader, ReplaySummary,
    gameplay::{
        abilities::phases, blinds, counters::Position, economy::streaks, items, spike,
        ultimates::rewards,
    },
    wire::RewardWrite,
};
pub use capture::Builder;
pub(in crate::gameplay) use capture::identity;
pub use links::{Identity, Ownership};
use std::ops::Range;

/// Empty by default. Explicitly request [`Self::all`] for every property set.
/// Compare K/D/A separately via [`crate::gameplay::scores::snapshots`].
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
    #[must_use]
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

    /// Enable checkpoints and preserve any existing main selections.
    #[must_use]
    pub fn extend_options(self, options: ReadOptions) -> ReadOptions {
        let options = options.with_checkpoints(true);
        if self.blinds {
            options.with_additional_wire_routes(blinds::Builder::WIRE_ROUTES)
        } else {
            options
        }
    }

    #[must_use]
    pub fn options(self) -> ReadOptions {
        self.extend_options(ReadOptions::default().with_movement_rows(false))
    }
}

/// A historical interaction at its exact array indices. Region counts are
/// numbers of touched entries. A saved assist tuple grants no credit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Pair {
    pub round_index: u32,
    pub report_index: u32,
    pub interaction_index: u32,
    pub round_number: Option<u32>,
    pub participant_row: Option<u64>,
    /// Only evidence preceding the array.
    pub participant: Option<u32>,
    /// A unique account write in the same snapshot millisecond. It may be later.
    pub same_time_participant: Option<Identity>,
    pub dealt_regions: usize,
    pub received_regions: usize,
    pub assist_type: Option<(u64, u8)>,
    pub killer: Option<(u64, u32)>,
}

/// Every validated Rounds parent, including an empty report window.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Report {
    pub fields: Range<u64>,
    pub position: Position,
    /// Only evidence preceding the array.
    pub reporter: Option<u32>,
    /// Unique common ownership in this snapshot millisecond, in either order.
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

/// A slot value within one checkpoint. It has no delta or award method.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Slot {
    pub position: Position,
    pub binding: rewards::Binding,
    pub first_row: u64,
    /// Same fourteen member bits as [`rewards::Edit::presence`].
    pub presence: u16,
    pub value: RewardWrite,
}

impl Slot {
    /// Word observed in this edit. An explicit zero is distinct from omission.
    #[must_use]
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
    pub fn for_player(&self, state: u32) -> impl Iterator<Item = &Slot> {
        self.slots
            .iter()
            .filter(move |slot| slot.binding.player() == Some(state))
    }
}

/// One independent population. Multiple frames can share the same index.
/// Use each field's frame time, never the outer checkpoint chunk times.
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
    /// Convert an update index within this snapshot to its table-wide position.
    #[must_use]
    pub fn blind_position(&self, update: usize) -> Option<Position> {
        let mut at = self
            .blinds
            .as_ref()?
            .as_ref()
            .ok()?
            .updates()
            .get(update)?
            .position;
        at.field_row_ordinal = self.fields.start.checked_add(at.field_row_ordinal)?;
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
    #[must_use]
    pub fn checkpoint(&self, index: u32) -> Option<&Checkpoint> {
        self.checkpoints
            .get(index as usize)
            .filter(|cp| cp.index == index)
    }

    /// Locate a checkpoint field without assuming a unique wire label.
    #[must_use]
    pub fn for_field(&self, row: u64) -> Option<&Checkpoint> {
        let index = self.checkpoints.partition_point(|cp| cp.fields.end <= row);
        self.checkpoints
            .get(index)
            .filter(|cp| cp.fields.contains(&row))
    }
}

fn collect(
    selected: Selection,
    read: impl FnOnce(ReadOptions, &mut Builder) -> Result<ReplaySummary, ReadError<Error>>,
) -> Result<(History, ReplaySummary), ReadError<Error>> {
    let mut builder = Builder::new(selected);
    let replay = read(selected.options(), &mut builder)?;
    let history = builder.finish(&replay).map_err(ReadError::Consumer)?;
    Ok((history, replay))
}

/// Decode the selected checkpoint properties in a replay slice.
///
/// # Errors
/// Returns reader or shared clock and scope errors.
pub fn read(
    data: &[u8],
    selected: Selection,
) -> Result<(History, ReplaySummary), ReadError<Error>> {
    collect(selected, |options, b| {
        ReplayReader.read_with_options(data, options, |e| b.observe(&e))
    })
}

/// Buffer at most `max_input_bytes` encoded bytes and read selected snapshots.
///
/// # Errors
/// Returns I/O, input limit, reader or shared scope errors.
pub fn read_bounded<R: std::io::Read + ?Sized>(
    input: &mut R,
    max_input_bytes: usize,
    selected: Selection,
) -> Result<(History, ReplaySummary), ReadError<Error>> {
    collect(selected, |options, b| {
        ReplayReader.read_bounded(input, max_input_bytes, options, |e| b.observe(&e))
    })
}

/// Read selected checkpoint properties from a file.
///
/// # Errors
/// Returns file, reader or shared clock and scope errors.
pub fn read_path(
    path: impl AsRef<std::path::Path>,
    selected: Selection,
) -> Result<(History, ReplaySummary), ReadError<Error>> {
    collect(selected, |options, b| {
        ReplayReader.read_path_with_options(path, options, |e| b.observe(&e))
    })
}
