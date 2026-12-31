#![forbid(unsafe_code)]

//! Optional indexes for callers that resolve many members of one group or
//! supply their own descriptors. Index only the two explicit tables. The
//! scoped, inherited and checksum fallbacks always come from the catalog.

use super::{FieldType, Origin, OverlayEntry, OverlayHandleEntry, OverlayResolution};
use std::{
    hash::{Hash, Hasher},
    sync::OnceLock,
};
use vrf_data::overlay::{self, ENGINE_OBJECT_REFS};
use vrf_records::{FxHashMap, hash::FxHasher};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct GroupHashState(u64);

/// Cache this token together with the exact group spelling. A lookup also
/// verifies the original strings so a collision cannot authorize a field.
pub fn group_hash_state(group: &str) -> GroupHashState {
    let mut state = FxHasher::default();
    group.hash(&mut state);
    GroupHashState(state.finish())
}

impl GroupHashState {
    fn key(self, field: impl Hash) -> u64 {
        let mut h = FxHasher::default();
        h.write_u64(self.0);
        field.hash(&mut h);
        h.finish()
    }
}

// Store one ordinal per hash in the common case. Only repeated descriptors
// and hash collisions need a list, in the original declaration order.
#[derive(Clone, Debug, Default)]
struct Buckets {
    first: FxHashMap<u64, usize>,
    more: FxHashMap<u64, Vec<usize>>,
}

impl Buckets {
    fn insert(&mut self, key: u64, i: usize) {
        self.first
            .entry(key)
            .and_modify(|_| self.more.entry(key).or_default().push(i))
            .or_insert(i);
    }

    fn candidates(&self, key: u64) -> Option<impl Iterator<Item = usize> + '_> {
        let first = *self.first.get(&key)?;
        let extra = self.more.get(&key).map_or(&[][..], Vec::as_slice);
        Some(std::iter::once(first).chain(extra.iter().copied()))
    }
}

#[derive(Clone, Debug, Default)]
struct Index {
    names: Buckets,
    handles: Buckets,
}

/// A caller-defined table in precedence order. Repeated keys resolve to the
/// first matching row. No heap storage is needed before the first lookup.
#[derive(Clone, Debug)]
pub struct OverlayTable {
    entries: &'static [OverlayEntry],
    handles: &'static [OverlayHandleEntry],
    index: OnceLock<Index>,
}

pub static OVERLAY_TABLE: OverlayTable =
    OverlayTable::with_handles(overlay::ENTRIES, overlay::HANDLES);

impl OverlayTable {
    pub const fn new(entries: &'static [OverlayEntry]) -> Self {
        Self::with_handles(entries, &[])
    }

    pub const fn with_handles(
        entries: &'static [OverlayEntry],
        handles: &'static [OverlayHandleEntry],
    ) -> Self {
        Self {
            entries,
            handles,
            index: OnceLock::new(),
        }
    }

    pub const fn len(&self) -> usize {
        self.entries.len()
    }
    pub const fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    pub const fn entries(&self) -> &'static [OverlayEntry] {
        self.entries
    }

    fn index(&self) -> &Index {
        self.index.get_or_init(|| {
            let mut index = Index::default();
            let aliases = self
                .entries
                .iter()
                .filter(|e| e.field_name.starts_with('b'))
                .count();
            index.names.first.reserve(self.entries.len() + aliases);
            index.handles.first.reserve(self.handles.len());
            for (i, d) in self.entries.iter().enumerate() {
                let prefix = group_hash_state(d.group_path);
                index.names.insert(prefix.key(d.field_name), i);
                if let Some(short) = d.field_name.strip_prefix('b') {
                    index.names.insert(prefix.key(short), i);
                }
            }
            for (i, d) in self.handles.iter().enumerate() {
                index
                    .handles
                    .insert(group_hash_state(d.group_path).key(d.handle), i);
            }
            index
        })
    }

    // One probe covers exact and boolean-prefix spellings. A short name
    // can precede an exact hit, so retain only the first fallback and keep
    // checking both original strings even when the hashes agree.
    fn by_name(
        &self,
        group: &str,
        key: u64,
        name: &str,
        allow_prefix: bool,
    ) -> Option<(FieldType, Origin)> {
        let mut fallback = None;
        for i in self.index().names.candidates(key)? {
            let e = &self.entries[i];
            if e.group_path != group {
                continue;
            }
            if e.field_name == name {
                return Some((e.field_type, Origin::Name));
            }
            if allow_prefix && fallback.is_none() && e.field_name.strip_prefix('b') == Some(name) {
                fallback = Some((e.field_type, Origin::BooleanPrefix));
            }
        }
        fallback
    }

    fn by_handle(&self, group: &str, state: GroupHashState, handle: u32) -> Option<&'static str> {
        self.index()
            .handles
            .candidates(state.key(handle))?
            .find_map(|i| {
                let e = self.handles[i];
                (e.handle == handle && e.group_path == group).then_some(e.field_name)
            })
    }

    pub fn lookup(&self, group: &str, name: &str) -> Option<FieldType> {
        self.by_name(group, group_hash_state(group).key(name), name, false)
            .map(|v| v.0)
    }

    pub fn lookup_handle(&self, group: &str, h: u32) -> Option<&'static str> {
        self.by_handle(group, group_hash_state(group), h)
    }

    pub fn resolve(
        &self,
        group: &str,
        name: Option<&str>,
        handle: Option<u32>,
        crc: Option<u32>,
    ) -> OverlayResolution {
        self.resolve_hashed(group, group_hash_state(group), name, handle, crc)
    }

    pub fn resolve_hashed(
        &self,
        group: &str,
        state: GroupHashState,
        name: Option<&str>,
        handle: Option<u32>,
        crc: Option<u32>,
    ) -> OverlayResolution {
        let mut decision = OverlayResolution::default();
        decision.entry = self.direct(group, state, name, handle, &mut decision.handle_conflict);
        if decision.entry.is_some() {
            return decision;
        }
        let canonical = overlay::canonical_group(group);
        if canonical != group {
            decision.entry = self.direct(
                canonical,
                group_hash_state(canonical),
                name,
                handle,
                &mut decision.handle_conflict,
            );
            if decision.entry.is_some() {
                decision.aliased = true;
                return decision;
            }
        }
        if let Some(label) = name {
            decision.entry = crc
                .and_then(|c| overlay::lookup_scoped(group, label, c))
                .map(|ty| (ty, Origin::Scoped))
                .or_else(|| {
                    ENGINE_OBJECT_REFS
                        .contains(&label)
                        .then_some((FieldType::ObjectNetGuid, Origin::EngineReference))
                })
                .or_else(|| {
                    crc.and_then(overlay::lookup_checksum)
                        .map(|ty| (ty, Origin::Checksum))
                });
        }
        decision
    }

    fn direct(
        &self,
        group: &str,
        state: GroupHashState,
        name: Option<&str>,
        h: Option<u32>,
        conflict: &mut bool,
    ) -> Option<(FieldType, Origin)> {
        if let Some(name) = name {
            if let Some(entry) = self.by_name(group, state.key(name), name, true) {
                return Some(entry);
            }
        }
        let declared = self.by_handle(group, state, h?)?;
        if name.is_some_and(|s| {
            s != declared && (s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()))
        }) {
            *conflict = true;
            return None;
        }
        Some((
            self.by_name(group, state.key(declared), declared, false)?.0,
            Origin::Handle(declared),
        ))
    }
}

pub fn resolve_field_type_with_checksum_hashed(
    table: &OverlayTable,
    group: &str,
    state: GroupHashState,
    name: Option<&str>,
    handle: Option<u32>,
    crc: Option<u32>,
) -> Option<FieldType> {
    table
        .resolve_hashed(group, state, name, handle, crc)
        .field_type()
}
