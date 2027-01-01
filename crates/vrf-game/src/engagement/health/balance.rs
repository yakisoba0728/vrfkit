#![forbid(unsafe_code)]

//! Compare ordered life section changes. A refusal breaks the comparison
//! chain for the entire receiver. Repeated section IDs break that key alone.
use super::{Call, Change, Coverage, History, Route, TOLERANCE};
use std::sync::Arc;
use vrf_records::{FxHashMap, NetGuidRecord};

#[derive(Clone, Debug, PartialEq)]
pub struct Balance {
    pub call: usize,
    pub element_index: u8,
    pub section: Change,
    pub section_path: Option<Arc<str>>,
    pub section_outer_net_guid: Option<u32>,
    pub repeated_reference: bool,
    pub change_for_comparison: f64,
    pub previous: Option<usize>,
    pub prior_to_previous: Option<usize>,
    pub residual: Option<f64>,
    pub opposite_residual: Option<f64>,
    pub prior_to_previous_residual: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sweep {
    pub calls: Vec<usize>,
    pub complete: bool,
    pub changed_sections: Vec<u32>,
}

fn distinct(sections: &[Change]) -> bool {
    !sections.is_empty()
        && sections.iter().enumerate().all(|(i, s)| {
            s.component_net_guid != 0
                && !sections[..i]
                    .iter()
                    .any(|p| p.component_net_guid == s.component_net_guid)
        })
}

impl Sweep {
    fn accepts(&self, calls: &[Call], next: &Call) -> bool {
        let Some((&first, tail)) = self.calls.split_first() else {
            return true;
        };
        let last = &calls[tail.last().copied().unwrap_or(first)];
        let new = next.changes();
        let base = calls[first].changes();
        last.before(next)
            && last.source.time_ms == next.source.time_ms
            && last.source.object_net_guid == next.source.object_net_guid
            && last.respawn_number() == next.respawn_number()
            && last.event_index().and_then(|n| n.checked_add(1)) == next.event_index()
            && base.len() == new.len()
            && base.iter().all(|s| {
                new.iter()
                    .any(|n| n.component_net_guid == s.component_net_guid)
            })
            && self.calls.iter().all(|&index| {
                calls[index].changes()[0].component_net_guid != new[0].component_net_guid
            })
    }

    fn push(&mut self, calls: &[Call], index: usize) {
        self.calls.push(index);
        let original = calls[self.calls[0]].changes();
        self.complete = self.calls.len() == original.len();
        for next in calls[index].changes() {
            let id = next.component_net_guid;
            if original
                .iter()
                .any(|old| old.component_net_guid == id && old.life_result != next.life_result)
            {
                if let Err(i) = self.changed_sections.binary_search(&id) {
                    self.changed_sections.insert(i, id);
                }
            }
        }
    }

    fn flush(&mut self, output: &mut Vec<Self>) {
        let finished = std::mem::take(self);
        if finished.calls.len() > 1 {
            output.push(finished);
        }
    }
}

#[derive(Default)]
struct Sections {
    latest: FxHashMap<(Option<u32>, u32), usize>,
    sweep: Sweep,
}

impl Sections {
    fn visit(&mut self, calls: &[Call], index: usize, output: &mut Vec<Sweep>) {
        let call = &calls[index];
        if call.result.is_err() {
            self.latest.clear();
        }
        let sweep = call.route == Route::SectionLifeChange && distinct(call.changes());
        if !sweep || !self.sweep.accepts(calls, call) {
            self.sweep.flush(output);
        }
        if sweep {
            self.sweep.push(calls, index);
        }
    }
}

impl History {
    pub(super) fn compare(&mut self, registry: &[NetGuidRecord]) {
        let mut streams = FxHashMap::<u32, Sections>::default();
        for index in 0..self.calls.len() {
            let actor = self.calls[index].source.actor_net_guid;
            let sections = streams.entry(actor).or_default();
            sections.visit(&self.calls, index, &mut self.sweeps);
            let start = self.balances.len();
            for i in 0..self.calls[index].changes().len() {
                let balance = self.balance(index, i, sections, registry);
                self.coverage.record_balance(&balance);
                self.balances.push(balance);
            }
            let call = &mut self.calls[index];
            call.balances = start..self.balances.len();
            call.amount_residual = call.residual();
            if let Some(diff) = call.amount_residual {
                self.coverage.compared_amounts += 1;
                self.coverage.different_amounts += u64::from(diff.abs() > TOLERANCE);
            }
        }
        for stream in streams.values_mut() {
            stream.sweep.flush(&mut self.sweeps);
        }
        self.sweeps.sort_unstable_by_key(|s| s.calls[0]);
        for sweep in &self.sweeps {
            self.coverage.complete_sweeps += u64::from(sweep.complete);
            self.coverage.changing_sweeps += u64::from(!sweep.changed_sections.is_empty());
        }
    }

    fn balance(
        &self,
        index: usize,
        i: usize,
        sections: &mut Sections,
        registry: &[NetGuidRecord],
    ) -> Balance {
        let call = &self.calls[index];
        let section = call.changes()[i];
        let id = section.component_net_guid;
        let repeated_reference = call
            .changes()
            .iter()
            .enumerate()
            .any(|(j, other)| i != j && other.component_net_guid == id);
        let key = (call.source.object_net_guid, id);
        let previous = if repeated_reference || id == 0 {
            sections.latest.remove(&key);
            None
        } else {
            sections
                .latest
                .insert(key, self.balances.len())
                .filter(|&p| self.calls[self.balances[p].call].before(call))
        };
        let older = previous.and_then(|p| self.balances[p].previous);
        let life = f64::from(section.life_result);
        let delta = f64::from(section.delta_life);
        let change = match call.route {
            Route::SectionLifeChange | Route::OverhealDecay => -delta,
            _ => delta,
        };
        let result = |p: usize| f64::from(self.balances[p].section.life_result);
        let registration = if id == 0 {
            None
        } else {
            registry
                .binary_search_by_key(&id, |r| r.net_guid)
                .ok()
                .map(|i| &registry[i])
        };
        Balance {
            call: index,
            element_index: i as u8,
            section,
            previous,
            repeated_reference,
            change_for_comparison: change,
            prior_to_previous: older,
            residual: previous.map(|p| result(p) + change - life),
            opposite_residual: previous.map(|p| result(p) - change - life),
            prior_to_previous_residual: older.map(|p| result(p) + change - life),
            section_path: registration.map(|r| r.path.clone()),
            section_outer_net_guid: registration.and_then(|r| r.outer_net_guid),
        }
    }
}

impl Coverage {
    fn record_balance(&mut self, row: &Balance) {
        let close = |r: Option<f64>| u64::from(r.is_some_and(|diff| diff.abs() <= TOLERANCE));
        self.prior_sections += u64::from(row.previous.is_some());
        self.older_sections += u64::from(row.prior_to_previous.is_some());
        self.balanced += close(row.residual);
        self.opposite_balanced += close(row.opposite_residual);
        self.older_balanced += close(row.prior_to_previous_residual);
    }
}
