#![forbid(unsafe_code)]

//! Object paths are stored exactly as declared. An outer can be registered
//! later or replaced independently, so no flattened path is stored here.

use super::Registry;
use crate::policy::{Result, admit};
use crate::{FxHashMap, FxHashSet, NetGuid, NetGuidEntry, NetGuidRecord};
use std::sync::Arc;

// Store one row per GUID. Outer zero is the wire representation of no link.
struct Mapping {
    id: u32,
    path: Arc<str>,
    outer: NetGuid,
}

impl Mapping {
    fn entry(&self) -> NetGuidEntry<'_> {
        NetGuidEntry {
            net_guid: self.id,
            path: &self.path,
            outer_net_guid: self.outer.is_valid().then_some(self.outer.0),
        }
    }
}

/// Keep rows together for iteration and teardown. A 16-bit ID selects a
/// page and an offset within that page. Only touched pages are allocated.
/// Larger IDs use a sparse index so the page directory stays bounded.
#[derive(Default)]
pub(super) struct Guids {
    entries: Vec<Mapping>,
    sparse: FxHashMap<u32, u32>,
    pages: Vec<Option<Box<[u32; 256]>>>,
}

impl Guids {
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(super) fn reserve(&mut self, extra: usize) {
        self.entries.reserve_exact(extra);
    }

    pub(super) fn clear(&mut self) {
        self.entries.clear();
        self.sparse.clear();
        self.pages.clear();
    }

    #[inline]
    fn position(&self, id: u32) -> Option<usize> {
        if let Ok(low) = u16::try_from(id) {
            let page = self.pages.get((low >> 8) as usize)?.as_ref()?;
            Some(page[(low & 255) as usize] as usize)
        } else {
            Some(*self.sparse.get(&id)? as usize)
        }
    }

    #[inline]
    fn get(&self, id: u32) -> Option<&Mapping> {
        self.entries.get(self.position(id)?)
    }

    #[inline]
    fn get_mut(&mut self, id: u32) -> Option<&mut Mapping> {
        let pos = self.position(id)?;
        self.entries.get_mut(pos)
    }

    // A vacant u32 key implies fewer than 2^32 rows. The unassigned slot
    // marker is beyond the last row until all possible keys are present.
    fn push(&mut self, value: Mapping) {
        let id = value.id;
        let index = u32::try_from(self.entries.len()).expect("vacant GUID");
        if let Ok(low) = u16::try_from(id) {
            let page_index = (low >> 8) as usize;
            if self.pages.len() <= page_index {
                self.pages.resize_with(page_index + 1, || None);
            }
            let page = self.pages[page_index].get_or_insert_with(|| Box::new([u32::MAX; 256]));
            page[(low & 255) as usize] = index;
        } else {
            self.sparse.insert(id, index);
        }
        self.entries.push(value);
    }
}

impl Registry {
    /// Register a path and its immediate outer. Outer zero clears the link.
    /// An unchanged path keeps the same allocation, even on an outer change.
    pub fn set_net_guid_path(
        &mut self,
        net_guid: u32,
        path: impl AsRef<str>,
        outer: Option<NetGuid>,
    ) -> Result<()> {
        self.register_guid(net_guid, path.as_ref(), outer)
    }

    /// A checkpoint can move a shared literal directly into the map.
    pub(crate) fn register_guid(
        &mut self,
        net_guid: u32,
        path: impl AsRef<str> + Into<Arc<str>>,
        outer: Option<NetGuid>,
    ) -> Result<()> {
        let outer = outer.unwrap_or_default();
        let count = self.guids.len();
        let len = path.as_ref().len();
        let limit = self.limits.max_retained_string_bytes;
        match self.guids.get_mut(net_guid) {
            None => {
                admit(
                    "NetGUID entries",
                    count.checked_add(1),
                    self.limits.max_guids,
                )?;
                self.usage.strings = self.usage.reprice(0, Some(len), limit)?;
                self.usage.guid_bytes += len;
                self.guids.push(Mapping {
                    id: net_guid,
                    path: path.into(),
                    outer,
                });
                self.changes.inserts = self.changes.inserts.wrapping_add(1);
            }
            Some(value) => {
                // Repeated snapshot indices can refer to the very same
                // long literal. No need to rescan those bytes.
                let previous = value.path.as_ref();
                let next = path.as_ref();
                if !std::ptr::eq(previous, next) && previous != next {
                    let old_len = value.path.len();
                    self.usage.strings = self.usage.reprice(old_len, Some(len), limit)?;
                    self.usage.guid_bytes = self.usage.guid_bytes - old_len + len;
                    value.path = path.into();
                } else if value.outer == outer {
                    return Ok(());
                }
                value.outer = outer;
                self.changes.revisions = self.changes.revisions.wrapping_add(1);
            }
        }
        Ok(())
    }

    #[must_use]
    pub fn guid_entry(&self, net_guid: u32) -> Option<NetGuidEntry<'_>> {
        Some(self.guids.get(net_guid)?.entry())
    }

    #[must_use]
    pub fn get_path_by_guid(&self, net_guid: u32) -> Option<&str> {
        Some(&self.guids.get(net_guid)?.path)
    }

    #[must_use]
    pub fn get_path_arc_by_guid(&self, net_guid: u32) -> Option<Arc<str>> {
        Some(Arc::clone(&self.guids.get(net_guid)?.path))
    }

    #[must_use]
    pub fn get_outer_guid(&self, net_guid: u32) -> Option<NetGuid> {
        let outer = self.guids.get(net_guid)?.outer;
        outer.is_valid().then_some(outer)
    }

    #[must_use]
    pub fn get_outer_path(&self, net_guid: u32) -> Option<&str> {
        self.get_path_by_guid(self.get_outer_guid(net_guid)?.0)
    }

    #[must_use]
    pub fn get_outer_path_arc(&self, net_guid: u32) -> Option<Arc<str>> {
        self.get_path_arc_by_guid(self.get_outer_guid(net_guid)?.0)
    }

    /// Follow the object and then its ancestors. Stop before a repeated or
    /// missing GUID. Short chains use only stack storage. Separate wire
    /// exports may form chains longer than the inline recursion limit.
    pub fn guid_chain(&self, net_guid: u32) -> impl Iterator<Item = NetGuidEntry<'_>> {
        let mut short = [0_u32; 16];
        let mut long = FxHashSet::default();
        let mut seen = 0;
        std::iter::successors(self.guid_entry(net_guid), |entry| {
            self.guid_entry(entry.outer_net_guid?)
        })
        .take_while(move |entry| {
            if short[..seen].contains(&entry.net_guid) {
                return false;
            }
            if let Some(slot) = short.get_mut(seen) {
                *slot = entry.net_guid;
                seen += 1;
                true
            } else {
                long.insert(entry.net_guid)
            }
        })
    }

    /// Iterate borrowed registrations in unspecified order.
    pub fn iter_net_guids(&self) -> impl ExactSizeIterator<Item = NetGuidEntry<'_>> + Clone {
        self.guids.entries.iter().map(Mapping::entry)
    }

    #[must_use]
    pub fn net_guid_entries(&self) -> Vec<NetGuidEntry<'_>> {
        self.iter_net_guids().collect()
    }

    /// Detach a stream's final mappings in ascending numeric GUID order.
    #[must_use]
    pub fn net_guid_rows(&self) -> Vec<NetGuidRecord> {
        let mut rows: Vec<_> = self.iter_net_guids().map(NetGuidRecord::from).collect();
        rows.sort_unstable_by_key(|row| row.net_guid);
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SchemaError, SchemaLimits};

    #[test]
    fn a_full_text_account_rejects_overflow_without_publishing_a_new_path() {
        let limits = SchemaLimits::default().with_max_retained_string_bytes(usize::MAX);
        let mut registry = Registry::with_limits(limits);
        // Simulate many mappings sharing a literal, each charged separately.
        registry.usage.strings = usize::MAX - 2;
        registry.usage.guid_bytes = registry.usage.strings;
        registry.set_net_guid_path(3, "ab", None).unwrap();
        let stamp = registry.generation();
        for (key, path) in [(3, "abc"), (7, "c")] {
            assert_eq!(
                registry.set_net_guid_path(key, path, Some(NetGuid(5))),
                Err(SchemaError::ResourceLimit {
                    resource: "retained schema string bytes",
                    requested: usize::MAX,
                    limit: usize::MAX,
                })
            );
            assert_eq!(registry.generation(), stamp);
            assert_eq!(registry.packet_schema().guid(3), Some(("ab", None)));
            assert!(registry.guid_entry(7).is_none());
            assert_eq!(registry.retained_string_bytes(), usize::MAX);
        }
        registry.release_guid_lookup_tables();
        assert_eq!(registry.retained_string_bytes(), 0);
    }
}
