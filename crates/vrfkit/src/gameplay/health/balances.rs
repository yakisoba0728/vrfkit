//! Compare like-for-like section writes without accumulating deltas into
//! a synthetic result. No state crosses an actor, handler or channel gap.

use super::{Call, Change, Coverage, History, Route, TOLERANCE};
use crate::NetGuidRecord;
use std::{collections::BTreeMap, sync::Arc};

/// One transmitted section. A missing registry path never erases the GUID.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Balance {
    /// Index in [`History::calls`].
    pub call: usize,
    pub element_index: u8,
    pub section: Change,
    /// Name and outer from the final main registry when available.
    pub section_path: Option<Arc<str>>,
    pub section_outer_net_guid: Option<u32>,
    pub repeated_reference: bool,
    /// For comparison only, negate decay and independent section deltas.
    /// The signed wire value remains in [`Self::section`].
    pub change_for_comparison: f64,
    /// Indices in [`History::balances`]. A zero or repeated GUID has
    /// no predecessor and never seeds a future comparison.
    pub previous: Option<usize>,
    pub prior_to_previous: Option<usize>,
    /// Prior result plus the comparison change minus the reported result.
    pub residual: Option<f64>,
    /// The same calculation with the opposite sign of the change.
    pub opposite_residual: Option<f64>,
    /// The same calculation with the result two observations earlier.
    pub prior_to_previous_residual: Option<f64>,
}

/// Two or more section broadcasts with the same distinct section set,
/// consecutive event indices and different leading sections in one tick.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Sweep {
    /// Indices in [`History::calls`] in physical order.
    pub calls: Vec<usize>,
    /// Every section appeared as the leading entry.
    pub complete: bool,
    /// Sorted section GUIDs whose reported result differed from the first call.
    pub changed_sections: Vec<u32>,
}

impl Sweep {
    fn continues(&self, calls: &[Call], next: &Call) -> bool {
        let first = &calls[self.calls[0]];
        let last = &calls[*self.calls.last().expect("nonempty")];
        let items = next.changes();
        last.before(next)
            && last.source.time_ms == next.source.time_ms
            && last.source.object_net_guid == next.source.object_net_guid
            && last.respawn_number() == next.respawn_number()
            && last.event_index().and_then(|n| n.checked_add(1)) == next.event_index()
            && first.changes().len() == items.len()
            && first.changes().iter().all(|s| {
                items
                    .iter()
                    .any(|n| n.component_net_guid == s.component_net_guid)
            })
            && self
                .calls
                .iter()
                .all(|&i| calls[i].changes()[0].component_net_guid != items[0].component_net_guid)
    }

    fn add(&mut self, calls: &[Call], index: usize) {
        self.calls.push(index);
        let first = calls[self.calls[0]].changes();
        self.complete = self.calls.len() == first.len();
        for item in calls[index].changes() {
            let id = item.component_net_guid;
            if first
                .iter()
                .any(|c| c.component_net_guid == id && c.life_result != item.life_result)
            {
                if let Err(i) = self.changed_sections.binary_search(&id) {
                    self.changed_sections.insert(i, id);
                }
            }
        }
    }
}

#[derive(Default)]
struct ActorSections {
    latest: BTreeMap<(Option<u32>, u32), usize>,
    sweep: Option<Sweep>,
}

impl ActorSections {
    fn flush(&mut self, output: &mut Vec<Sweep>) {
        if let Some(s) = self.sweep.take().filter(|s| s.calls.len() > 1) {
            output.push(s);
        }
    }

    fn track(&mut self, calls: &[Call], index: usize, output: &mut Vec<Sweep>) {
        let c = &calls[index];
        let valid = c.route == Route::SectionLifeChange
            && !c.changes().is_empty()
            && c.changes().iter().enumerate().all(|(i, s)| {
                s.component_net_guid != 0
                    && !c.changes()[..i]
                        .iter()
                        .any(|t| t.component_net_guid == s.component_net_guid)
            });
        if !valid || self.sweep.as_ref().is_some_and(|s| !s.continues(calls, c)) {
            self.flush(output);
        }
        if valid {
            self.sweep.get_or_insert_default().add(calls, index);
        }
        if c.result.is_err() {
            self.latest.clear();
        }
    }
}

impl History {
    pub(super) fn compare(&mut self, registry: &[NetGuidRecord]) {
        let mut actors = BTreeMap::<u32, ActorSections>::new();
        for i in 0..self.calls.len() {
            let call = &self.calls[i];
            let actor = actors.entry(call.source.actor_net_guid).or_default();
            actor.track(&self.calls, i, &mut self.sweeps);
            let residual = call.residual();
            if let Some(diff) = residual {
                self.coverage.compared_amounts += 1;
                self.coverage.different_amounts += u64::from(diff.abs() > TOLERANCE);
            }
            let start = self.balances.len();
            for (element, &section) in call.changes().iter().enumerate() {
                let id = section.component_net_guid;
                let key = (call.source.object_net_guid, id);
                let repeated = call
                    .changes()
                    .iter()
                    .filter(|s| s.component_net_guid == id)
                    .count()
                    > 1;
                let previous = if repeated || id == 0 {
                    actor.latest.remove(&key);
                    None
                } else {
                    actor
                        .latest
                        .insert(key, self.balances.len())
                        .filter(|&prior| self.calls[self.balances[prior].call].before(call))
                };
                let older = previous.and_then(|prior| self.balances[prior].previous);
                let life = f64::from(section.life_result);
                let delta = f64::from(section.delta_life);
                let change =
                    if matches!(call.route, Route::SectionLifeChange | Route::OverhealDecay) {
                        -delta
                    } else {
                        delta
                    };
                let result = |prior: usize| f64::from(self.balances[prior].section.life_result);
                let registration = (id != 0)
                    .then(|| registry.binary_search_by_key(&id, |g| g.net_guid).ok())
                    .flatten()
                    .map(|idx| &registry[idx]);
                let row = Balance {
                    call: i,
                    element_index: element as u8,
                    section,
                    section_path: registration.map(|r| Arc::clone(&r.path)),
                    section_outer_net_guid: registration.and_then(|r| r.outer_net_guid),
                    repeated_reference: repeated,
                    change_for_comparison: change,
                    previous,
                    prior_to_previous: older,
                    residual: previous.map(|p| result(p) + change - life),
                    opposite_residual: previous.map(|p| result(p) - change - life),
                    prior_to_previous_residual: older.map(|p| result(p) + change - life),
                };
                self.coverage.compare(&row);
                self.balances.push(row);
            }
            self.calls[i].balances = start..self.balances.len();
            self.calls[i].amount_residual = residual;
        }
        for actor in actors.values_mut() {
            actor.flush(&mut self.sweeps);
        }
        self.sweeps.sort_unstable_by_key(|s| s.calls[0]);
        for sweep in &self.sweeps {
            self.coverage.complete_sweeps += u64::from(sweep.complete);
            self.coverage.changing_sweeps += u64::from(!sweep.changed_sections.is_empty());
        }
    }
}

impl Coverage {
    fn compare(&mut self, row: &Balance) {
        let within = |v: Option<f64>| u64::from(v.is_some_and(|r| r.abs() <= TOLERANCE));
        self.prior_sections += u64::from(row.residual.is_some());
        self.balanced += within(row.residual);
        self.opposite_balanced += within(row.opposite_residual);
        self.older_sections += u64::from(row.prior_to_previous_residual.is_some());
        self.older_balanced += within(row.prior_to_previous_residual);
    }
}
