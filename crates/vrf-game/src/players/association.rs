#![forbid(unsafe_code)]

//! Temporal corroboration is reciprocal. A single nearby candidate is still
//! shared if another source could claim it, even one with several candidates.
use crate::{DeathLedger, DeathRound, IdentityStatus};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Association {
    #[default]
    Ineligible,
    Missing,
    Ambiguous {
        candidates: usize,
    },
    Shared {
        claims: usize,
    },
    Unique {
        index: usize,
        lag_ms: u32,
    },
}

impl Association {
    pub const fn index(self) -> Option<usize> {
        if let Self::Unique { index, .. } = self {
            Some(index)
        } else {
            None
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Associations {
    pub forward: Vec<Association>,
    pub reverse: Vec<Association>,
}

type Row<K> = (K, u32, usize);
struct Side<K> {
    eligible: Vec<Row<K>>,
    matches: Vec<Association>,
}
impl<K: Copy + Ord> Side<K> {
    fn new(input: impl ExactSizeIterator<Item = Option<(K, u32)>>) -> Self {
        let matches = vec![Association::Ineligible; input.len()];
        let mut eligible: Vec<_> = input
            .enumerate()
            .filter_map(|(i, r)| r.map(|(k, t)| (k, t, i)))
            .collect();
        eligible.sort_unstable();
        Self { eligible, matches }
    }
    fn near(&self, key: K, time: u32, span: u32, forward: bool) -> &[Row<K>] {
        let (lo, hi) = if forward {
            (time, time.saturating_add(span))
        } else {
            (time.saturating_sub(span), time)
        };
        let start = self
            .eligible
            .partition_point(|&(k, t, _)| (k, t) < (key, lo));
        let tail = &self.eligible[start..];
        &tail[..tail.partition_point(|&(k, t, _)| (k, t) <= (key, hi))]
    }
    fn resolve(&mut self, other: &Self, span: u32, forward: bool) {
        for &(key, time, i) in &self.eligible {
            self.matches[i] = match other.near(key, time, span, forward) {
                [] => Association::Missing,
                &[(_, found, index)] => {
                    let claims = self.near(key, found, span, !forward).len();
                    if claims == 1 {
                        Association::Unique {
                            index,
                            lag_ms: time.abs_diff(found),
                        }
                    } else {
                        Association::Shared { claims }
                    }
                }
                many => Association::Ambiguous {
                    candidates: many.len(),
                },
            }
        }
    }
}
pub(crate) fn associate<K: Copy + Ord>(
    left: impl ExactSizeIterator<Item = Option<(K, u32)>>,
    right: impl ExactSizeIterator<Item = Option<(K, u32)>>,
    window: u32,
) -> Associations {
    let mut a = Side::new(left);
    let mut b = Side::new(right);
    a.resolve(&b, window, true);
    b.resolve(&a, window, false);
    Associations {
        forward: a.matches,
        reverse: b.matches,
    }
}

impl DeathLedger {
    /// Match by resolved victim and round with a forward window of 50 ms.
    /// Revisions are kept in the output index space but cannot compete.
    pub fn victim_matches(&self) -> Associations {
        let native = self.deaths.iter().map(|death| {
            let DeathRound::Resolved(round) = death.round else {
                return None;
            };
            let victim = &death.victim;
            if victim.status != IdentityStatus::Resolved {
                return None;
            }
            Some((
                (victim.player_state_net_guid?, round.round_number),
                death.time_ms,
            ))
        });
        let evidence = self.observations.iter().map(|obs| {
            if obs.revises.is_some() {
                return None;
            }
            let row = &obs.update;
            let key = (row.victim?.net_guid, u32::try_from(row.round_number?).ok()?);
            Some((key, row.source.time_ms))
        });
        associate(native, evidence, 50)
    }
}
