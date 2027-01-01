#![forbid(unsafe_code)]

//! The measured and zero-origin series can independently lose a baseline.
use super::{Change, Entry, History, Origin, Position, Step};
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Check {
    Baseline,
    Compared,
    MissingPair,
    InitialMismatch,
    OutOfRange,
    Reordered,
    NegativeResidual,
}
impl Check {
    pub fn valid(self) -> bool {
        matches!(self, Self::Baseline | Self::Compared)
    }
}
#[derive(Default)]
pub(super) struct Chain {
    last: Option<Position>,
    measured: bool,
    conditional: bool,
}
impl Chain {
    fn check(&self, step: Step, first: Position, have_base: bool, zero: bool) -> Check {
        let Some((held, total)) = step.balance.held.zip(step.balance.acquired) else {
            return Check::MissingPair;
        };
        if !have_base && (step.held.is_none() || step.acquired.is_none()) {
            return Check::MissingPair;
        }
        if zero && held != total {
            return Check::InitialMismatch;
        }
        if !(0..=9).contains(&held) || total <= 0 || held > total {
            return Check::OutOfRange;
        }
        if self
            .last
            .is_some_and(|p| !p.precedes(first) || p.source.time_ms == first.source.time_ms)
        {
            return Check::Reordered;
        }
        match step.change {
            _ if zero => Check::Compared,
            _ if !have_base => Check::Baseline,
            None => Check::MissingPair,
            Some(c) if c.grant < 0 || c.removed < 0 => Check::NegativeResidual,
            Some(_) => Check::Compared,
        }
    }
    pub(super) fn observe(
        &mut self,
        step: Step,
        first: Position,
    ) -> (Check, Check, Option<Change>) {
        let opening = self.last.is_none();
        let measured = self.check(step, first, self.measured, false);
        let conditional = self.check(step, first, self.conditional, opening);
        self.last = step.acquired.or(step.held).map(|w| w.position);
        self.measured = measured.valid();
        self.conditional = conditional.valid();
        let change = match (conditional, opening) {
            (Check::Compared, true) => step.balance.acquired.map(|v| Change {
                grant: i64::from(v),
                removed: 0,
            }),
            (Check::Compared, false) => step.change,
            _ => None,
        };
        (measured, conditional, change)
    }
}
impl Entry {
    pub(super) fn change(&self, origin: Origin) -> Option<Change> {
        match origin {
            Origin::FirstWrite => self.measured(),
            Origin::Zero => self.conditional,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Totals {
    pub origin: Origin,
    pub observations: usize,
    pub baselines: usize,
    pub invalid: usize,
    pub changes: usize,
    pub granted: i64,
    pub removed: i64,
    pub mixed: usize,
    pub flat_mixed: usize,
}
impl Totals {
    pub fn from_entries<'a>(entries: impl IntoIterator<Item = &'a Entry>, origin: Origin) -> Self {
        let mut result = Self {
            origin,
            observations: 0,
            baselines: 0,
            invalid: 0,
            changes: 0,
            granted: 0,
            removed: 0,
            mixed: 0,
            flat_mixed: 0,
        };
        for e in entries {
            result.observations += 1;
            let status = match origin {
                Origin::FirstWrite => e.status,
                Origin::Zero => e.conditional_status,
            };
            if status == Check::Baseline {
                result.baselines += 1;
                continue;
            }
            let Some(change) = e.change(origin) else {
                result.invalid += 1;
                continue;
            };
            result.changes += 1;
            result.granted += change.grant;
            result.removed += change.removed;
            if change.grant > 0 && change.removed > 0 {
                result.mixed += 1;
                result.flat_mixed += usize::from(change.grant == change.removed);
            }
        }
        result
    }
    pub fn net(&self) -> i64 {
        self.granted - self.removed
    }
}
impl History {
    pub fn totals(&self, origin: Origin) -> Result<Totals, &super::super::Error> {
        self.balances.as_ref()?;
        Ok(Totals::from_entries(&self.steps, origin))
    }
}
