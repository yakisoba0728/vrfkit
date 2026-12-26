//! Connection status and AFK evidence in the main stream.
//!
//! Each owner view has independent sparse member and controller histories.
//! Only a nonzero owner can vote. Queries see all writes at or before the
//! requested millisecond, including any later rows at the same timestamp.
//! The status codes have no inferred engine labels. No output contains an
//! account string. Local actor links and AFK observations are still private.
//!
//! ```no_run
//! use vrfkit::gameplay::connections;
//! let (history, replay) = connections::read_path("match.vrf")?;
//! for row in history.changes() {
//!     let votes = history.votes_at(row.player_state_net_guid, row.time_ms);
//!     println!("{} {:?} ({} views)", row.time_ms, row.state, votes.len());
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod arrays;
mod source;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

use super::RecordProvenance;
use crate::{ReadError, ReadOptions, ReplayEvent, ReplayReader, ReplaySummary};
use arrays::View;
use source::Source;

/// A failed evidence check invalidates the entire history.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("unsupported connection layout")]
    Unsupported,
    #[error("incomplete main-stream observation")]
    Incomplete,
    #[error("invalid connection actor, class or channel lifetime")]
    Actor,
    #[error("unexpected field or missing connection declaration")]
    Declaration,
    #[error("missing, duplicate or inconsistent player identity")]
    Identity,
    #[error("inconsistent team component or mixed owner view")]
    Team,
    #[error("invalid connection reference")]
    Reference,
    #[error("invalid connection status window")]
    Window,
    #[error("connection array disagrees with its expanded members")]
    Children,
    #[error("incomplete or ambiguous connection slots")]
    Slots,
    #[error("controller is not uniquely linked to a member of its view")]
    Owner,
    #[error("connection observations are out of order")]
    Order,
}

/// The observed values of two independently replicated members.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Pair {
    pub afk: bool,
    /// Uninterpreted integer in 1..=4.
    pub status: u8,
}

/// Agreement among all views with a nonzero owner, including a sole view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Missing,
    Consensus(Pair),
    Conflict,
}

/// A change in the distinct set of pairs, ordered by time then PlayerState.
/// A conflict can change to a different conflict. A repeated pair or a
/// change only in voter count does not produce a change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Change {
    pub time_ms: u32,
    pub player_state_net_guid: u32,
    pub state: State,
}

/// An explicit Owner reference. Zero is a clear. Row ordinals in this
/// module are zero-based positions in the main fields table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct OwnerWrite {
    pub source: RecordProvenance,
    pub row_ordinal: u64,
    pub controller_net_guid: u32,
    raw: [u8; 3],
    len: u8,
}

impl OwnerWrite {
    /// The complete byte-aligned, minimally packed controller reference.
    #[must_use]
    pub fn raw_bits(&self) -> &[u8] {
        &self.raw[..usize::from(self.len)]
    }
}

/// Every PlayerState.Owner write, including repeats. A missing previous
/// write and a previous write of zero have different meanings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ControllerWrite {
    pub current: OwnerWrite,
    pub previous: Option<OwnerWrite>,
}

/// Position of this PlayerState.Owner reference in the assignment history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Assignment {
    /// The first write assigns a nonzero reference.
    Initial,
    /// A nonzero reference follows an explicit zero.
    AfterClear,
    /// A nonzero reference follows any nonzero reference, including itself.
    AfterNonzero,
    /// An explicit zero, even on the first write or after a repeated zero.
    Clear,
}

impl ControllerWrite {
    /// Classify the write without interpreting the connection status.
    #[must_use]
    pub fn kind(&self) -> Assignment {
        match (self.current.controller_net_guid, self.previous) {
            (0, _) => Assignment::Clear,
            (_, None) => Assignment::Initial,
            (_, Some(old)) if old.controller_net_guid == 0 => Assignment::AfterClear,
            _ => Assignment::AfterNonzero,
        }
    }
}

/// One owner view's vote. Each member names its last explicit parent row.
/// Retained members may have different origins even in the same slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Vote {
    pub owner: OwnerWrite,
    pub array_time_ms: u32,
    pub array_row_ordinal: u64,
    pub index: u8,
    pub pair: Pair,
    pub subject_row_ordinal: u64,
    pub afk_row_ordinal: u64,
    pub status_row_ordinal: u64,
}

/// First verified one-byte `241` write on a player's BombTeam component.
/// The code is checked independently of combat-report team names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct TeamCode {
    pub source: RecordProvenance,
    pub row_ordinal: u64,
    pub code: u8,
}

/// Count each original window once. Never count expanded children as
/// additional state changes. Base arrays are checked but never vote.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Coverage {
    pub players: u64,
    pub observers: u64,
    pub base_arrays: u64,
    pub owner_arrays: u64,
    /// Owner state at the physical array row, before any later writes.
    pub with_owner: u64,
    pub null_owner: u64,
    pub without_owner: u64,
    pub bits: u64,
    pub changed_slots: u64,
    pub leaves: u64,
    pub expanded: u64,
    pub replacements: u64,
}

/// Whole-replay verification with queryable per-actor histories. Identities
/// are checked against the entire main stream, including later declarations
/// of a controller's player. Time queries use no later owner or array writes.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct History {
    pub coverage: Coverage,
    teams: BTreeMap<u32, TeamCode>,
    views: BTreeMap<u32, View>,
    controllers: Vec<ControllerWrite>,
    times: Vec<u32>,
    changes: Vec<Change>,
}

impl History {
    /// PlayerState GUIDs in ascending order and their component evidence.
    pub fn players(&self) -> impl ExactSizeIterator<Item = (u32, &TeamCode)> {
        self.teams.iter().map(|(&player, team)| (player, team))
    }

    /// Sorted, distinct view owner and array update times.
    #[must_use]
    pub fn times(&self) -> &[u32] {
        &self.times
    }

    /// OwnerExclusivePlayerInfo.Owner writes, ordered by view actor GUID
    /// and then physical field ordinal. Includes explicit clears.
    pub fn view_owners(&self) -> impl Iterator<Item = &OwnerWrite> {
        self.views.values().flat_map(|view| &view.owners)
    }

    /// PlayerState controller writes in physical field order.
    #[must_use]
    pub fn controllers(&self) -> &[ControllerWrite] {
        &self.controllers
    }

    /// Changes for players only. An independently identified observer may
    /// occupy a slot but never becomes a PlayerState in this list.
    #[must_use]
    pub fn changes(&self) -> &[Change] {
        &self.changes
    }

    /// Owner of an OwnerExclusivePlayerInfo actor at the end of this
    /// millisecond. `None` means no observed write for this actor by then.
    #[must_use]
    pub fn owner_at(&self, actor_net_guid: u32, time_ms: u32) -> Option<OwnerWrite> {
        self.views.get(&actor_net_guid)?.owner_at(time_ms)
    }

    /// Every vote for the player, ordered by owner-view actor GUID.
    /// Unknown players and players without a current vote give no rows.
    #[must_use]
    pub fn votes_at(&self, player_state_net_guid: u32, time_ms: u32) -> Vec<Vote> {
        if !self.teams.contains_key(&player_state_net_guid) {
            return Vec::new();
        }
        self.views
            .values()
            .filter_map(|view| view.vote(player_state_net_guid, time_ms))
            .collect()
    }

    /// First strictly later consensus change for the player. This query
    /// deliberately uses future observations.
    #[must_use]
    pub fn next_consensus(&self, player_state_net_guid: u32, time_ms: u32) -> Option<&Change> {
        let start = self.changes.partition_point(|row| row.time_ms <= time_ms);
        self.changes[start..].iter().find(|row| {
            row.player_state_net_guid == player_state_net_guid
                && matches!(row.state, State::Consensus(_))
        })
    }
}

/// Collect checked writes from all callbacks of one read. Selected raw
/// connection arrays are held privately until player identities are complete.
/// Neither movement rows nor checkpoint records are needed.
#[derive(Default)]
pub struct Builder {
    source: Source,
    error: Option<Error>,
}

impl Builder {
    /// Supply every unmodified Reader notification in file order.
    ///
    /// # Errors
    ///
    /// A malformed or unsupported source poisons this builder.
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        if let Some(error) = self.error {
            return Err(error);
        }
        let result = self.source.observe(event);
        self.error = result.err();
        result
    }

    /// Finish with the summary from this read, after the read succeeds.
    /// Counts catch missing batches, but do not authenticate the source file.
    ///
    /// # Errors
    ///
    /// Rejects an earlier failure, incomplete input or inconsistent evidence.
    pub fn finish(self, replay: &ReplaySummary) -> Result<History, Error> {
        if let Some(error) = self.error {
            return Err(error);
        }
        self.source.finish(replay)
    }
}

/// Read a complete main-stream connection history with movement counted
/// only. Check the accompanying summary for transport and decode losses.
///
/// # Errors
///
/// Returns reader failures and evidence refusals separately.
pub fn read_path(
    path: impl AsRef<std::path::Path>,
) -> Result<(History, ReplaySummary), ReadError<Error>> {
    let mut builder = Builder::default();
    let replay = ReplayReader.read_path_with_options(
        path,
        ReadOptions::default().with_movement_rows(false),
        |event| builder.observe(&event),
    )?;
    let history = builder.finish(&replay).map_err(ReadError::Consumer)?;
    Ok((history, replay))
}
