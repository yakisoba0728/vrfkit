#![forbid(unsafe_code)]

//! Align component writes to native round openings. Packet and row
//! ordinals break clock ties. Reset evidence must be corroborated.
use super::{Balances, Coverage, Credit, Error, Reset, RoundStart, Snapshot, Write};
use crate::{
    GameplayKind,
    events::{Activity, project_native},
};
use std::collections::{BTreeMap, BTreeSet};
use vrf_engine::EventChunk;

#[derive(Default)]
pub(super) struct Schedule {
    starts: Vec<RoundStart>,
    switches: Vec<u32>,
    rounds: BTreeMap<u32, Option<usize>>,
}

impl Schedule {
    pub fn record(&mut self, event_row_ordinal: u64, native: &EventChunk<'_>) -> Result<(), Error> {
        if matches!(native.group.as_str(), "roundStarted" | "switchTeams") {
            match project_native(native, Activity::ClockOnly)?.map(|e| e.kind) {
                Some(GameplayKind::RoundStarted { round_number }) => self.starts.push(RoundStart {
                    event_row_ordinal,
                    time_ms: native.time1,
                    round_number,
                }),
                Some(GameplayKind::SwitchTeams { .. }) => self.switches.push(native.time1),
                _ => {}
            }
        }
        Ok(())
    }
    pub fn prepare(&mut self) {
        self.starts.sort_by_key(|r| (r.time_ms, r.round_number));
        self.switches.sort_unstable();
        for (i, r) in self.starts.iter().enumerate() {
            self.rounds
                .entry(r.round_number)
                .and_modify(|value| *value = None)
                .or_insert(Some(i));
        }
    }
    fn count(&self, time: u32) -> usize {
        self.starts.partition_point(|s| s.time_ms <= time)
    }
    pub fn at(&self, time: u32) -> Option<RoundStart> {
        self.starts[..self.count(time)].last().copied()
    }
    fn switching(&self, time: u32) -> bool {
        let n = self.switches.partition_point(|&s| s <= time);
        self.switches[..n]
            .last()
            .is_some_and(|&s| self.count(s) == self.count(time))
    }
    pub fn resets(&self, writes: &mut [Write], stats: &mut Coverage) {
        sort(writes);
        let mut first = BTreeMap::new();
        let mut grants = BTreeSet::new();
        for row in writes.iter() {
            match row.credit {
                Credit::StartOfRoundMoney => {
                    first
                        .entry(self.count(row.source.time_ms))
                        .or_insert(row.value);
                }
                Credit::TotalMoneyGranted if row.value == 5000 => {
                    grants.insert(row.point());
                }
                _ => {}
            }
        }
        let mut paired = BTreeSet::new();
        for row in writes
            .iter()
            .filter(|row| row.credit == Credit::StartOfRoundMoney && row.value == 0)
        {
            let point = row.point();
            let n = self.count(point.0);
            if n > 0
                && grants.contains(&point)
                && first.get(&(n + 1)) == Some(&5000)
                && !self.switching(point.0)
            {
                paired.insert(point);
            }
        }
        stats.paired_grants += paired.len() as u64;
        for row in writes {
            if self.switching(row.source.time_ms) {
                row.reset = Some(Reset::SideSwitch);
                stats.side_switch_balances += u64::from(row.credit == Credit::Money);
            } else if paired.contains(&row.point()) {
                row.reset = Some(Reset::PairedGrant);
            }
        }
    }

    pub fn fill(&self, snapshot: &mut Snapshot, money: &Balances, before: &Balances) {
        let Some(i) = snapshot
            .info
            .round_number
            .and_then(|n| u32::try_from(n).ok())
            .and_then(|n| self.rounds.get(&n))
            .copied()
            .flatten()
        else {
            return;
        };
        let start = self.starts[i];
        let end = self.starts.get(i + 1).map(|r| r.time_ms);
        snapshot.round = Some(start);
        snapshot.end_money_before_rewards = through(before, snapshot.owner_info_net_guid, end)
            .last()
            .copied();
        let Some(state) = snapshot.player_state_net_guid else {
            return;
        };
        let rows = through(money, state, end);
        let (previous, current) =
            rows.split_at(rows.partition_point(|r| r.source.time_ms < start.time_ms));
        let latest = |credit| {
            current
                .iter()
                .rev()
                .filter(|w| w.reset.is_none())
                .chain(previous.iter().rev())
                .find(|w| w.credit == credit)
                .copied()
        };
        snapshot.start_money =
            latest(Credit::StartOfRoundMoney).filter(|w| w.reset.is_none() || w.value != 0);
        snapshot.total_money_granted = latest(Credit::TotalMoneyGranted);
        let balances = current.iter().filter(|r| r.credit == Credit::Money);
        snapshot.last_money = balances.clone().next_back().copied();
        let carry = previous.iter().rev().find(|r| r.credit == Credit::Money);
        snapshot.money_low = balances
            .filter(|w| w.reset.is_none())
            .chain(carry)
            .chain(snapshot.start_money.as_ref())
            .map(|w| w.value)
            .min();
    }
}

impl Write {
    fn point(&self) -> (u32, u32) {
        (self.source.time_ms, self.source.packet_id)
    }
}
pub(super) fn sort(rows: &mut [Write]) {
    rows.sort_unstable_by_key(|r| (r.point(), r.field_row_ordinal));
}
fn through(balances: &Balances, actor: u32, end: Option<u32>) -> &[Write] {
    let rows = balances.get(&actor).map_or(&[][..], Vec::as_slice);
    end.map_or(rows, |time| {
        &rows[..rows.partition_point(|r| r.source.time_ms < time)]
    })
}
