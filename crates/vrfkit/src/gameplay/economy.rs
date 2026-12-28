//! Whole-replay credit and purchase evidence. This is opt-in and independent
//! of the match summary. Supply all main-stream callbacks to [`Builder`] or
//! call [`read_path`]. No checkpoint, movement or external export is needed.
//!
//! A snapshot records a replicated array element. Missing writes are not
//! zeroes. The component's starting credit, the array's starting credit and
//! the last balance are separate reports that can disagree. A purchase is a
//! component observation on an equippable, with no price or delivery inferred.

mod balances;
mod owners;
mod source;
pub mod streaks;

use std::collections::BTreeMap;
use std::sync::Arc;

use thiserror::Error;
pub use vrf_decode::structs::PlayerRoundInfo;

use super::{GameplayError, RecordProvenance, Roster, RosterError, RoundStart};
use crate::{ReadError, ReadOptions, ReplayEvent, ReplaySummary};

/// The declaration that carried a credit value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Credit {
    Money,
    StartOfRoundMoney,
    TotalMoneyGranted,
    EndOfRoundBeforeRewardsMoney,
}

/// A transaction boundary, determined with the completed replay's events.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Reset {
    /// Between switchTeams and the next strictly later roundStarted.
    SideSwitch,
    /// Zero starting credit paired with a grant of 5,000 at the same
    /// (time, packet), then a first start write of 5,000 in the next round.
    /// This reports the pattern, without asserting the rules of the match.
    PairedGrant,
}

/// One verified signed 32-bit credit write. The first three credit kinds
/// belong to a PlayerState component. Before-rewards belongs to the info actor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Write {
    pub source: RecordProvenance,
    pub field_row_ordinal: u64,
    pub credit: Credit,
    pub value: i32,
    /// Set only for component writes at a measured reset boundary.
    pub reset: Option<Reset>,
}

/// One (owner info actor, RoundInfos index), including sparse changes. Use
/// [`Self::info`] for the array's own writes, even on builds that sent zero
/// for every starting balance and loadout. Consult [`Coverage`] for presence.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Snapshot {
    pub owner_info_net_guid: u32,
    pub first_parent_row_ordinal: u64,
    pub last_parent_row_ordinal: u64,
    /// Requires the same unique player at every update of this element.
    pub player_state_net_guid: Option<u32>,
    /// Requires exactly one native start carrying the array's round number.
    pub round: Option<RoundStart>,
    pub info: PlayerRoundInfo,
    /// Last non-reset write in this round, otherwise carried from earlier.
    /// The zero of a preceding reset cannot supply a starting balance.
    pub start_money: Option<Write>,
    pub total_money_granted: Option<Write>,
    /// Last before-rewards write strictly before the next start.
    pub end_money_before_rewards: Option<Write>,
    /// Minimum of the starting credit, the carried balance and this round's
    /// balance writes outside reset boundaries.
    pub money_low: Option<i32>,
    /// Last actual Money write within this round, including resets.
    pub last_money: Option<Write>,
}

/// One actor with PurchasedItemComponent evidence. Time and source come
/// from the first component write. Each property keeps its last explicit
/// value in physical field order. A reference of zero is an explicit clear.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Purchase {
    pub source: RecordProvenance,
    pub first_field_row_ordinal: u64,
    /// Latest roundStarted at or before the write. At a tie the greatest
    /// declared round number wins, matching the time-based economy join.
    pub round: Option<RoundStart>,
    /// Class path from the actor's first main-stream actor row.
    pub equippable_class_path: Option<Arc<str>>,
    /// The replay spells this reference `Purchaseable`.
    pub purchaseable_net_guid: Option<u32>,
    /// Final GUID registration, which could be learned later.
    pub purchaseable: Option<Arc<str>>,
    pub buyer_player_state_net_guid: Option<u32>,
    /// First Owner written by the equippable, including a clear.
    pub owner_net_guid: Option<u32>,
    /// Unique whole-replay body claim with a known account.
    pub owner_player_state_net_guid: Option<u32>,
    /// Compares the two validated subjects. Missing either leaves this unset.
    pub purchased_for_other: Option<bool>,
    /// Literal five-bit code. Absence carries no default meaning.
    pub transaction_source: Option<u8>,
    pub is_current_session_purchase: Option<bool>,
}

/// Counts include zeros. Only writes explicitly present in the main stream
/// contribute to the totals.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Coverage {
    pub parents: u64,
    pub children: u64,
    pub component_writes: u64,
    pub before_rewards_writes: u64,
    pub snapshots_without_player: u64,
    pub snapshots_without_round: u64,
    pub nonzero_start_money: u64,
    pub nonzero_start_loadout_values: u64,
    pub ambiguous_owner_updates: u64,
    pub paired_grants: u64,
    pub side_switch_balances: u64,
    pub purchases_without_buyer: u64,
    pub purchases_without_item: u64,
    pub purchases_for_others: u64,
}

/// Completed history. Inspect the accompanying [`ReplaySummary`] for
/// transport losses and parsing diagnostics.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct History {
    pub roster: Roster,
    pub coverage: Coverage,
    snapshots: Vec<Snapshot>,
    purchases: Vec<Purchase>,
    money: BTreeMap<u32, Vec<Write>>,
    before: BTreeMap<u32, Vec<Write>>,
}

impl History {
    /// Ordered by info actor GUID and then zero-based array index.
    #[must_use]
    pub fn snapshots(&self) -> &[Snapshot] {
        &self.snapshots
    }

    /// Ordered by first component time, then equippable actor GUID.
    #[must_use]
    pub fn purchases(&self) -> &[Purchase] {
        &self.purchases
    }

    /// All observed credit writes, including actors without an identified
    /// player. Component writes come first, followed by before-rewards.
    /// Within each group the order is actor GUID, time, packet, field ordinal.
    pub fn writes(&self) -> impl Iterator<Item = &Write> {
        self.money.values().chain(self.before.values()).flatten()
    }

    /// Last explicit Money write by the end of this millisecond. Includes
    /// resets. Starting credit and grants cannot establish a balance here.
    #[must_use]
    pub fn balance_at(&self, player_state_net_guid: u32, time_ms: u32) -> Option<&Write> {
        let writes = self.money(player_state_net_guid);
        let end = writes.partition_point(|r| r.source.time_ms <= time_ms);
        writes[..end]
            .iter()
            .rev()
            .find(|r| r.credit == Credit::Money)
    }

    /// All component writes for this actor, including pre-round and reset
    /// writes, ordered by (time, packet, physical field ordinal).
    #[must_use]
    pub fn money(&self, player_state_net_guid: u32) -> &[Write] {
        self.money
            .get(&player_state_net_guid)
            .map_or(&[], Vec::as_slice)
    }

    /// All before-rewards writes for one info actor in the same order.
    #[must_use]
    pub fn before_rewards(&self, owner_info_net_guid: u32) -> &[Write] {
        self.before
            .get(&owner_info_net_guid)
            .map_or(&[], Vec::as_slice)
    }
}

/// Evidence failures keep payloads and account identifiers out of errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum Error {
    #[error("non-finite replay frame time")]
    Clock,
    #[error(transparent)]
    Roster(#[from] RosterError),
    #[error(transparent)]
    Event(#[from] GameplayError),
    #[error("economy declarations have not been measured for this branch")]
    Unsupported,
    #[error("economy notifications do not match the completed replay")]
    Incomplete,
    #[error("inconsistent economy declaration or credit value")]
    Field,
    #[error("invalid reference or inconsistent purchase evidence")]
    Reference,
    #[error("RoundInfos evidence is incomplete or disagrees with the raw window")]
    RoundInfos,
}

/// Collect one replay in physical order. This retains selected writes, class
/// paths, roster claims and owner changes. A failed observation is terminal.
#[derive(Default)]
pub struct Builder {
    source: source::Source,
    error: Option<Error>,
}

impl Builder {
    /// The caller observes the shared roster before dispatching each batch.
    pub(crate) fn without_roster() -> Self {
        Self {
            source: source::Source::without_roster(),
            error: None,
        }
    }

    /// Supply each unmodified notification, including metadata.
    ///
    /// # Errors
    ///
    /// Returns the first evidence error, including on subsequent calls.
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        checked_observation!(self, self.source.observe(event))
    }

    /// Use the summary from the same successful read. Counts detect skipped
    /// batches but cannot authenticate a file.
    ///
    /// # Errors
    ///
    /// Returns the first evidence error or refuses incomplete input.
    pub fn finish(self, replay: &ReplaySummary) -> Result<History, Error> {
        super::check_clock(self.error, replay.non_finite_frame_times, Error::Clock)?;
        self.source.finish(replay, None)
    }

    /// The supplied roster must cover exactly the same callbacks.
    pub(crate) fn finish_with_roster(
        self,
        replay: &ReplaySummary,
        roster: &Roster,
    ) -> Result<History, Error> {
        super::check_clock(self.error, replay.non_finite_frame_times, Error::Clock)?;
        self.source.finish(replay, Some(roster))
    }
}

/// Collect all main-stream economy evidence in one read.
///
/// # Errors
///
/// Reader and consumer failures are reported separately.
pub fn read_path(
    path: impl AsRef<std::path::Path>,
) -> Result<(History, ReplaySummary), ReadError<Error>> {
    super::read_history(
        path,
        ReadOptions::default(),
        Builder::observe,
        Builder::finish,
    )
}

#[cfg(test)]
mod tests;
