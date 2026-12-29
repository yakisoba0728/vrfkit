#![forbid(unsafe_code)]

//! Indexes hold storage positions, so moving the groups vector is safe.
//! On retirement only the keys of the displaced declaration need updating.

use crate::path::group_leaf;
use crate::{FxHashMap, NetFieldExportGroup, for_each_replay_path_key};
use std::collections::BTreeSet;
use std::collections::hash_map::Entry;

// Exact paths sort after aliases. Within a category the latest *storage*
// position wins, even when an earlier position was replaced more recently.
type Claim = (bool, usize);

// Only collisions need an ordered set. Keep the winner separate so lookups
// never traverse the tree. Ordinary entries fit in the space of one claim.
struct Contested {
    winner: Claim,
    others: BTreeSet<Claim>,
}

enum Owners {
    One(Claim),
    Shared(Box<Contested>),
}

impl Owners {
    fn insert(&mut self, mut claim: Claim) {
        match self {
            Self::One(current) if *current != claim => {
                *self = Self::Shared(Box::new(Contested {
                    winner: claim.max(*current),
                    others: BTreeSet::from([claim.min(*current)]),
                }));
            }
            Self::Shared(shared) if shared.winner != claim => {
                if claim > shared.winner {
                    std::mem::swap(&mut shared.winner, &mut claim);
                }
                shared.others.insert(claim);
            }
            _ => {}
        }
    }

    fn winner(&self) -> usize {
        match self {
            Self::One((_, position)) => *position,
            Self::Shared(shared) => shared.winner.1,
        }
    }

    // An ambiguous leaf must stop candidate lookup, even if a later candidate
    // would be unique. The outer Option in leaf() distinguishes missing keys.
    fn unique(&self) -> Option<usize> {
        match self {
            Self::One((_, position)) => Some(*position),
            Self::Shared(_) => None,
        }
    }
}

#[derive(Default)]
struct Keys(FxHashMap<Box<str>, Owners>);

impl Keys {
    fn add(&mut self, key: &str, claim: Claim) {
        match self.0.entry(key.into()) {
            Entry::Vacant(entry) => {
                entry.insert(Owners::One(claim));
            }
            Entry::Occupied(mut entry) => entry.get_mut().insert(claim),
        }
    }

    /// True if this was the last claimant.
    fn remove(&mut self, key: &str, claim: Claim) -> bool {
        let owners = self.0.get_mut(key).expect("retiring a registered key");
        match owners {
            Owners::One(existing) => {
                debug_assert_eq!(*existing, claim);
                self.0.remove(key);
                true
            }
            Owners::Shared(shared) => {
                if shared.winner == claim {
                    shared.winner = shared.others.pop_last().expect("multiple claimants");
                } else {
                    let removed = shared.others.remove(&claim);
                    debug_assert!(removed);
                }
                if shared.others.is_empty() {
                    *owners = Owners::One(shared.winner);
                }
                false
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Indexes {
    paths: Keys,
    leaves: Keys,
    by_number: FxHashMap<u32, usize>,
    pub(super) longest_leaf: usize,
}

impl Indexes {
    pub(super) fn is_empty(&self) -> bool {
        self.by_number.is_empty()
    }

    pub(super) fn clear(&mut self) {
        self.by_number.clear();
        self.paths.0.clear();
        self.leaves.0.clear();
        self.longest_leaf = 0;
    }

    pub(super) fn reserve(&mut self, count: usize) {
        self.by_number.reserve(count);
        self.paths.0.reserve(count);
        self.leaves.0.reserve(count);
    }

    #[inline]
    pub(super) fn path(&self, key: &str) -> Option<usize> {
        self.paths.0.get(key).map(Owners::winner)
    }

    #[inline]
    pub(super) fn number(&self, index: u32) -> Option<usize> {
        self.by_number.get(&index).copied()
    }

    #[inline]
    pub(super) fn leaf(&self, name: &str) -> Option<Option<usize>> {
        self.leaves.0.get(name).map(Owners::unique)
    }

    pub(super) fn insert(&mut self, position: usize, group: &NetFieldExportGroup) {
        self.by_number.insert(group.path_name_index, position);
        for_each_replay_path_key(&group.path, |key| {
            self.paths.add(key, (key == group.path, position));
        });
        if let Some(name) = group_leaf(&group.path) {
            self.longest_leaf = self.longest_leaf.max(name.len());
            self.leaves.add(name, (true, position));
        }
    }

    pub(super) fn renumber(&mut self, position: usize, from: u32, to: u32) {
        if from != to {
            self.by_number.remove(&from);
            self.by_number.insert(to, position);
        }
    }

    pub(super) fn retire(&mut self, position: usize, group: &NetFieldExportGroup) {
        self.by_number.remove(&group.path_name_index);
        for_each_replay_path_key(&group.path, |key| {
            self.paths.remove(key, (key == group.path, position));
        });
        if let Some(name) = group_leaf(&group.path) {
            if self.leaves.remove(name, (true, position)) && self.longest_leaf == name.len() {
                self.longest_leaf = self.leaves.0.keys().map(|s| s.len()).max().unwrap_or(0);
            }
        }
    }
}
