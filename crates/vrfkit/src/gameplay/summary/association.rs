//! Two-way associations on a bounded, forward native-to-replication clock.
//! Count both candidate sets before checking any corroborating observation.

use super::{DeathLedger, DeathRound, IdentityStatus};

/// An index always refers to the original slice on the other side of a join.
/// A shared candidate has one forward option and multiple reverse claims.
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
    /// Neither order nor an agreeing secondary field can break a tie.
    #[must_use]
    pub const fn index(self) -> Option<usize> {
        match self {
            Self::Unique { index, .. } => Some(index),
            _ => None,
        }
    }
}

/// Results in the source slices' original order. No unmatched entries are dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Associations {
    pub forward: Vec<Association>,
    pub reverse: Vec<Association>,
}

type Entry<K> = (K, u32, usize);

fn range<K: Copy + Ord>(rows: &[Entry<K>], key: K, lo: u32, hi: u32) -> &[Entry<K>] {
    let first = rows.partition_point(|&(k, t, _)| (k, t) < (key, lo));
    let end = rows.partition_point(|&(k, t, _)| (k, t) <= (key, hi));
    &rows[first..end]
}

// Only materialize sorted source coordinates, even if all timestamps are equal.
pub(in crate::gameplay) fn associate<K: Copy + Ord>(
    left: impl ExactSizeIterator<Item = Option<(K, u32)>>,
    right: impl ExactSizeIterator<Item = Option<(K, u32)>>,
    window: u32,
) -> Associations {
    fn ordered<K: Copy + Ord>(rows: impl Iterator<Item = Option<(K, u32)>>) -> Vec<Entry<K>> {
        let mut kept: Vec<_> = rows
            .enumerate()
            .filter_map(|(i, row)| {
                let (key, ms) = row?;
                Some((key, ms, i))
            })
            .collect();
        kept.sort_unstable();
        kept
    }
    fn select<K: Copy + Ord>(
        options: &[Entry<K>],
        ms: u32,
        claims: impl FnOnce(K, u32) -> usize,
    ) -> Association {
        match options {
            [] => Association::Missing,
            &[(key, at, index)] => match claims(key, at) {
                1 => Association::Unique {
                    index,
                    lag_ms: ms.abs_diff(at),
                },
                claims => Association::Shared { claims },
            },
            _ => Association::Ambiguous {
                candidates: options.len(),
            },
        }
    }
    let mut result = Associations {
        forward: vec![Association::Ineligible; left.len()],
        reverse: vec![Association::Ineligible; right.len()],
    };
    let (left, right) = (ordered(left), ordered(right));
    let before = |key, at: u32| range(&left, key, at.saturating_sub(window), at);
    let after = |key, at: u32| range(&right, key, at, at.saturating_add(window));
    for &(key, ms, i) in &left {
        result.forward[i] = select(after(key, ms), ms, |k, at| before(k, at).len());
    }
    for &(key, ms, i) in &right {
        result.reverse[i] = select(before(key, ms), ms, |k, at| after(k, at).len());
    }
    result
}

impl DeathLedger {
    /// Associate each resolved native victim and round with complete main
    /// observations in the next 0..=50 ms. This does not establish credit or
    /// modify the stricter instigator-sensitive [`super::Death`] corroboration.
    /// Forward indices address [`Self::observations`], reverse indices
    /// address [`Self::deaths`]. Finisher revisions stay ineligible.
    #[must_use]
    pub fn victim_matches(&self) -> Associations {
        let deaths = self.deaths.iter().map(|death| {
            let DeathRound::Resolved(start) = death.round else {
                return None;
            };
            if death.victim.status != IdentityStatus::Resolved {
                return None;
            }
            let state = death.victim.player_state_net_guid?;
            Some(((state, start.round_number), death.time_ms))
        });
        let kills = self.observations.iter().map(|row| {
            if row.revises.is_some() {
                return None;
            }
            let update = &row.update;
            let number = u32::try_from(update.round_number?).ok()?;
            Some(((update.victim?.net_guid, number), update.source.time_ms))
        });
        associate(deaths, kills, 50)
    }
}

#[cfg(test)]
mod tests {
    use super::{Association::*, *};

    #[test]
    fn forward_only_saturating_window_and_unfiltered_indices() {
        let left = [
            Some((1, 0)),
            None,
            Some((2, 1)),
            Some((3, 3)),
            Some((4, u32::MAX)),
        ];
        let right = [
            None,
            Some((2, 52)),
            Some((3, 2)),
            Some((4, u32::MAX)),
            Some((1, 50)),
        ];
        let matches = associate(left.into_iter(), right.into_iter(), 50);
        assert_eq!(
            matches.forward,
            [
                Unique {
                    index: 4,
                    lag_ms: 50
                },
                Ineligible,
                Missing,
                Missing,
                Unique {
                    index: 3,
                    lag_ms: 0
                },
            ]
        );
        assert_eq!(matches.reverse[1], Missing);
        assert_eq!(matches.reverse[2], Missing);
        assert_eq!(
            matches.reverse[4],
            Unique {
                index: 0,
                lag_ms: 50
            }
        );
    }

    #[test]
    fn ambiguous_neighbors_still_compete_for_shared_rows() {
        let left = [Some((1, 10)), Some((1, 8))];
        let right = [Some((1, 58)), Some((1, 9))];
        let matches = associate(left.into_iter(), right.into_iter(), 50);
        assert_eq!(
            matches.forward,
            [Shared { claims: 2 }, Ambiguous { candidates: 2 }]
        );
        assert_eq!(
            matches.reverse,
            [Ambiguous { candidates: 2 }, Shared { claims: 2 }]
        );
    }
}
