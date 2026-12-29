#![forbid(unsafe_code)]

//! Index literal paths and leaves by position in the group vector. Only
//! composed aliases need owned text. Hashes locate candidates, and each
//! lookup checks the complete case-sensitive key.

use crate::hash::FxHasher;
use crate::path::{GroupKeys, with_bytes, with_key};
use crate::{FxHashMap, NetFieldExportGroup};
use std::collections::BTreeSet;
use std::collections::hash_map::Entry;
use std::hash::Hasher;
use std::sync::OnceLock;

type Groups = [NetFieldExportGroup];

#[inline]
fn fingerprint(name: &[u8]) -> u64 {
    let mut state = FxHasher::default();
    state.write(name);
    state.write_usize(name.len());
    state.finish()
}

// Exact paths sort after aliases. Within each kind the latest *storage*
// position wins, even if an earlier position was replaced more recently.
// Leaves live in a separate table, where multiple matches mean ambiguity.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Claim {
    Alias(usize, Box<str>),
    Literal(usize),
    Leaf(usize, usize),
}

impl Claim {
    fn position(&self) -> usize {
        match self {
            Self::Alias(pos, _) | Self::Literal(pos) | Self::Leaf(pos, _) => *pos,
        }
    }

    #[inline(always)]
    fn matches(&self, groups: &Groups, key: &[u8]) -> bool {
        match self {
            Self::Literal(pos) => key == groups[*pos].path.as_bytes(),
            Self::Leaf(pos, start) => key == &groups[*pos].path.as_bytes()[*start..],
            Self::Alias(_, alias) => key == alias.as_bytes(),
        }
    }
}

enum Claims {
    One(Claim),
    Many(BTreeSet<Claim>),
}

impl Claims {
    fn insert(&mut self, claim: Claim) {
        // Move the first key into the set without cloning an owned alias.
        let previous = std::mem::replace(self, Self::Many(BTreeSet::new()));
        *self = match previous {
            Self::One(old) if old == claim => Self::One(old),
            Self::One(old) => Self::Many(BTreeSet::from([old, claim])),
            Self::Many(mut set) => {
                set.insert(claim);
                Self::Many(set)
            }
        };
    }

    // Return the highest-priority matching claim and whether it is unique.
    // A hash collision between distinct keys must never create a tie.
    #[inline(always)]
    fn select(&self, accepts: impl Fn(&Claim) -> bool) -> Option<(&Claim, bool)> {
        match self {
            Self::One(single) => accepts(single).then_some((single, true)),
            Self::Many(set) => {
                let mut matches = set.iter().rev().filter(|c| accepts(c));
                Some((matches.next()?, matches.next().is_none()))
            }
        }
    }

    // The leaf offsets are already known. Avoid scanning every retained
    // path again when the last claimant of a longest leaf is retired.
    fn longest_leaf(&self, groups: &Groups) -> usize {
        let len = |claim: &Claim| match claim {
            Claim::Leaf(pos, start) => groups[*pos].path.len() - start,
            _ => unreachable!("leaf index contains only leaves"),
        };
        match self {
            Self::One(claim) => len(claim),
            Self::Many(set) => set.iter().map(len).max().unwrap_or(0),
        }
    }
}

#[derive(Default)]
struct Keys(FxHashMap<u64, Claims>);

impl Keys {
    fn add(&mut self, key: &[u8], claim: Claim) {
        self.insert(fingerprint(key), claim);
    }

    fn insert(&mut self, hash: u64, claim: Claim) {
        match self.0.entry(hash) {
            Entry::Vacant(slot) => {
                slot.insert(Claims::One(claim));
            }
            Entry::Occupied(mut slot) => slot.get_mut().insert(claim),
        }
    }

    fn remove(&mut self, key: &[u8], claim: impl FnOnce() -> Claim) {
        let Entry::Occupied(mut entry) = self.0.entry(fingerprint(key)) else {
            unreachable!("retiring a registered key")
        };
        match entry.get_mut() {
            Claims::One(existing) => {
                debug_assert_eq!(*existing, claim());
                entry.remove();
            }
            Claims::Many(set) => {
                let removed = set.remove(&claim());
                debug_assert!(removed);
                if set.len() == 1 {
                    let last = set.pop_last().expect("one remaining claim");
                    entry.insert(Claims::One(last));
                }
            }
        }
    }

    #[inline(always)]
    fn lookup(&self, groups: &Groups, name: &[u8]) -> Option<(&Claim, bool)> {
        self.0
            .get(&fingerprint(name))?
            .select(|c| c.matches(groups, name))
    }
}

fn function_tail(path: &str) -> Option<&[u8]> {
    Some(path.rsplit_once(':')?.1.as_bytes())
}

#[derive(Default)]
pub(super) struct Indexes {
    paths: Keys,
    leaves: Keys,
    by_number: FxHashMap<u32, usize>,
    // Keep the lazy suffix table out of line. The registry stays small and
    // its own storage retains the same auto traits as the other indexes.
    functions: Box<OnceLock<Keys>>,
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
        self.functions.take();
        self.longest_leaf = 0;
    }

    pub(super) fn reserve(&mut self, count: usize) {
        self.by_number.reserve(count);
        self.paths.0.reserve(count);
        self.leaves.0.reserve(count);
    }

    #[inline]
    pub(super) fn path(&self, groups: &Groups, key: &str) -> Option<usize> {
        Some(self.paths.lookup(groups, key.as_bytes())?.0.position())
    }

    #[inline]
    pub(super) fn exact(&self, groups: &Groups, key: &str) -> Option<usize> {
        match self.paths.lookup(groups, key.as_bytes())?.0 {
            Claim::Literal(pos) => Some(*pos),
            _ => None,
        }
    }

    pub(super) fn collides(
        &self,
        groups: &Groups,
        number: u32,
        path: &str,
        keys: GroupKeys,
    ) -> bool {
        self.by_number.contains_key(&number)
            || self.path(groups, path).is_some()
            || keys.aliases().any(|alias| {
                with_bytes(alias.parts(path), |key| {
                    self.paths.lookup(groups, key).is_some()
                })
            })
    }

    #[inline]
    pub(super) fn number(&self, index: u32) -> Option<usize> {
        self.by_number.get(&index).copied()
    }

    #[inline]
    pub(super) fn leaf(&self, groups: &Groups, name: &[u8]) -> Option<Option<usize>> {
        let (claim, unique) = self.leaves.lookup(groups, name)?;
        Some(unique.then(|| claim.position()))
    }

    /// Build only when an inherited lookup is needed. Index the last
    /// segment once per group, then verify the full suffix because a
    /// function name itself may contain colons.
    pub(super) fn inherited(&self, groups: &Groups, name: &str) -> Option<usize> {
        let functions = self.functions.get_or_init(|| {
            let mut keys = Keys::default();
            for (pos, group) in groups.iter().enumerate() {
                if let Some(tail) = function_tail(&group.path) {
                    keys.add(tail, Claim::Literal(pos));
                }
            }
            keys
        });
        let tail = function_tail(name).unwrap_or(name.as_bytes());
        let candidates = functions.0.get(&fingerprint(tail))?;
        let (claim, unique) = candidates.select(|c| {
            groups[c.position()]
                .path
                .strip_suffix(name)
                .is_some_and(|prefix| prefix.ends_with(':'))
        })?;
        unique.then(|| claim.position())
    }

    pub(super) fn insert(&mut self, position: usize, group: &NetFieldExportGroup, keys: GroupKeys) {
        self.by_number.insert(group.path_name_index, position);
        self.paths
            .add(group.path.as_bytes(), Claim::Literal(position));
        for alias in keys.aliases() {
            let key = alias.parts(&group.path).concat().into_boxed_str();
            self.paths
                .insert(fingerprint(key.as_bytes()), Claim::Alias(position, key));
        }
        if let Some(name) = keys.leaf(&group.path) {
            self.longest_leaf = self.longest_leaf.max(name.len());
            self.leaves.add(
                name.as_bytes(),
                Claim::Leaf(position, group.path.len() - name.len()),
            );
        }
        if let Some(functions) = self.functions.get_mut() {
            if let Some(tail) = function_tail(&group.path) {
                functions.add(tail, Claim::Literal(position));
            }
        }
    }

    pub(super) fn renumber(&mut self, position: usize, from: u32, to: u32) {
        if from != to {
            self.by_number.remove(&from);
            self.by_number.insert(to, position);
        }
    }

    pub(super) fn retire(&mut self, position: usize, groups: &Groups) {
        let group = &groups[position];
        self.by_number.remove(&group.path_name_index);
        let keys = GroupKeys::new(&group.path);
        self.paths
            .remove(group.path.as_bytes(), || Claim::Literal(position));
        for alias in keys.aliases() {
            with_key(alias.parts(&group.path), |key| {
                self.paths
                    .remove(key.as_bytes(), || Claim::Alias(position, key.into()))
            });
        }
        if let Some(name) = keys.leaf(&group.path) {
            self.leaves.remove(name.as_bytes(), || {
                Claim::Leaf(position, group.path.len() - name.len())
            });
            if self.longest_leaf == name.len() && self.leaf(groups, name.as_bytes()).is_none() {
                self.longest_leaf = self
                    .leaves
                    .0
                    .values()
                    .map(|claims| claims.longest_leaf(groups))
                    .max()
                    .unwrap_or(0);
            }
        }
        if let Some(functions) = self.functions.get_mut() {
            if let Some(tail) = function_tail(&group.path) {
                functions.remove(tail, || Claim::Literal(position));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinct_keys_in_one_bucket_are_checked_before_precedence_and_ambiguity() {
        let groups = ["Name", "Other", "Default__Name"]
            .map(|path| NetFieldExportGroup::new(path.into(), 1, 0));
        let mut keys = Keys::default();
        let hash = fingerprint(b"Name");
        // Force a collision independently of the hash implementation.
        keys.insert(hash, Claim::Literal(1));
        assert_eq!(keys.lookup(&groups, b"Name"), None);
        keys.insert(hash, Claim::Alias(2, "Name".into()));
        let lookup = |keys: &Keys| {
            keys.lookup(&groups, b"Name")
                .map(|(claim, only)| (claim.position(), only))
        };
        assert_eq!(lookup(&keys), Some((2, true)));
        keys.insert(hash, Claim::Literal(0));
        assert_eq!(lookup(&keys), Some((0, false)));
        keys.remove(b"Name", || Claim::Literal(0));
        assert_eq!(lookup(&keys), Some((2, true)));
        keys.remove(b"Name", || Claim::Alias(2, "Name".into()));
        assert_eq!(lookup(&keys), None);
    }
}
