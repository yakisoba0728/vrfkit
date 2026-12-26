//! Event windows and component credit. The event clock can go backwards
//! in file order, so all temporal joins follow a completed read.

use std::collections::{BTreeMap, BTreeSet};

use super::{Coverage, Credit, Reset, RoundStart, Snapshot, Write};

#[derive(Default)]
pub(super) struct Schedule {
    pub starts: Vec<RoundStart>,
    pub switches: Vec<u32>,
    numbers: BTreeMap<u32, Option<usize>>,
}

impl Schedule {
    pub fn prepare(&mut self) {
        self.starts.sort_by_key(|s| (s.time_ms, s.round_number));
        self.switches.sort_unstable();
        for (i, start) in self.starts.iter().enumerate() {
            self.numbers
                .entry(start.round_number)
                .and_modify(|slot| *slot = None)
                .or_insert(Some(i));
        }
    }

    fn count(&self, time: u32) -> usize {
        self.starts.partition_point(|s| s.time_ms <= time)
    }

    pub fn at(&self, time: u32) -> Option<RoundStart> {
        self.starts[..self.count(time)].last().copied()
    }

    // The switch can have the same time as a start. A strictly later
    // roundStarted ends the reset interval even if it repeats a number.
    fn switching(&self, time: u32) -> bool {
        let end = self.switches.partition_point(|&s| s <= time);
        self.switches[..end]
            .last()
            .is_some_and(|&s| self.count(s) == self.count(time))
    }

    pub fn mark_resets(&self, writes: &mut [Write], counts: &mut Coverage) {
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
        let paired: BTreeSet<_> = writes
            .iter()
            .filter(|r| r.credit == Credit::StartOfRoundMoney && r.value == 0)
            .map(Write::point)
            .filter(|&(t, p)| {
                let n = self.count(t);
                n != 0
                    && grants.contains(&(t, p))
                    && first.get(&(n + 1)) == Some(&5000)
                    && !self.switching(t)
            })
            .collect();
        counts.paired_grants += paired.len() as u64;
        for row in writes {
            if self.switching(row.source.time_ms) {
                row.reset = Some(Reset::SideSwitch);
                counts.side_switch_balances += u64::from(row.credit == Credit::Money);
            } else if paired.contains(&row.point()) {
                row.reset = Some(Reset::PairedGrant);
            }
        }
    }

    pub fn fill(&self, row: &mut Snapshot, money: &[Write], before: &[Write]) {
        let Some(&Some(index)) = row
            .info
            .round_number
            .and_then(|n| u32::try_from(n).ok())
            .and_then(|n| self.numbers.get(&n))
        else {
            return;
        };
        let start = self.starts[index];
        row.round = Some(start);
        let end = self.starts.get(index + 1);
        row.end_money_before_rewards = through_round(before, end).last().copied();
        if row.player_state_net_guid.is_none() {
            return;
        }
        let writes = through_round(money, end);
        let (earlier, current) =
            writes.split_at(writes.partition_point(|r| r.source.time_ms < start.time_ms));
        let latest = |credit| {
            current
                .iter()
                .rev()
                .filter(|r| r.reset.is_none())
                .chain(earlier.iter().rev())
                .find(|r| r.credit == credit)
                .copied()
        };
        row.start_money =
            latest(Credit::StartOfRoundMoney).filter(|r| r.value != 0 || r.reset.is_none());
        row.total_money_granted = latest(Credit::TotalMoneyGranted);
        let balance = |r: &&Write| r.credit == Credit::Money;
        row.last_money = current.iter().rev().find(balance).copied();
        row.money_low = current
            .iter()
            .filter(balance)
            .filter(|r| r.reset.is_none())
            .chain(earlier.iter().rev().find(balance))
            .chain(row.start_money.as_ref())
            .map(|r| r.value)
            .min();
    }
}

impl Write {
    fn point(&self) -> (u32, u32) {
        (self.source.time_ms, self.source.packet_id)
    }
}

pub(super) fn sort(writes: &mut [Write]) {
    writes.sort_unstable_by_key(|r| (r.point(), r.field_row_ordinal));
}

fn through_round<'a>(rows: &'a [Write], end: Option<&RoundStart>) -> &'a [Write] {
    end.map_or(rows, |s| {
        &rows[..rows.partition_point(|r| r.source.time_ms < s.time_ms)]
    })
}
