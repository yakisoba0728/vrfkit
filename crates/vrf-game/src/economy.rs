#![forbid(unsafe_code)]

//! Whole-replay credits and purchase reports. Component money, replicated
//! round snapshots and purchases are independent observations. A missing
//! balance never implies zero or a particular price.
mod balances;
mod owners;
mod purchases;
mod source;
pub mod streaks;
use crate::{
    GameplayError, RecordProvenance, Roster, RosterBuilder, RosterError, RoundStart, projection,
};
use balances::Schedule;
use owners::Updates;
use purchases::Purchases;
use source::Layout;
use std::{collections::BTreeMap, sync::Arc};
pub use vrf_decode::structs::PlayerRoundInfo;
use vrf_engine::{ReplayEvent, ReplaySummary};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Credit {
    Money,
    StartOfRoundMoney,
    TotalMoneyGranted,
    EndOfRoundBeforeRewardsMoney,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Reset {
    SideSwitch,
    PairedGrant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Write {
    pub source: RecordProvenance,
    pub field_row_ordinal: u64,
    pub credit: Credit,
    pub value: i32,
    pub reset: Option<Reset>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub owner_info_net_guid: u32,
    pub first_parent_row_ordinal: u64,
    pub last_parent_row_ordinal: u64,
    pub player_state_net_guid: Option<u32>,
    pub round: Option<RoundStart>,
    pub info: PlayerRoundInfo,
    pub start_money: Option<Write>,
    pub total_money_granted: Option<Write>,
    pub end_money_before_rewards: Option<Write>,
    pub money_low: Option<i32>,
    pub last_money: Option<Write>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Purchase {
    pub source: RecordProvenance,
    pub first_field_row_ordinal: u64,
    pub round: Option<RoundStart>,
    pub equippable_class_path: Option<Arc<str>>,
    pub purchaseable_net_guid: Option<u32>,
    pub purchaseable: Option<Arc<str>>,
    pub buyer_player_state_net_guid: Option<u32>,
    pub owner_net_guid: Option<u32>,
    pub owner_player_state_net_guid: Option<u32>,
    pub purchased_for_other: Option<bool>,
    pub transaction_source: Option<u8>,
    pub is_current_session_purchase: Option<bool>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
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

type Balances = BTreeMap<u32, Vec<Write>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct History {
    pub roster: Roster,
    pub coverage: Coverage,
    snapshots: Vec<Snapshot>,
    purchases: Vec<Purchase>,
    money: Balances,
    before: Balances,
}
impl History {
    pub fn snapshots(&self) -> &[Snapshot] {
        &self.snapshots
    }
    pub fn purchases(&self) -> &[Purchase] {
        &self.purchases
    }
    pub fn writes(&self) -> impl Iterator<Item = &Write> {
        self.money.values().chain(self.before.values()).flatten()
    }
    pub fn balance_at(&self, state: u32, time_ms: u32) -> Option<&Write> {
        let rows = self.money(state);
        rows[..rows.partition_point(|w| w.source.time_ms <= time_ms)]
            .iter()
            .rev()
            .find(|w| w.credit == Credit::Money)
    }
    pub fn money(&self, state: u32) -> &[Write] {
        self.money.get(&state).map_or(&[], Vec::as_slice)
    }
    pub fn before_rewards(&self, info_actor: u32) -> &[Write] {
        self.before.get(&info_actor).map_or(&[], Vec::as_slice)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("non-finite replay frame time")]
    Clock,
    #[error(transparent)]
    Roster(#[from] RosterError),
    #[error(transparent)]
    Event(#[from] GameplayError),
    #[error("unknown economy layout")]
    Unsupported,
    #[error("inconsistent economy observations or totals")]
    Incomplete,
    #[error("invalid economy field or credit value")]
    Field,
    #[error("invalid purchase or controller reference")]
    Reference,
    #[error("RoundInfos children disagree with the parent payload")]
    RoundInfos,
}

#[derive(Default)]
pub struct Builder {
    branch: Option<String>,
    layout: Option<Layout>,
    roster: RosterBuilder,
    shared: bool,
    fields: u64,
    actors: u64,
    events: u64,
    children: u64,
    schedule: Schedule,
    purchases: Purchases,
    updates: Updates,
    money: Balances,
    before: Balances,
    coverage: Coverage,
    error: Option<Error>,
}

history!(vrf_decode::Routes::NONE);

impl Builder {
    pub fn without_roster() -> Self {
        Self {
            shared: true,
            ..Self::default()
        }
    }
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        sticky!(self, {
            if let Some(branch) = projection::enter(&mut self.branch, event, Error::Incomplete)? {
                self.layout = Some(Layout::new(branch)?);
            }
            if !self.shared {
                self.roster.observe(event)?;
            }
            match event {
                ReplayEvent::ContainerEvent(native) => {
                    self.schedule.record(self.events, native)?;
                    self.events += 1;
                }
                ReplayEvent::Records(rows) => self.packet(*rows)?,
                _ => {}
            }
            Ok(())
        })
    }

    pub fn finish(self, replay: &ReplaySummary) -> Result<History, Error> {
        self.complete(replay, None)
    }
    pub fn finish_with_roster(
        self,
        replay: &ReplaySummary,
        roster: &Roster,
    ) -> Result<History, Error> {
        self.complete(replay, Some(roster))
    }
    fn complete(
        mut self,
        replay: &ReplaySummary,
        shared: Option<&Roster>,
    ) -> Result<History, Error> {
        projection::check_clock(self.error, replay, Error::Clock)?;
        if self.branch.as_deref() != Some(projection::branch(replay))
            || self.shared != shared.is_some()
            || (self.events, self.actors, self.fields)
                != (replay.event_chunks, replay.actor_rows, replay.field_rows)
        {
            return Err(Error::Incomplete);
        }
        if self.children != self.coverage.children {
            return Err(Error::RoundInfos);
        }
        let roster = match shared {
            Some(roster) => roster.clone(),
            None => self.roster.finish()?,
        };
        self.schedule.prepare();
        for values in self.before.values_mut() {
            balances::sort(values);
        }
        for values in self.money.values_mut() {
            self.schedule.resets(values, &mut self.coverage);
        }
        let mut snapshots = self.updates.join(&roster, &mut self.coverage);
        for snapshot in &mut snapshots {
            self.schedule.fill(snapshot, &self.money, &self.before);
            self.coverage.snapshots_without_player +=
                u64::from(snapshot.player_state_net_guid.is_none());
            self.coverage.snapshots_without_round += u64::from(snapshot.round.is_none());
            self.coverage.nonzero_start_money +=
                u64::from(snapshot.info.start_of_round_money.is_some_and(|n| n != 0));
            self.coverage.nonzero_start_loadout_values += u64::from(
                snapshot
                    .info
                    .start_of_round_loadout_value
                    .is_some_and(|n| n != 0),
            );
        }
        let purchases = self.purchases.finish(
            &self.schedule,
            &roster,
            &replay.net_guids,
            &mut self.coverage,
        )?;
        Ok(History {
            roster,
            snapshots,
            purchases,
            money: self.money,
            before: self.before,
            coverage: self.coverage,
        })
    }
}
