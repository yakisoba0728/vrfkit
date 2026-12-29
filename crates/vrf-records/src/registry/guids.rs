#![forbid(unsafe_code)]

//! Object paths are stored exactly as declared. An outer can be registered
//! later or replaced independently, so no flattened path is stored here.

use super::Registry;
use crate::policy::{Result, admit};
use crate::{FxHashSet, NetGuid, NetGuidEntry, NetGuidRecord};
use std::collections::hash_map::Entry;
use std::sync::Arc;

pub(super) struct Mapping {
    path: Arc<str>,
    outer: Option<NetGuid>,
}

impl Mapping {
    fn entry(&self, net_guid: u32) -> NetGuidEntry<'_> {
        NetGuidEntry {
            net_guid,
            path: &self.path,
            outer_net_guid: self.outer.map(|guid| guid.0),
        }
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
        let outer = outer.filter(|g| g.is_valid());
        let count = self.guids.len();
        let len = path.as_ref().len();
        let limit = self.limits.max_retained_string_bytes;
        match self.guids.entry(net_guid) {
            Entry::Vacant(place) => {
                admit(
                    "NetGUID entries",
                    count.checked_add(1),
                    self.limits.max_guids,
                )?;
                self.usage.strings = self.usage.reprice(0, Some(len), limit)?;
                self.usage.guid_bytes += len;
                place.insert(Mapping {
                    path: path.into(),
                    outer,
                });
                self.changes.inserts = self.changes.inserts.wrapping_add(1);
            }
            Entry::Occupied(mut place) => {
                let value = place.get_mut();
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
        Some(self.guids.get(&net_guid)?.entry(net_guid))
    }

    #[must_use]
    pub fn get_path_by_guid(&self, net_guid: u32) -> Option<&str> {
        Some(&self.guids.get(&net_guid)?.path)
    }

    #[must_use]
    pub fn get_path_arc_by_guid(&self, net_guid: u32) -> Option<Arc<str>> {
        Some(Arc::clone(&self.guids.get(&net_guid)?.path))
    }

    #[must_use]
    pub fn get_outer_guid(&self, net_guid: u32) -> Option<NetGuid> {
        self.guids.get(&net_guid)?.outer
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

    /// Iterate borrowed registrations in unspecified map order.
    pub fn iter_net_guids(&self) -> impl ExactSizeIterator<Item = NetGuidEntry<'_>> + Clone {
        self.guids.iter().map(|(&id, entry)| entry.entry(id))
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
