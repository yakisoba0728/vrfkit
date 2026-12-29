#![forbid(unsafe_code)]

//! Optional indexes for callers that resolve many members of one group or
//! supply their own descriptors. Index only the two explicit tables. The
//! scoped, inherited and checksum fallbacks always come from the catalog.

use super::{FieldType, Origin, OverlayEntry, OverlayHandleEntry, OverlayResolution};
use smallvec::SmallVec;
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

type Buckets = FxHashMap<u64, SmallVec<[usize; 1]>>;

#[derive(Clone, Debug, Default)]
struct Index {
    exact: Buckets,
    stripped: Buckets,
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
            index.exact.reserve(self.entries.len());
            index.handles.reserve(self.handles.len());
            for (i, d) in self.entries.iter().enumerate() {
                let prefix = group_hash_state(d.group_path);
                index
                    .exact
                    .entry(prefix.key(d.field_name))
                    .or_default()
                    .push(i);
                if let Some(short) = d.field_name.strip_prefix('b') {
                    index.stripped.entry(prefix.key(short)).or_default().push(i);
                }
            }
            for (i, d) in self.handles.iter().enumerate() {
                index
                    .handles
                    .entry(group_hash_state(d.group_path).key(d.handle))
                    .or_default()
                    .push(i);
            }
            index
        })
    }

    fn by_name(&self, group: &str, key: u64, name: &str, stripped: bool) -> Option<FieldType> {
        let index = self.index();
        let fields = if stripped {
            &index.stripped
        } else {
            &index.exact
        };
        fields.get(&key)?.iter().find_map(|&i| {
            let e = self.entries[i];
            let label = if stripped {
                e.field_name.strip_prefix('b')?
            } else {
                e.field_name
            };
            (label == name && e.group_path == group).then_some(e.field_type)
        })
    }

    fn by_handle(&self, group: &str, state: GroupHashState, handle: u32) -> Option<&'static str> {
        self.index()
            .handles
            .get(&state.key(handle))?
            .iter()
            .find_map(|&i| {
                let e = self.handles[i];
                (e.handle == handle && e.group_path == group).then_some(e.field_name)
            })
    }

    pub fn lookup(&self, group: &str, name: &str) -> Option<FieldType> {
        self.by_name(group, group_hash_state(group).key(name), name, false)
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
        let canonical = overlay::canonical_group(group);
        let mut next = Some((group, state));
        while let Some((path, prefix)) = next.take() {
            decision.entry = self.direct(path, prefix, name, handle, &mut decision.handle_conflict);
            if decision.entry.is_some() {
                decision.aliased = path != group;
                return decision;
            }
            if path != canonical {
                next = Some((canonical, group_hash_state(canonical)));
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
            let key = state.key(name);
            for (stripped, origin) in [(false, Origin::Name), (true, Origin::BooleanPrefix)] {
                if let Some(ty) = self.by_name(group, key, name, stripped) {
                    return Some((ty, origin));
                }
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
            self.by_name(group, state.key(declared), declared, false)?,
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
