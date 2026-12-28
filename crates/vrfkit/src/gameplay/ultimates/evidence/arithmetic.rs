//! Validate each origin independently. A bad write must not turn into
//! a carried operand or supply a baseline for the next comparison.
use super::{Change, Entry, History, Origin, Position, Step};

/// Result of checking the held and acquired operands under one origin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Check {
    /// A complete pair with no admissible preceding balance.
    Baseline,
    Compared,
    MissingPair,
    InitialMismatch,
    OutOfRange,
    Reordered,
    NegativeResidual,
}

impl Check {
    #[must_use]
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
    fn check(&self, s: Step, first: Position, prior: bool, zero: bool) -> Check {
        if !prior && (s.held.is_none() || s.acquired.is_none()) {
            return Check::MissingPair;
        }
        let (Some(h), Some(a)) = (s.balance.held, s.balance.acquired) else {
            return Check::MissingPair;
        };
        if zero && h != a {
            return Check::InitialMismatch;
        }
        if !(0..=9).contains(&h) || a <= 0 || h > a {
            return Check::OutOfRange;
        }
        if self
            .last
            .is_some_and(|p| !p.precedes(first) || p.source.time_ms == first.source.time_ms)
        {
            return Check::Reordered;
        }
        if zero {
            return Check::Compared;
        }
        if !prior {
            return Check::Baseline;
        }
        match s.change {
            Some(c) if c.grant < 0 || c.removed < 0 => Check::NegativeResidual,
            Some(_) => Check::Compared,
            None => Check::MissingPair,
        }
    }

    pub(super) fn observe(&mut self, s: Step, first: Position) -> (Check, Check, Option<Change>) {
        let zero = self.last.is_none();
        let measured = self.check(s, first, self.measured, false);
        let conditional = self.check(s, first, self.conditional, zero);
        self.measured = measured.valid();
        self.conditional = conditional.valid();
        self.last = s.acquired.or(s.held).map(|w| w.position);
        let change = match conditional {
            Check::Compared if zero => s.balance.acquired.map(|n| Change {
                grant: i64::from(n),
                removed: 0,
            }),
            Check::Compared => s.change,
            _ => None,
        };
        (measured, conditional, change)
    }

    #[cfg(test)]
    pub(super) fn known(previous: Position) -> Self {
        Self {
            last: Some(previous),
            measured: true,
            conditional: true,
        }
    }
}

/// Arithmetic over an explicit set of point observations. A reset counts
/// toward removed points. Uses, reward pulses and orb receipts are separate.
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
    /// Changes with equal positive grants and removals.
    pub flat_mixed: usize,
}

impl Totals {
    /// Include only the selected entries. Their original baselines remain
    /// intact, even when a player's previous step was in another round.
    #[must_use]
    pub fn from_entries<'a>(entries: impl IntoIterator<Item = &'a Entry>, origin: Origin) -> Self {
        let mut t = Self {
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
        for s in entries {
            t.observations += 1;
            let (check, change) = match origin {
                Origin::FirstWrite => (s.status, s.measured()),
                Origin::Zero => (s.conditional_status, s.conditional),
            };
            if check == Check::Baseline {
                t.baselines += 1;
            } else if let Some(c) = change {
                t.changes += 1;
                t.granted += c.grant;
                t.removed += c.removed;
                if c.grant > 0 && c.removed > 0 {
                    t.mixed += 1;
                    t.flat_mixed += usize::from(c.grant == c.removed);
                }
            } else {
                t.invalid += 1;
            }
        }
        t
    }

    #[must_use]
    pub fn net(&self) -> i64 {
        self.granted - self.removed
    }
}

impl History {
    /// Returns the underlying balance error when that projection failed.
    pub fn totals(&self, origin: Origin) -> Result<Totals, &super::super::Error> {
        self.balances.as_ref()?;
        Ok(Totals::from_entries(&self.steps, origin))
    }
}
