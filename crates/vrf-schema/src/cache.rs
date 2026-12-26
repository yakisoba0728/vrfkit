//! The replay-wide schema accumulator: export groups by path, index and leaf,
//! and the NetGUID -> path and -> outer maps. State accumulates for the whole
//! replay. The bare-name resolvers over the leaf index live in `resolve`; this
//! module is the storage and the direct lookups.

use std::collections::{BTreeSet, hash_map::Entry};
use std::sync::Arc;

use crate::error::{Result, SchemaError, check_limit};
use crate::export::{NetFieldExport, NetFieldExportGroup};
use crate::guid::{NetGuidEntry, NetworkGuid};
use crate::hash::FxHashMap;
use crate::path::for_each_replay_path_key;

/// The path used for the gameplay-tag name table group.
const GAMEPLAY_TAG_GROUP_PATH: &str = "NetworkGameplayTagNodeIndex";

/// Resource policy for one replay-wide schema cache, not wire-format limits.
///
/// The defaults bound amplification by empty, sparsely declared groups. The
/// slot limit covers declared slots, including holes; it is not a cap on total
/// process memory, strings, map storage or spare vector capacity. See
/// docs/SCHEMA_LIMITS.md for the measured scope and configuration example.
/// Build one from [`Self::default`] and the `with_` methods; a new limit is
/// added without breaking that path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct SchemaLimits {
    /// Maximum simultaneously registered export groups.
    pub max_groups: usize,
    /// Maximum declared field slots across all registered groups.
    pub max_field_slots: usize,
    /// Maximum declarations that retire a group's path keys, either
    /// through a new spelling or an index reused for a new path.
    /// The limit keeps its original name and counting semantics.
    pub max_lookup_rebuilds: usize,
    /// Maximum live NetGUID mappings, including empty paths.
    pub max_guids: usize,
    /// Maximum UTF-8 bytes charged for group paths, aliases, leaves, field
    /// names and NetGUID paths, including repeated strings.
    pub max_retained_string_bytes: usize,
}

impl Default for SchemaLimits {
    fn default() -> Self {
        Self {
            max_groups: 4_096,
            max_field_slots: 1_048_576,
            max_lookup_rebuilds: 256,
            max_guids: 1_000_000,
            max_retained_string_bytes: 128 * 1024 * 1024,
        }
    }
}

impl SchemaLimits {
    /// Limit simultaneous GUID entries even when every path is empty.
    #[must_use]
    pub const fn with_max_guids(mut self, max_guids: usize) -> Self {
        self.max_guids = max_guids;
        self
    }

    /// Bound the logical text retained by this cache.
    #[must_use]
    pub const fn with_max_retained_string_bytes(mut self, bytes: usize) -> Self {
        self.max_retained_string_bytes = bytes;
        self
    }

    /// These limits with at most `max_groups` registered export groups.
    #[must_use]
    pub const fn with_max_groups(mut self, max_groups: usize) -> Self {
        self.max_groups = max_groups;
        self
    }

    /// These limits with at most `max_field_slots` declared field slots.
    #[must_use]
    pub const fn with_max_field_slots(mut self, max_field_slots: usize) -> Self {
        self.max_field_slots = max_field_slots;
        self
    }

    /// These limits with at most `max_lookup_rebuilds` key retirements.
    #[must_use]
    pub const fn with_max_lookup_rebuilds(mut self, max_lookup_rebuilds: usize) -> Self {
        self.max_lookup_rebuilds = max_lookup_rebuilds;
        self
    }
}

/// A registered NetGUID: its path and its outer GUID, if any.
struct GuidEntry {
    /// Shared, so a consumer that keeps the path (a checkpoint block row) takes
    /// a reference count rather than a copy.
    path: Arc<str>,
    outer: Option<NetworkGuid>,
}

// Include the group's own path and every key it could own. Charging a
// shared key to each claimant keeps the budget valid across index rebuilds.
fn group_path_bytes(path: &str) -> Option<usize> {
    let leaf = group_leaf(path).map_or(0, str::len);
    let mut bytes = path.len().checked_add(leaf);
    for_each_replay_path_key(path, |key| {
        bytes = bytes.and_then(|n| n.checked_add(key.len()));
    });
    bytes
}

// Missing bytes signal overflow, even with the largest configurable limit.
// Return just the account being updated, after checking the combined charge.
fn checked_strings(bytes: Option<usize>, other: usize, limit: usize) -> Result<usize> {
    let total = bytes.and_then(|n| n.checked_add(other));
    Ok(check_limit("retained schema string bytes", total, limit)? - other)
}

fn group_leaf(path: &str) -> Option<&str> {
    let (_, leaf) = path.rsplit_once('.')?;
    (!leaf.is_empty()).then_some(leaf)
}

/// Keep direct lookup values for every key and the claimants only for
/// contested keys. The extra copy of a shared key is covered by the
/// second claimant's path charge. An ordinary key has no side allocation.
#[derive(Default)]
struct KeyIndex {
    owners: FxHashMap<String, usize>,
    contested: FxHashMap<String, BTreeSet<usize>>,
}

impl KeyIndex {
    fn clear(&mut self) {
        self.owners.clear();
        self.contested.clear();
    }

    fn claim(&mut self, key: &str, idx: usize, choose: impl FnOnce(usize) -> usize) {
        match self.owners.entry(key.to_owned()) {
            Entry::Vacant(slot) => {
                slot.insert(idx);
            }
            Entry::Occupied(mut slot) => {
                let old = *slot.get();
                if old != idx {
                    self.contested
                        .entry(slot.key().clone())
                        .or_insert_with(|| BTreeSet::from([old]))
                        .insert(idx);
                    slot.insert(choose(old));
                }
            }
        }
    }

    fn retire(&mut self, key: &str, idx: usize) {
        let Some(claims) = self.contested.get_mut(key) else {
            self.owners.remove(key);
            return;
        };
        claims.remove(&idx);
        let owner = self.owners.get_mut(key).expect("contested key is indexed");
        // If the winner goes, every remaining path is an alias and the
        // last in storage order wins. A leaf stays ambiguous until only
        // one claimant remains. A surviving exact path keeps precedence.
        if *owner == idx || claims.len() == 1 {
            *owner = *claims.last().expect("at least one claimant survives");
        }
        if claims.len() == 1 {
            self.contested.remove(key);
        }
    }
}

struct GroupAdmission {
    group_bytes: usize,
    existing_by_path: Option<usize>,
    existing_by_index: Option<usize>,
    field_slots: usize,
    /// A spelling change or index replacement, charged under the existing budget.
    retires_keys: bool,
}

/// Replay-wide schema accumulator: hashed lookups, and fields indexed by
/// handle within a group ([`NetFieldExportGroup::get_field`]).
#[derive(Default)]
pub struct NetGuidCache {
    /// path (String, ordinal) -> group index into `groups`.
    by_path: KeyIndex,
    /// path_name_index (u32) -> group index into `groups`.
    by_index: FxHashMap<u32, usize>,
    /// Leaf (the text after a path's last `.`) -> group index, or
    /// [`Self::AMBIGUOUS_LEAF`] when two or more groups claim it.
    by_leaf: KeyIndex,
    /// Byte length of the longest key, including ambiguous leaves.
    pub(crate) max_leaf_len: usize,
    /// Central storage for all groups.
    groups: Vec<NetFieldExportGroup>,
    limits: SchemaLimits,
    /// Sum of declared slots across `groups`, including holes.
    field_slots: usize,
    /// Key retirements spent against [`SchemaLimits::max_lookup_rebuilds`].
    lookup_rebuilds: usize,
    /// NetGUID value -> object path and outer NetGUID (containment hierarchy),
    /// in one table so a GUID costs one slot and one hash.
    guids: FxHashMap<u32, GuidEntry>,
    group_bytes: usize,
    guid_bytes: usize,
    /// Bumped whenever the set of group paths may change. See
    /// [`Self::schema_generation`].
    schema_generation: u64,
    /// Individual slot writes, separate from group lookups and their indexes.
    field_generation: u64,
    /// Bumped when a NetGUID gains its first path. See
    /// [`Self::guid_insert_generation`].
    guid_insert_generation: u64,
    /// Bumped when an existing NetGUID's path or outer changes, or the maps
    /// are dropped. See [`Self::guid_mutate_generation`].
    guid_mutate_generation: u64,
    /// See [`Self::dropped_field_exports`].
    dropped_field_exports: u64,
    /// See [`Self::replaced_export_groups`].
    replaced_export_groups: u64,
    /// See [`Self::renamed_field_exports`].
    renamed_field_exports: u64,
}

impl NetGuidCache {
    #[cfg(feature = "checkpoint")]
    pub(crate) fn reserve_checkpoint_guids(&mut self, capacity: usize) {
        self.guids.reserve(capacity.min(self.limits.max_guids));
    }

    #[cfg(feature = "checkpoint")]
    pub(crate) fn reserve_checkpoint_groups(&mut self, capacity: usize) {
        let n = capacity.min(self.limits.max_groups);
        self.groups.reserve_exact(n);
        self.by_index.reserve(n);
        self.by_path.owners.reserve(n);
        self.by_leaf.owners.reserve(n);
    }

    /// `by_leaf` sentinel: two or more groups share the leaf.
    pub(crate) const AMBIGUOUS_LEAF: usize = usize::MAX;

    /// Create an empty cache.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Create a cache with explicit resource limits. Raising these limits for
    /// trusted inputs also raises the maximum allocation a declaration allows.
    ///
    /// ```
    /// use vrf_schema::{NetGuidCache, SchemaLimits};
    /// let mut cache = NetGuidCache::with_limits(
    ///     SchemaLimits::default()
    ///         .with_max_groups(8)
    ///         .with_max_field_slots(128),
    /// );
    /// cache.declare_export_group("Example".into(), 1, 16)?;
    /// assert_eq!(cache.field_slot_count(), 16);
    /// # Ok::<(), vrf_schema::SchemaError>(())
    /// ```
    #[must_use]
    pub fn with_limits(limits: SchemaLimits) -> Self {
        Self {
            limits,
            ..Self::default()
        }
    }

    /// Resource limits used for subsequent group declarations and additions.
    #[must_use]
    pub fn limits(&self) -> SchemaLimits {
        self.limits
    }

    /// Logical byte charge including aliases and GUID paths. Releasing the
    /// group indexes keeps their charge reserved so they can be rebuilt.
    #[must_use]
    pub fn retained_string_bytes(&self) -> usize {
        self.group_bytes + self.guid_bytes
    }

    /// Declared slots across all registered groups, including unpopulated ones.
    #[must_use]
    pub fn field_slot_count(&self) -> usize {
        self.field_slots
    }

    /// The leaf index, for the resolvers in [`crate::resolve`].
    pub(crate) fn leaf_index(&self) -> &FxHashMap<String, usize> {
        &self.by_leaf.owners
    }

    /// Changes on group registration, replacement, movement or growth.
    /// Repeating an unchanged declaration does not invalidate lookups.
    /// Also changes on
    /// [`Self::clear`], [`Self::release_group_lookup_tables`] and
    /// [`Self::release_lookup_tables`]. It does not track individual field writes, so a
    /// memo of field contents must not key on it.
    #[must_use]
    pub fn schema_generation(&self) -> u64 {
        self.schema_generation
    }

    /// Cache key for a group lookup and its field names and checksums.
    /// Includes group registration, slot updates, index release and resets.
    /// Repeating an identical field has no effect.
    #[must_use]
    pub fn declaration_generation(&self) -> (u64, u64) {
        (self.schema_generation, self.field_generation)
    }

    /// Register a new export group, or merge it into the one its path already
    /// names, returning that group's index. An index reused for a path not yet
    /// known replaces that group, counted in
    /// [`Self::replaced_export_groups`]. A path and index naming two
    /// different groups fail without mutating the cache. Resource limits
    /// are checked before mutation, but `group` is already allocated: wire
    /// readers should use [`Self::declare_export_group`] instead.
    pub fn add_export_group(&mut self, group: NetFieldExportGroup) -> Result<usize> {
        if let Some(idx) =
            self.unchanged_group(&group.path, group.path_name_index, group.fields.len())
        {
            let prior = &self.groups[idx];
            if group
                .fields
                .iter()
                .zip(&prior.fields)
                .all(|(new, old)| new.is_none() || new == old)
            {
                return Ok(idx);
            }
        }
        let admission = self.admit_group(
            &group.path,
            group.path_name_index,
            group.fields.len(),
            &group.fields,
        )?;
        Ok(self.register_group(group, admission))
    }

    /// Declare a group after checking its identity and aggregate resource use,
    /// before allocating any field slots. Re-declarations merge the same way
    /// as [`Self::add_export_group`]. A refusal leaves the cache unchanged.
    pub fn declare_export_group(
        &mut self,
        path: String,
        path_name_index: u32,
        declared_slots: u32,
    ) -> Result<usize> {
        if let Some(idx) = self.unchanged_group(&path, path_name_index, declared_slots as usize) {
            return Ok(idx);
        }
        let admission = self.admit_group(&path, path_name_index, declared_slots as usize, &[])?;
        if let Some(idx) = admission.existing_by_path {
            if !admission.retires_keys {
                // A declaration contains no populated fields to merge. Keep
                // the existing slots and grow only when the declaration does.
                let fields = &mut self.groups[idx].fields;
                if declared_slots as usize > fields.len() {
                    fields.resize(declared_slots as usize, None);
                }
                self.move_to_index(idx, path_name_index);
                self.field_slots = admission.field_slots;
                self.schema_generation = self.schema_generation.wrapping_add(1);
                return Ok(idx);
            }
        }
        let group = NetFieldExportGroup::new(path, path_name_index, declared_slots);
        Ok(self.register_group(group, admission))
    }

    // Released indexes always miss, so even an identical declaration restores
    // all lookups through admission and advances the generation.
    fn unchanged_group(&self, path: &str, index: u32, slots: usize) -> Option<usize> {
        let &idx = self.by_index.get(&index)?;
        let current = &self.groups[idx];
        (current.path == path && slots <= current.fields.len()).then_some(idx)
    }

    fn admit_group(
        &mut self,
        path: &str,
        path_name_index: u32,
        slots: usize,
        fields: &[Option<NetFieldExport>],
    ) -> Result<GroupAdmission> {
        // Every registered group contributes an index. Only an explicit
        // release can leave groups behind with no index at all.
        let released = self.by_index.is_empty() && !self.groups.is_empty();
        if released {
            self.rebuild_group_indexes();
        }
        let admission = self.check_admission(path, path_name_index, slots, fields);
        if released && admission.is_err() {
            // A refusal must leave lookup results and the generation intact.
            self.drop_group_indexes();
        }
        admission
    }

    fn check_admission(
        &self,
        path: &str,
        path_name_index: u32,
        slots: usize,
        fields: &[Option<NetFieldExport>],
    ) -> Result<GroupAdmission> {
        let existing_by_path = self.by_path.owners.get(path).copied();
        let existing_by_index = self.by_index.get(&path_name_index).copied();

        if let (Some(path_idx), Some(index_idx)) = (existing_by_path, existing_by_index) {
            if path_idx != index_idx {
                return Err(SchemaError::CrossedExportGroupIdentity {
                    path: path.to_owned(),
                    path_name_index,
                    path_group: self.groups[path_idx].path.clone(),
                    index_group: self.groups[index_idx].path.clone(),
                });
            }
        }

        let existing = existing_by_path.or(existing_by_index);
        check_limit(
            "export groups",
            self.groups
                .len()
                .checked_add(usize::from(existing.is_none())),
            self.limits.max_groups,
        )?;
        let old_slots = existing.map_or(0, |idx| self.groups[idx].fields.len());
        let kept_slots = if existing_by_path.is_some() {
            old_slots.max(slots)
        } else {
            slots
        };
        let field_slots = check_limit(
            "field slots",
            (self.field_slots - old_slots).checked_add(kept_slots),
            self.limits.max_field_slots,
        )?;
        // Even a caller raising the aggregate limit cannot grow a single
        // vector beyond the largest byte range addressable by Vec.
        check_limit(
            "slots in one export group",
            Some(kept_slots),
            isize::MAX as usize / size_of::<Option<NetFieldExport>>(),
        )?;
        let retires_keys = match existing_by_path {
            Some(idx) => self.groups[idx].path != path,
            None => existing_by_index.is_some(),
        };
        if retires_keys {
            check_limit(
                "group lookup rebuilds",
                self.lookup_rebuilds.checked_add(1),
                self.limits.max_lookup_rebuilds,
            )?;
        }
        let group_bytes = self.merged_bytes(path, fields, existing_by_path, existing_by_index)?;
        Ok(GroupAdmission {
            group_bytes,
            existing_by_path,
            existing_by_index,
            field_slots,
            retires_keys,
        })
    }

    // Refund every displaced name before applying the new charge. Growing
    // one slot can be offset by a later shrink in the same declaration.
    fn merged_bytes(
        &self,
        path: &str,
        fields: &[Option<NetFieldExport>],
        by_path: Option<usize>,
        by_index: Option<usize>,
    ) -> Result<usize> {
        let mut kept = self.group_bytes;
        if let Some(idx) = by_path.or(by_index) {
            let old = &self.groups[idx];
            kept -= group_path_bytes(&old.path).expect("admitted path charge fits");
            if by_path.is_none() {
                for field in old.populated_fields() {
                    kept -= field.name.len();
                }
            }
        }
        let mut added = group_path_bytes(path);
        for (slot, field) in fields.iter().enumerate() {
            let Some(field) = field else { continue };
            if let Some(Some(old)) = by_path.and_then(|i| self.groups[i].fields.get(slot)) {
                kept -= old.name.len();
            }
            added = added.and_then(|n| n.checked_add(field.name.len()));
        }
        checked_strings(
            added.and_then(|n| kept.checked_add(n)),
            self.guid_bytes,
            self.limits.max_retained_string_bytes,
        )
    }

    fn register_group(&mut self, group: NetFieldExportGroup, admission: GroupAdmission) -> usize {
        let GroupAdmission {
            group_bytes,
            existing_by_path,
            existing_by_index,
            field_slots,
            retires_keys,
        } = admission;
        if let Some(idx) = existing_by_path
            .or(existing_by_index)
            .filter(|_| retires_keys)
        {
            self.retire_keys(idx);
            self.lookup_rebuilds += 1;
        }
        let idx = if let Some(idx) = existing_by_path {
            // The same class re-declaring or extending its group: its handle
            // slots stay valid and are kept.
            self.groups[idx].merge_slots(group.fields);
            self.groups[idx].path = group.path;
            self.move_to_index(idx, group.path_name_index);
            idx
        } else if let Some(idx) = existing_by_index {
            // The index was reused for a path never seen: replace the group,
            // because merging would let the old class's slots name handles the
            // new class never declared.
            self.groups[idx] = group;
            self.replaced_export_groups += 1;
            idx
        } else {
            let idx = self.groups.len();
            self.groups.push(group);
            idx
        };
        if retires_keys || existing_by_path.is_none() {
            self.index_group(idx);
        }
        self.group_bytes = group_bytes;
        self.field_slots = field_slots;
        self.schema_generation = self.schema_generation.wrapping_add(1);
        idx
    }

    /// Give group `idx` its new `path_name_index`. No two groups share one, so
    /// this leaves what a rebuild would.
    fn move_to_index(&mut self, idx: usize, path_name_index: u32) {
        let old = std::mem::replace(&mut self.groups[idx].path_name_index, path_name_index);
        if old != path_name_index {
            self.by_index.remove(&old);
            self.by_index.insert(path_name_index, idx);
        }
    }

    // Keep unrelated lookup entries in place. The group's index is
    // unchanged on replacement or handled separately by move_to_index.
    fn retire_keys(&mut self, idx: usize) {
        let path = &self.groups[idx].path;
        for_each_replay_path_key(path, |key| self.by_path.retire(key, idx));
        if let Some(leaf) = group_leaf(path) {
            self.by_leaf.retire(leaf, idx);
            if self.max_leaf_len == leaf.len() && !self.by_leaf.owners.contains_key(leaf) {
                self.max_leaf_len = self
                    .by_leaf
                    .owners
                    .keys()
                    .map(String::len)
                    .max()
                    .unwrap_or(0);
            }
        }
    }
    /// Restore explicitly released lookups from retained groups.
    fn rebuild_group_indexes(&mut self) {
        self.by_path.clear();
        self.by_index.clear();
        self.by_leaf.clear();
        self.max_leaf_len = 0;
        for idx in 0..self.groups.len() {
            self.index_group(idx);
        }
    }

    /// Register group `idx` in the lookups: every spelling of its path, its
    /// `path_name_index`, and its leaf. A group's own path always wins its key;
    /// between aliases the group later in `groups` does. A second claimant
    /// turns a leaf ambiguous.
    ///
    /// For a group just pushed this leaves what a full rebuild would, since the
    /// maps already equal a rebuild of the older groups; the cache tests hold
    /// every arm to that (docs/PERFORMANCE_NOTES.md#registering-a-new-export-group).
    fn index_group(&mut self, idx: usize) {
        let group = &self.groups[idx];
        for_each_replay_path_key(&group.path, |key| {
            self.by_path.claim(key, idx, |old| {
                if group.path == key || (self.groups[old].path != key && idx > old) {
                    idx
                } else {
                    old
                }
            });
        });
        self.by_index.insert(group.path_name_index, idx);
        if let Some(leaf) = group_leaf(&group.path) {
            self.by_leaf.claim(leaf, idx, |_| Self::AMBIGUOUS_LEAF);
            self.max_leaf_len = self.max_leaf_len.max(leaf.len());
        }
    }

    /// Look up a group by its `path_name_index`.
    #[must_use]
    pub fn get_group_by_index(&self, path_name_index: u32) -> Option<&NetFieldExportGroup> {
        self.by_index
            .get(&path_name_index)
            .map(|&i| &self.groups[i])
    }

    /// The position of the group at `path_name_index`, for
    /// [`Self::set_field_on_group_at`].
    pub(crate) fn group_position_by_index(&self, path_name_index: u32) -> Option<usize> {
        self.by_index.get(&path_name_index).copied()
    }

    /// Look up a group by its full path (ordinal, case-sensitive): the hottest
    /// lookup, 2,989,695 probes over the reference replay's export.
    #[must_use]
    pub fn get_group_by_path(&self, path: &str) -> Option<&NetFieldExportGroup> {
        self.by_path.owners.get(path).map(|&i| &self.groups[i])
    }

    /// [`Self::get_group_by_path`]'s group as its position in [`Self::groups`].
    /// Valid while [`Self::schema_generation`] holds: only a registration or
    /// [`Self::clear`] moves a path to another position, and both bump it.
    #[must_use]
    pub fn group_index_by_path(&self, path: &str) -> Option<usize> {
        self.by_path.owners.get(path).copied()
    }

    /// Changes whenever a NetGUID -> path or -> outer mapping does: the sum of
    /// [`Self::guid_insert_generation`] and [`Self::guid_mutate_generation`]. A
    /// memo that cannot tell the two apart stamps with it, as with
    /// [`Self::schema_generation`].
    #[must_use]
    pub fn guid_generation(&self) -> u64 {
        self.guid_insert_generation
            .wrapping_add(self.guid_mutate_generation)
    }

    /// Changes whenever a NetGUID that had no path gains one (and its outer, if
    /// any). Such a write only turns a lookup of that NetGUID from a miss into a
    /// hit: every lookup that already found a value, and every lookup of another
    /// NetGUID, answers as before. A memo over those lookups therefore has to
    /// forget only the answers that depended on a miss.
    #[must_use]
    pub fn guid_insert_generation(&self) -> u64 {
        self.guid_insert_generation
    }

    /// Changes whenever a NetGUID that already had a path has its path or outer
    /// replaced, and on [`Self::clear`], [`Self::release_guid_lookup_tables`]
    /// and [`Self::release_lookup_tables`]: a lookup that found a value may
    /// now answer differently, so a memo over the maps forgets everything.
    #[must_use]
    pub fn guid_mutate_generation(&self) -> u64 {
        self.guid_mutate_generation
    }

    /// Register a NetGUID -> path mapping; an invalid outer removes the old
    /// one. A write that changes nothing neither allocates nor bumps a
    /// generation: frame ExportData re-declares GUIDs every frame, which would
    /// collapse a memo's hit rate. A new NetGUID bumps
    /// [`Self::guid_insert_generation`], a changed one
    /// [`Self::guid_mutate_generation`].
    pub fn set_net_guid_path(
        &mut self,
        net_guid: u32,
        path: impl AsRef<str>,
        outer: Option<NetworkGuid>,
    ) -> Result<()> {
        self.register_guid(net_guid, path.as_ref(), outer)
    }

    // Compare before converting. Unchanged borrowed paths need no allocation,
    // and an already shared path moves into the cache on a real write.
    pub(crate) fn register_guid(
        &mut self,
        net_guid: u32,
        path: impl AsRef<str> + Into<Arc<str>>,
        outer: Option<NetworkGuid>,
    ) -> Result<()> {
        let outer = outer.filter(|g| g.is_valid());
        let count = self.guids.len();
        let limit = self.limits.max_retained_string_bytes;
        let charge = |kept: usize| {
            checked_strings(
                kept.checked_add(path.as_ref().len()),
                self.group_bytes,
                limit,
            )
        };
        match self.guids.entry(net_guid) {
            Entry::Occupied(mut entry) => {
                let existing = entry.get_mut();
                if existing.path.as_ref() == path.as_ref() && existing.outer == outer {
                    return Ok(());
                }
                self.guid_bytes = charge(self.guid_bytes - existing.path.len())?;
                existing.path = path.into();
                existing.outer = outer;
                self.guid_mutate_generation = self.guid_mutate_generation.wrapping_add(1);
            }
            Entry::Vacant(entry) => {
                check_limit(
                    "NetGUID entries",
                    count.checked_add(1),
                    self.limits.max_guids,
                )?;
                self.guid_bytes = charge(self.guid_bytes)?;
                entry.insert(GuidEntry {
                    path: path.into(),
                    outer,
                });
                self.guid_insert_generation = self.guid_insert_generation.wrapping_add(1);
            }
        }
        Ok(())
    }

    /// Resolve a NetGUID to its object path.
    #[must_use]
    pub fn get_path_by_guid(&self, net_guid: u32) -> Option<&str> {
        self.guids.get(&net_guid).map(|entry| &*entry.path)
    }

    /// [`Self::get_path_by_guid`] as the cache's own shared allocation: a
    /// reference-count bump, no copy of the text.
    #[must_use]
    pub fn get_path_arc_by_guid(&self, net_guid: u32) -> Option<Arc<str>> {
        self.guids
            .get(&net_guid)
            .map(|entry| Arc::clone(&entry.path))
    }

    /// Get the outer (containing) NetGUID for a given NetGUID.
    #[must_use]
    pub fn get_outer_guid(&self, net_guid: u32) -> Option<NetworkGuid> {
        self.guids.get(&net_guid).and_then(|entry| entry.outer)
    }

    /// Every registered NetGUID with its path and outer GUID, in unspecified
    /// (hash) order; sort if determinism matters.
    #[must_use]
    pub fn net_guid_entries(&self) -> Vec<NetGuidEntry<'_>> {
        self.guids
            .iter()
            .map(|(&net_guid, entry)| NetGuidEntry {
                net_guid,
                path: &entry.path,
                outer_net_guid: entry.outer.map(|o| o.0),
            })
            .collect()
    }

    /// Walk the outer chain to resolve the outer object's path.
    #[must_use]
    pub fn get_outer_path(&self, net_guid: u32) -> Option<&str> {
        let outer = self.get_outer_guid(net_guid)?;
        self.get_path_by_guid(outer.0)
    }

    /// [`Self::get_outer_path`] as the cache's own shared allocation.
    #[must_use]
    pub fn get_outer_path_arc(&self, net_guid: u32) -> Option<Arc<str>> {
        let outer = self.get_outer_guid(net_guid)?;
        self.get_path_arc_by_guid(outer.0)
    }

    /// A gameplay-tag name by network index: the `NetworkGameplayTagNodeIndex`
    /// group's field handles are tag indices and its names the tags.
    #[must_use]
    pub fn get_gameplay_tag_name(&self, tag_index: u32) -> Option<&str> {
        let group = self.get_group_by_path(GAMEPLAY_TAG_GROUP_PATH)?;
        group.get_field(tag_index).map(|f| f.name.as_str())
    }

    /// Set a field on the group at `path_name_index`. `Ok(false)`, counted in
    /// [`Self::dropped_field_exports`], when the group or the handle is absent.
    pub fn set_field_on_group(
        &mut self,
        path_name_index: u32,
        field: NetFieldExport,
    ) -> Result<bool> {
        let group = self.group_position_by_index(path_name_index);
        self.set_field_on_group_at(group, field)
    }

    /// [`Self::set_field_on_group`] for a group already resolved to its
    /// position in [`Self::groups`] (the index [`Self::declare_export_group`]
    /// returns), skipping the per-field `path_name_index` lookup. `None` is an
    /// absent group, counted the same way.
    pub(crate) fn set_field_on_group_at(
        &mut self,
        group: Option<usize>,
        field: NetFieldExport,
    ) -> Result<bool> {
        let Some(slot) = group.and_then(|i| self.groups[i].fields.get_mut(field.handle as usize))
        else {
            self.dropped_field_exports += 1;
            return Ok(false);
        };
        let old = slot.as_ref();
        if old == Some(&field) {
            return Ok(true);
        }
        let kept = self.group_bytes - old.map_or(0, |f| f.name.len());
        self.group_bytes = checked_strings(
            kept.checked_add(field.name.len()),
            self.guid_bytes,
            self.limits.max_retained_string_bytes,
        )?;
        self.field_generation = self.field_generation.wrapping_add(1);
        self.renamed_field_exports += u64::from(old.is_some_and(|old| old.name != field.name));
        *slot = Some(field);
        Ok(true)
    }

    /// Net-field exports [`Self::set_field_on_group`] could not place (an
    /// unknown index, or a handle past the declared slots); the manifest
    /// reports this.
    #[must_use]
    pub fn dropped_field_exports(&self) -> u64 {
        self.dropped_field_exports
    }

    /// Groups whose `path_name_index` a new path took over, replacing them
    /// with no rows moved: later rows carry the new class's names.
    #[must_use]
    pub fn replaced_export_groups(&self) -> u64 {
        self.replaced_export_groups
    }

    /// Drop the path-to-group lookup indexes while keeping the declared
    /// groups, GUID map and counters. Bumps [`Self::schema_generation`], since
    /// every group-path lookup now misses. The next successful group
    /// registration restores the indexes for all retained groups.
    pub fn release_group_lookup_tables(&mut self) {
        self.drop_group_indexes();
        self.schema_generation = self.schema_generation.wrapping_add(1);
    }

    fn drop_group_indexes(&mut self) {
        self.by_path = KeyIndex::default();
        self.by_index = FxHashMap::default();
        self.by_leaf = KeyIndex::default();
        self.max_leaf_len = 0;
    }

    /// Drop the NetGUID-to-path table while keeping groups and counters. Bumps
    /// [`Self::guid_mutate_generation`], since every GUID lookup now misses.
    pub fn release_guid_lookup_tables(&mut self) {
        self.guids = FxHashMap::default();
        self.guid_bytes = 0;
        self.guid_mutate_generation = self.guid_mutate_generation.wrapping_add(1);
    }

    /// Release every lookup index once the schema is only read for the
    /// manifest: keeps [`Self::groups`] and the declaration counters, drops
    /// every path-to-group and NetGUID-to-path table.
    pub fn release_lookup_tables(&mut self) {
        self.release_group_lookup_tables();
        self.release_guid_lookup_tables();
    }

    /// Field exports that overwrote a populated handle with another name,
    /// counted by [`Self::set_field_on_group`] and the wire readers, not by
    /// [`Self::add_export_group`]'s merge.
    #[must_use]
    pub fn renamed_field_exports(&self) -> u64 {
        self.renamed_field_exports
    }

    /// Remove all groups and GUID mappings (not the three tallies) and bump
    /// both generations. For tests or replay-boundary resets.
    pub fn clear(&mut self) {
        self.schema_generation = self.schema_generation.wrapping_add(1);
        self.guid_mutate_generation = self.guid_mutate_generation.wrapping_add(1);
        self.by_path.clear();
        self.by_index.clear();
        self.by_leaf.clear();
        self.max_leaf_len = 0;
        self.groups.clear();
        self.field_slots = 0;
        self.lookup_rebuilds = 0;
        self.guids.clear();
        self.guid_bytes = 0;
        self.group_bytes = 0;
    }

    /// Number of registered groups.
    #[must_use]
    pub fn group_count(&self) -> usize {
        self.groups.len()
    }

    /// All registered groups, in insertion order, so stable across runs
    /// regardless of hashing.
    #[must_use]
    pub fn groups(&self) -> &[NetFieldExportGroup] {
        &self.groups
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::NetFieldExport;

    fn field(handle: u32, name: &str) -> NetFieldExport {
        NetFieldExport {
            handle,
            compatible_checksum: 0,
            name: name.into(),
        }
    }

    /// The (insert, mutate) NetGUID generations.
    fn gens(cache: &NetGuidCache) -> (u64, u64) {
        (
            cache.guid_insert_generation(),
            cache.guid_mutate_generation(),
        )
    }

    #[cfg(target_pointer_width = "32")]
    #[test]
    fn one_group_cannot_exceed_the_host_vector_limit() {
        let limits = SchemaLimits::default().with_max_field_slots(usize::MAX);
        let mut cache = NetGuidCache::with_limits(limits);
        cache.declare_export_group("A".into(), 1, 2).unwrap();
        let generation = cache.schema_generation();
        for (path, index) in [("B", 2), ("A", 1)] {
            assert_eq!(
                cache.declare_export_group(path.into(), index, u32::MAX - 2),
                Err(SchemaError::ResourceLimit {
                    resource: "slots in one export group",
                    requested: usize::MAX - 2,
                    limit: isize::MAX as usize / size_of::<Option<NetFieldExport>>(),
                })
            );
            assert_eq!(cache.group_count(), 1);
            assert_eq!(cache.field_slot_count(), 2);
            assert_eq!(cache.schema_generation(), generation);
        }
    }

    #[test]
    fn logical_byte_overflow_cannot_look_like_an_exact_fit() {
        let limits = SchemaLimits::default().with_max_retained_string_bytes(usize::MAX);
        let mut cache = NetGuidCache::with_limits(limits);
        // Indexed paths can share an allocation and still pay for every use.
        #[cfg(target_pointer_width = "32")]
        {
            let path: Arc<str> = "a".repeat(1 << 20).into();
            for guid in 1..4096 {
                cache.register_guid(guid, path.clone(), None).unwrap();
            }
            cache
                .set_net_guid_path(4096, &path[..path.len() - 2], None)
                .unwrap();
        }
        // Model the same logical charge without allocating exabytes.
        #[cfg(target_pointer_width = "64")]
        {
            cache.guid_bytes = usize::MAX - 1;
        }
        cache.set_net_guid_path(4097, "x", None).unwrap();
        let before = gens(&cache);
        let error = SchemaError::ResourceLimit {
            resource: "retained schema string bytes",
            requested: usize::MAX,
            limit: usize::MAX,
        };
        for (guid, path) in [(4098, "z"), (4097, "yx")] {
            assert_eq!(
                cache.set_net_guid_path(guid, path, None),
                Err(error.clone())
            );
            assert_eq!(cache.retained_string_bytes(), usize::MAX);
            assert_eq!(cache.get_path_by_guid(4097), Some("x"));
            assert_eq!(cache.get_path_by_guid(4098), None);
            assert_eq!(gens(&cache), before);
        }
        cache.set_net_guid_path(4097, "", None).unwrap();
        assert_eq!(cache.retained_string_bytes(), usize::MAX - 1);
        cache.set_net_guid_path(4098, "z", None).unwrap();
    }

    #[test]
    fn field_charges_apply_every_refund_before_checking_the_total() {
        let limits = SchemaLimits::default().with_max_retained_string_bytes(usize::MAX);
        let mut cache = NetGuidCache::with_limits(limits);
        cache.declare_export_group("A".into(), 1, 3).unwrap();
        cache.set_field_on_group(1, field(1, "abc")).unwrap();
        // Model a full charge. The new slot grows before the later slot shrinks.
        cache.group_bytes = usize::MAX;
        let mut group = NetFieldExportGroup::new("A".into(), 1, 3);
        group.set_field(field(0, "a"));
        group.set_field(field(1, "bc"));
        cache.add_export_group(group).unwrap();
        assert_eq!(cache.retained_string_bytes(), usize::MAX);

        let generation = cache.field_generation;
        assert!(matches!(
            cache.set_field_on_group(1, field(2, "x")),
            Err(SchemaError::ResourceLimit { .. })
        ));
        assert_eq!(cache.field_generation, generation);
        assert!(cache.groups()[0].fields[2].is_none());
        assert_eq!(cache.retained_string_bytes(), usize::MAX);
    }

    #[test]
    fn property_exports_never_shadow_the_class_net_cache_group() {
        const CLASS: &str = "/Script/ShooterGame.DamageableComponent";
        const RPC: &str = "/Script/ShooterGame.DamageableComponent_ClassNetCache";

        for properties_first in [false, true] {
            let mut cache = NetGuidCache::new();
            let mut properties = NetFieldExportGroup::new(CLASS.into(), 1, 4);
            properties.set_field(field(0, "Property"));
            let mut functions = NetFieldExportGroup::new(RPC.into(), 2, 9);
            functions.set_field(field(0, "MulticastNotifyDamage_Base"));

            if properties_first {
                cache.add_export_group(properties).unwrap();
                cache.add_export_group(functions).unwrap();
            } else {
                cache.add_export_group(functions).unwrap();
                cache.add_export_group(properties).unwrap();
            }

            // A late property re-declaration must not replace the function
            // handle capacity or field names, regardless of insertion order.
            cache
                .add_export_group(NetFieldExportGroup::new(CLASS.into(), 1, 4))
                .unwrap();
            let property_group = cache.get_group_by_path(CLASS).unwrap();
            let rpc_group = cache.get_group_by_path(RPC).unwrap();
            assert_eq!(property_group.path_name_index, 1);
            assert_eq!(property_group.len(), 4);
            assert_eq!(property_group.get_field(0).unwrap().name, "Property");
            assert_eq!(rpc_group.path_name_index, 2);
            assert_eq!(rpc_group.len(), 9);
            assert_eq!(
                rpc_group.get_field(0).unwrap().name,
                "MulticastNotifyDamage_Base"
            );
            assert_eq!(cache.get_group_by_index(2).unwrap().path, RPC);
            assert_eq!(cache.group_count(), 2);
        }
    }

    /// `CORE`'s alias is `BASE`, not the reverse outside `/Game/Characters/`.
    const BASE: &str = "/Game/X/A.A_C";
    const CORE: &str = "/Game/X/_Core/A.A_C";

    /// An alias must not displace a group from its own path, or a lookup gets
    /// another class's handle capacity and names. The other order merges.
    #[test]
    fn an_alias_never_displaces_a_group_from_its_own_path() {
        for [first, second] in [[BASE, CORE], [CORE, BASE]] {
            let mut cache = NetGuidCache::new();
            cache.declare_export_group(first.into(), 1, 2).unwrap();
            cache.declare_export_group(second.into(), 2, 3).unwrap();
            let base = cache.get_group_by_path(BASE).unwrap();
            assert_eq!(base.path, BASE, "{first} then {second}");
            let kept = if first == BASE { (2, 2) } else { (1, 3) };
            assert_eq!(
                (cache.group_count(), base.len()),
                kept,
                "{first} then {second}"
            );
        }
    }

    /// The path and its index still name one group after the `_Core` sibling.
    #[test]
    fn redeclaring_a_path_after_its_core_sibling_is_not_a_crossed_identity() {
        let mut cache = NetGuidCache::new();
        cache.declare_export_group(BASE.into(), 1, 2).unwrap();
        cache.declare_export_group(CORE.into(), 2, 3).unwrap();
        assert_eq!(cache.declare_export_group(BASE.into(), 1, 2), Ok(0));
    }

    /// A `path_name_index` reused for another path must not hand the new class
    /// the old class's handle table.
    #[test]
    fn same_index_with_new_path_does_not_inherit_old_fields() {
        let mut cache = NetGuidCache::new();
        cache
            .add_export_group(NetFieldExportGroup::new("/Script/G.Old".into(), 7, 2))
            .unwrap();
        cache
            .set_field_on_group(7, field(0, "OldFieldZero"))
            .unwrap();

        // A re-declaration of the same path merges: not a replacement.
        cache
            .add_export_group(NetFieldExportGroup::new("/Script/G.Old".into(), 7, 2))
            .unwrap();
        assert_eq!(cache.replaced_export_groups(), 0);
        cache
            .add_export_group(NetFieldExportGroup::new("/Script/G.New".into(), 7, 2))
            .unwrap();
        assert_eq!(cache.replaced_export_groups(), 1);

        let group = cache.get_group_by_index(7).unwrap();
        assert_eq!(group.path, "/Script/G.New");
        assert!(
            group.get_field(0).is_none(),
            "handle 0 must not carry the old class's field after the index was reused: {:?}",
            group.get_field(0)
        );
    }

    /// A handle re-exported under another name is counted; the same name
    /// again, or a first export at a new handle, is not.
    #[test]
    fn a_renamed_field_export_is_counted() {
        let mut cache = NetGuidCache::new();
        cache
            .add_export_group(NetFieldExportGroup::new("/Script/G.A".into(), 7, 2))
            .unwrap();
        for (handle, name, renamed) in [(0, "A", 0), (0, "A", 0), (1, "B", 0), (0, "C", 1)] {
            assert!(cache.set_field_on_group(7, field(handle, name)).unwrap());
            assert_eq!(cache.renamed_field_exports(), renamed, "{handle} {name}");
        }
        let group = cache.get_group_by_index(7).unwrap();
        assert_eq!(group.get_field(0).unwrap().name, "C");
    }

    /// An unknown `path_name_index` refuses the field and counts the drop.
    /// `read_net_field_exports` checks the group first, so only a direct call
    /// reaches this branch.
    #[test]
    fn set_field_on_unregistered_group_returns_false_and_counts_the_drop() {
        let mut cache = NetGuidCache::new();
        cache
            .add_export_group(NetFieldExportGroup::new("/Script/G.A".into(), 7, 1))
            .unwrap();
        assert_eq!(cache.dropped_field_exports(), 0);

        let placed = cache.set_field_on_group(8, field(0, "Orphan")).unwrap();

        assert!(!placed);
        assert_eq!(cache.dropped_field_exports(), 1);
        // The group registered at another index must not have received it.
        let group = cache.get_group_by_index(7).unwrap();
        assert_eq!(group.populated_fields().count(), 0);
        assert_eq!(cache.group_count(), 1);
    }

    /// A redundant `set_net_guid_path` (same path, same outer) must not bump
    /// `guid_generation`; see the method.
    #[test]
    fn a_redundant_set_net_guid_path_call_does_not_bump_guid_generation() {
        let mut cache = NetGuidCache::new();
        cache
            .set_net_guid_path(17, "/Game/Test.Test_C", None)
            .unwrap();
        let after_first = cache.guid_generation();

        cache
            .set_net_guid_path(17, "/Game/Test.Test_C", None)
            .unwrap();
        assert_eq!(cache.guid_generation(), after_first, "no change, no bump");

        cache
            .set_net_guid_path(17, "/Game/Test.Other_C", None)
            .unwrap();
        assert_ne!(
            cache.guid_generation(),
            after_first,
            "a real change must still bump"
        );
    }

    /// A new NetGUID moves only the insert generation, a changed one only the
    /// mutate generation, and `clear` the mutate one: the split a memo over the
    /// GUID maps relies on to keep answers that found a value.
    #[test]
    fn guid_generations_separate_inserts_from_changes() {
        let mut cache = NetGuidCache::new();
        let start = gens(&cache);

        cache.set_net_guid_path(5, "/Game/A", None).unwrap();
        cache
            .set_net_guid_path(6, "/Game/B", Some(NetworkGuid(5)))
            .unwrap();
        assert_eq!(gens(&cache), (start.0 + 2, start.1), "two inserts");
        assert_eq!(cache.guid_generation(), start.0 + start.1 + 2);

        cache
            .set_net_guid_path(6, "/Game/B", Some(NetworkGuid(5)))
            .unwrap();
        assert_eq!(
            gens(&cache),
            (start.0 + 2, start.1),
            "unchanged is no write"
        );

        cache
            .set_net_guid_path(6, "/Game/B2", Some(NetworkGuid(5)))
            .unwrap();
        cache.set_net_guid_path(6, "/Game/B2", None).unwrap();
        cache
            .set_net_guid_path(5, "/Game/A", Some(NetworkGuid(6)))
            .unwrap();
        assert_eq!(
            gens(&cache),
            (start.0 + 2, start.1 + 3),
            "path and outer changes"
        );
        assert_eq!(cache.guid_generation(), start.0 + start.1 + 5);

        cache.clear();
        assert_eq!(gens(&cache), (start.0 + 2, start.1 + 4), "clear mutates");
        cache.set_net_guid_path(5, "/Game/A", None).unwrap();
        assert_eq!(
            gens(&cache),
            (start.0 + 3, start.1 + 4),
            "a GUID after clear is new"
        );
    }

    /// An already shared path follows the same insert/mutate rules as a
    /// borrowed one.
    #[test]
    fn shared_guid_paths_follow_the_same_generation_rules() {
        let mut cache = NetGuidCache::new();
        let start = gens(&cache);
        let shared: Arc<str> = Arc::from("/Game/Test.Test_C");
        cache.register_guid(17, Arc::clone(&shared), None).unwrap();
        assert_eq!(gens(&cache), (start.0 + 1, start.1));
        cache.register_guid(17, Arc::clone(&shared), None).unwrap();
        assert_eq!(
            gens(&cache),
            (start.0 + 1, start.1),
            "unchanged is no write"
        );
        let independent: Arc<str> = Arc::from("/Game/Test.Test_C");
        cache
            .register_guid(17, independent, Some(NetworkGuid(0)))
            .unwrap();
        assert_eq!(cache.get_outer_guid(17), None);
        assert!(Arc::ptr_eq(&cache.guids[&17].path, &shared));
        cache
            .set_net_guid_path(17, "/Game/Test.Test_C", None)
            .unwrap();
        assert!(Arc::ptr_eq(&cache.guids[&17].path, &shared));
        cache
            .register_guid(17, Arc::from("/Game/Test.Other_C"), Some(NetworkGuid(1)))
            .unwrap();
        assert_eq!(gens(&cache), (start.0 + 1, start.1 + 1));
        assert_eq!(cache.get_path_by_guid(17), Some("/Game/Test.Other_C"));
        assert_eq!(cache.get_outer_guid(17), Some(NetworkGuid(1)));
    }

    #[test]
    fn cache_outer_guid_chain() {
        let mut cache = NetGuidCache::new();
        let outer = NetworkGuid(11);
        cache
            .set_net_guid_path(17, "Default__Test_C", Some(outer))
            .unwrap();
        cache
            .set_net_guid_path(11, "/Game/Test.Test_C", None)
            .unwrap();

        assert_eq!(cache.get_outer_guid(17).unwrap(), outer);
        assert_eq!(cache.get_outer_path(17).unwrap(), "/Game/Test.Test_C");
    }

    #[test]
    fn cache_net_guid_entries_yields_guid_path_and_outer() {
        let mut cache = NetGuidCache::new();
        cache
            .set_net_guid_path(11, "/Game/Test.Test_C", None)
            .unwrap();
        cache
            .set_net_guid_path(17, "FiringState", Some(NetworkGuid(11)))
            .unwrap();

        let mut entries = cache.net_guid_entries();
        entries.sort_by_key(|e| e.net_guid);

        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].net_guid, 11);
        assert_eq!(entries[0].path.as_ref(), "/Game/Test.Test_C");
        assert_eq!(entries[0].outer_net_guid, None);
        assert_eq!(entries[1].net_guid, 17);
        assert_eq!(entries[1].path.as_ref(), "FiringState");
        assert_eq!(entries[1].outer_net_guid, Some(11));
    }

    #[test]
    fn releasing_lookup_tables_bumps_the_matching_generations() {
        let mut cache = NetGuidCache::new();
        cache
            .declare_export_group("/Game/Test.Test_C".into(), 1, 4)
            .unwrap();
        cache
            .set_net_guid_path(17, "/Game/Test.Test_C", None)
            .unwrap();
        let schema = cache.schema_generation();
        let mutate = cache.guid_mutate_generation();

        cache.release_group_lookup_tables();
        assert!(cache.get_group_by_path("/Game/Test.Test_C").is_none());
        assert_eq!(cache.get_path_by_guid(17), Some("/Game/Test.Test_C"));
        assert_ne!(cache.schema_generation(), schema);
        assert_eq!(cache.guid_mutate_generation(), mutate);

        cache.release_guid_lookup_tables();
        assert!(cache.get_path_by_guid(17).is_none());
        assert_eq!(cache.group_count(), 1);
        assert_ne!(cache.guid_mutate_generation(), mutate);
    }

    #[test]
    fn cache_clear_removes_all() {
        let mut cache = NetGuidCache::new();
        cache
            .add_export_group(NetFieldExportGroup::new("/Game/Test.Test_C".into(), 7, 2))
            .unwrap();
        cache
            .set_net_guid_path(17, "/Game/Test.Test_C", None)
            .unwrap();

        cache.clear();

        assert!(cache.get_group_by_path("/Game/Test.Test_C").is_none());
        assert!(cache.get_group_by_index(7).is_none());
        assert!(cache.get_path_by_guid(17).is_none());
        assert_eq!(cache.group_count(), 0);
    }

    #[test]
    fn cache_gameplay_tag_lookup() {
        let mut cache = NetGuidCache::new();
        let mut group = NetFieldExportGroup::new("NetworkGameplayTagNodeIndex".into(), 99, 5);
        group.set_field(field(2, "Ability.Active"));
        cache.add_export_group(group).unwrap();

        assert_eq!(cache.get_gameplay_tag_name(2).unwrap(), "Ability.Active");
        assert!(cache.get_gameplay_tag_name(4).is_none()); // unpopulated slot
        assert!(cache.get_gameplay_tag_name(99).is_none()); // out of range
    }

    use std::collections::BTreeMap;

    /// `by_path`, `by_index` and `by_leaf`, sorted so a mismatch prints as a
    /// readable diff.
    type Lookups = (
        BTreeMap<String, usize>,
        BTreeMap<u32, usize>,
        BTreeMap<String, usize>,
    );

    fn lookups(cache: &NetGuidCache) -> Lookups {
        (
            cache
                .by_path
                .owners
                .iter()
                .map(|(k, &v)| (k.clone(), v))
                .collect(),
            cache.by_index.iter().map(|(&k, &v)| (k, v)).collect(),
            cache
                .by_leaf
                .owners
                .iter()
                .map(|(k, &v)| (k.clone(), v))
                .collect(),
        )
    }

    /// `(path, path_name_index, declared slots)` for every group, in storage
    /// order.
    fn identities(cache: &NetGuidCache) -> Vec<(String, u32, usize)> {
        cache
            .groups
            .iter()
            .map(|g| (g.path.clone(), g.path_name_index, g.fields.len()))
            .collect()
    }

    fn spellings(path: &str) -> Vec<String> {
        let mut out = Vec::new();
        for_each_replay_path_key(path, |key| out.push(key.to_owned()));
        out
    }

    /// The leaf `index_group` files a path under, restated: the text after
    /// the last `.`, when there is a dot and that text is not empty.
    fn leaf_of(path: &str) -> Option<&str> {
        let dot = path.rfind('.')?;
        Some(&path[dot + 1..]).filter(|leaf| !leaf.is_empty())
    }

    /// `add_export_group`'s contract without an index: each lookup is a scan
    /// that answers from the definition. A spelling belongs to the group whose
    /// path it is, else to the last group that has it, an index to the last
    /// group that has it, a leaf to its group only when exactly one group
    /// ends in it (else `AMBIGUOUS_LEAF`). Nothing depends on the order the
    /// cache wrote its maps, so agreeing means they hold what a rebuild would.
    #[derive(Default)]
    struct Model {
        groups: Vec<(String, u32, usize)>,
    }

    impl Model {
        fn owner_of_spelling(&self, key: &str) -> Option<usize> {
            let own = self.groups.iter().position(|(path, _, _)| path == key);
            own.or_else(|| {
                self.groups
                    .iter()
                    .rposition(|(path, _, _)| spellings(path).iter().any(|s| s == key))
            })
        }

        fn owner_of_index(&self, index: u32) -> Option<usize> {
            self.groups.iter().rposition(|&(_, i, _)| i == index)
        }

        fn lookups(&self) -> Lookups {
            let mut by_path = BTreeMap::new();
            let mut by_index = BTreeMap::new();
            let mut by_leaf = BTreeMap::new();
            for (path, index, _) in &self.groups {
                for key in spellings(path) {
                    let owner = self.owner_of_spelling(&key);
                    by_path.insert(key, owner.expect("a group has its own spellings"));
                }
                let owner = self.owner_of_index(*index);
                by_index.insert(*index, owner.expect("a group has its own index"));
                if let Some(leaf) = leaf_of(path) {
                    let claimants: Vec<usize> = (0..self.groups.len())
                        .filter(|&i| leaf_of(&self.groups[i].0) == Some(leaf))
                        .collect();
                    let entry = match claimants[..] {
                        [only] => only,
                        _ => NetGuidCache::AMBIGUOUS_LEAF,
                    };
                    by_leaf.insert(leaf.to_owned(), entry);
                }
            }
            (by_path, by_index, by_leaf)
        }
    }

    /// Which arm of `add_export_group` a call takes, decided by the model.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    enum Arm {
        /// Neither the path nor the index is known: a new group.
        Fresh,
        /// The same path at the same index: a pure re-declaration.
        Redeclared,
        /// The same path at a new index.
        NewIndex,
        /// Matched through another spelling: the canonical path changes.
        NewSpelling,
        /// The index is reused for an unknown path: the group is replaced.
        Replaced,
        /// The path and the index name different groups: rejected.
        Crossed,
    }

    /// What one call did, for the coverage tallies.
    struct Step {
        arm: Arm,
        /// A new group that registers an alias spelling as well as its path.
        fresh_alias: bool,
        /// A new group whose alias is an older group's path, which keeps it.
        yielded_to_path: bool,
        /// A new group whose alias was only an older group's alias, which it
        /// takes.
        took_older_alias: bool,
        leaves_turned_ambiguous: usize,
        leaves_disambiguated: usize,
    }

    /// Apply one registration to the cache and the model, and hold the
    /// cache to the model on all a caller can observe: the index or exact
    /// error, the groups, generation bumps on changes, and lookups equal
    /// to the model's and to a rebuild of the cache's own groups. An error
    /// must leave the groups and lookups untouched.
    fn apply(
        cache: &mut NetGuidCache,
        model: &mut Model,
        path: &str,
        index: u32,
        slots: u32,
        what: &str,
        declare: bool,
    ) -> Step {
        let by_spelling = model.owner_of_spelling(path);
        let by_index = model.owner_of_index(index);
        let arm = match (by_spelling, by_index) {
            (Some(a), Some(b)) if a != b => Arm::Crossed,
            (Some(a), _) if model.groups[a].0 != path => Arm::NewSpelling,
            (Some(a), _) if model.groups[a].1 != index => Arm::NewIndex,
            (Some(_), _) => Arm::Redeclared,
            (None, Some(_)) => Arm::Replaced,
            (None, None) => Arm::Fresh,
        };
        let before = model.lookups();
        let lookups_before = lookups(cache);
        let groups_before = identities(cache);
        let generation = cache.schema_generation();

        let incoming = (path.to_owned(), index, slots as usize);
        let expected: Result<usize> = match (arm, by_spelling, by_index) {
            (Arm::Crossed, Some(a), Some(b)) => Err(SchemaError::CrossedExportGroupIdentity {
                path: path.to_owned(),
                path_name_index: index,
                path_group: model.groups[a].0.clone(),
                index_group: model.groups[b].0.clone(),
            }),
            (Arm::Fresh, _, _) => {
                model.groups.push(incoming);
                Ok(model.groups.len() - 1)
            }
            (Arm::Replaced, _, Some(idx)) => {
                model.groups[idx] = incoming;
                Ok(idx)
            }
            (_, Some(idx), _) => {
                let kept = model.groups[idx].2.max(incoming.2);
                model.groups[idx] = (incoming.0, index, kept);
                Ok(idx)
            }
            _ => unreachable!("{what}: every arm names the group it acts on"),
        };

        let result = if declare {
            cache.declare_export_group(path.into(), index, slots)
        } else {
            cache.add_export_group(NetFieldExportGroup::new(path.into(), index, slots))
        };
        assert_eq!(result, expected, "{what}: wrong outcome");
        assert_eq!(
            cache.max_leaf_len,
            cache
                .by_leaf
                .owners
                .keys()
                .map(String::len)
                .max()
                .unwrap_or(0)
        );
        let bumps = u64::from(model.groups != groups_before);
        assert_eq!(
            cache.schema_generation(),
            generation.wrapping_add(bumps),
            "{what}: the generation must move exactly once per schema change"
        );
        if expected.is_err() {
            assert_eq!(
                identities(cache),
                groups_before,
                "{what}: an error moved a group"
            );
            assert_eq!(
                lookups(cache),
                lookups_before,
                "{what}: an error moved a lookup"
            );
        }
        assert_eq!(identities(cache), model.groups, "{what}: groups diverged");
        let paths: std::collections::BTreeSet<&str> =
            model.groups.iter().map(|group| group.0.as_str()).collect();
        assert_eq!(
            paths.len(),
            model.groups.len(),
            "{what}: two groups share a path"
        );
        assert_eq!(
            cache.field_slot_count(),
            model.groups.iter().map(|group| group.2).sum::<usize>(),
            "{what}: slot accounting diverged from the model"
        );

        let after = model.lookups();
        let held = lookups(cache);
        assert_eq!(held, after, "{what}: the lookups diverged from the model");
        // Rebuild a separate cache. The next step must use the live indexes,
        // including the remaining claimants of shared aliases and leaves.
        let mut rebuilt = NetGuidCache {
            groups: cache.groups.clone(),
            ..Default::default()
        };
        rebuilt.rebuild_group_indexes();
        assert_eq!(
            held,
            lookups(&rebuilt),
            "{what}: the lookups differ from a full rebuild of the same groups"
        );
        assert_eq!(cache.by_path.contested, rebuilt.by_path.contested, "{what}");
        assert_eq!(cache.by_leaf.contested, rebuilt.by_leaf.contested, "{what}");

        let ambiguous = |map: &BTreeMap<String, usize>, leaf: &String| {
            map.get(leaf) == Some(&NetGuidCache::AMBIGUOUS_LEAF)
        };
        // Older groups' keys this new group's spellings also name.
        let shared: Vec<(String, usize)> = spellings(path)
            .into_iter()
            .filter(|_| arm == Arm::Fresh)
            .filter_map(|key| before.0.get(&key).map(|&owner| (key, owner)))
            .collect();
        let owners_path = |(key, owner): &(String, usize)| model.groups[*owner].0 == *key;
        Step {
            arm,
            fresh_alias: arm == Arm::Fresh && spellings(path).len() > 1,
            yielded_to_path: shared.iter().any(owners_path),
            took_older_alias: shared.iter().any(|hit| !owners_path(hit)),
            leaves_turned_ambiguous: after
                .2
                .keys()
                .filter(|leaf| ambiguous(&after.2, leaf) && !ambiguous(&before.2, leaf))
                .count(),
            leaves_disambiguated: before
                .2
                .keys()
                .filter(|leaf| ambiguous(&before.2, leaf) && !ambiguous(&after.2, leaf))
                .count(),
        }
    }

    #[test]
    fn replacing_the_owner_exposes_the_last_surviving_alias_in_storage_order() {
        const PATH: &str = "/X/A/B.C";
        let mut cache = NetGuidCache::new();
        let mut model = Model::default();
        for (index, path, winner) in [
            (0, PATH, 0),
            (1, "/_Core/X/A/B.C", 0),
            (2, "/X/_Core/A/B.C", 0),
            (3, "/X/A/_Core/B.C", 0),
            (0, "P.LongestLeaf", 3),
            // This alias was added last but belongs to the oldest slot.
            (0, "Default__/X/A/B.C", 3),
            (3, "Q.D", 2),
            (2, "Q.E", 1),
            (1, "Q.F", 0),
        ] {
            apply(&mut cache, &mut model, path, index, 1, path, true);
            assert_eq!(cache.group_index_by_path(PATH), Some(winner));
        }
        assert_eq!(cache.unique_leaf_match("C").unwrap().path_name_index, 0);
        assert_eq!(cache.max_leaf_len, 1);
        assert!(cache.by_path.contested.is_empty());
        assert!(cache.by_leaf.contested.is_empty());
    }

    /// Every arm of `add_export_group`, each call's intended effect written
    /// above it. The arm and effect columns are checked against the model, so
    /// a step that stops reaching its case fails instead of testing less.
    #[test]
    fn every_registration_arm_leaves_the_lookups_a_full_rebuild_would_build() {
        use Arm::*;
        // One class under three spellings. The first two are each other's
        // `/_Core/` alias; the third's alias is the first.
        const JETT: &str = "/Game/Characters/Jett/Jett.Jett_C";
        const JETT_CORE: &str = "/Game/Characters/_Core/Jett/Jett.Jett_C";
        const JETT_ODD: &str = "/Game/_Core/Characters/Jett/Jett.Jett_C";
        // (path, index, slots, arm, yielded to a path, took an older alias,
        // leaves turned ambiguous, leaves disambiguated)
        type Call = (&'static str, u32, u32, Arm, bool, bool, usize, usize);
        let script: &[Call] = &[
            // A new path.
            ("/Script/A.Shared", 1, 1, Fresh, false, false, 0, 0),
            // A second claimant of the leaf `Shared`.
            ("/Script/B.Shared", 2, 1, Fresh, false, false, 1, 0),
            // The same path again, with more slots.
            ("/Script/A.Shared", 1, 3, Redeclared, false, false, 0, 0),
            // The same path at a new index: index 1 must go.
            ("/Script/A.Shared", 3, 3, NewIndex, false, false, 0, 0),
            // Index 2 reused: `B.Shared` goes, and `Shared` is unique again.
            ("/Script/C.Other", 2, 2, Replaced, false, false, 0, 1),
            // A bare leaf: its `Default__` spelling is registered too.
            ("Foo", 4, 1, Fresh, false, false, 0, 0),
            // Reached through that alias: the canonical path changes.
            ("Default__Foo", 4, 1, NewSpelling, false, false, 0, 0),
            // Its alias is the previous group's own path, which keeps it.
            ("Default__Default__Foo", 5, 1, Fresh, true, false, 0, 0),
            // Its `/_Core/` spelling is registered too.
            (JETT, 6, 1, Fresh, false, false, 0, 0),
            // Its alias is the previous group's path, and it shares `Jett_C`.
            (JETT_ODD, 7, 1, Fresh, true, false, 1, 0),
            // Reached through the `/_Core/` alias, at a new index.
            (JETT_CORE, 8, 2, NewSpelling, false, false, 0, 0),
            // A third claimant of `Jett_C`.
            ("/Script/B.Jett_C", 9, 1, Fresh, false, false, 0, 0),
            // One of three `Jett_C` claimants goes: still ambiguous. `Other`
            // gains its second claimant.
            ("/Script/D.Other", 7, 1, Replaced, false, false, 1, 0),
            // The path and the index name different groups: nothing changes.
            ("/Script/A.Shared", 2, 1, Crossed, false, false, 0, 0),
            // One of two `Other` claimants goes: unique again.
            ("/Script/E.Third", 7, 1, Replaced, false, false, 0, 1),
            // An empty leaf is not filed at all.
            ("/Game/Empty.", 10, 1, Fresh, false, false, 0, 0),
            // `/X/T` is only an alias of the first; the second takes it.
            ("/X/_Core/T", 11, 1, Fresh, false, false, 0, 0),
            ("Default__/X/T", 12, 1, Fresh, false, true, 0, 0),
        ];

        for declare in [false, true] {
            let mut cache = NetGuidCache::new();
            let mut model = Model::default();
            for (n, &(path, index, slots, arm, yielded, took, turned, cleared)) in
                script.iter().enumerate()
            {
                let what = format!("declare={declare}, step {n}: {path:?} at index {index}");
                let step = apply(&mut cache, &mut model, path, index, slots, &what, declare);
                let effect = (
                    step.arm,
                    step.yielded_to_path,
                    step.took_older_alias,
                    step.leaves_turned_ambiguous,
                    step.leaves_disambiguated,
                );
                assert_eq!(
                    effect,
                    (arm, yielded, took, turned, cleared),
                    "{what}: the script no longer reaches its case"
                );
            }

            cache.clear();
            let mut model = Model::default();
            assert_eq!(lookups(&cache), model.lookups(), "clear left a lookup");
            let step = apply(&mut cache, &mut model, "Foo", 1, 1, "after clear", declare);
            assert_eq!(step.arm, Fresh);
        }
    }

    /// SplitMix64. A fixed seed walks the same sequences on every run.
    struct SplitMix64(u64);

    impl SplitMix64 {
        fn below(&mut self, n: usize) -> usize {
            self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^= z >> 31;
            (z % n as u64) as usize
        }
    }

    /// Random registration sequences over a small universe, so paths, indexes
    /// and leaves collide constantly: three claimants of one leaf, both
    /// `Default__` directions, a doubled prefix whose alias is another member's
    /// path, three spellings of one `/_Core/` class, a second class on the same
    /// leaf, an empty leaf and a `:` path. Every arm and effect is tallied and
    /// must be non-zero: `apply`'s checks only count for cases reached.
    #[test]
    fn random_registration_sequences_leave_the_lookups_a_full_rebuild_would_build() {
        const PATHS: [&str; 14] = [
            "/Script/A.Shared",
            "/Script/B.Shared",
            "/Script/C.Shared",
            "/Script/A.Other",
            "/Script/A.Shared_ClassNetCache",
            "Foo",
            "Default__Foo",
            "Default__Default__Foo",
            "/Game/Characters/Jett/Jett.Jett_C",
            "/Game/Characters/_Core/Jett/Jett.Jett_C",
            "/Game/_Core/Characters/Jett/Jett.Jett_C",
            "/Game/Characters/Sage/Sage.Jett_C",
            "/Game/Empty.",
            "/Script/X.Y:Z",
        ];
        const SEQUENCES: usize = 300;
        const CALLS: usize = 40;
        const INDEXES: usize = 8;

        for declare in [false, true] {
            let mut rng = SplitMix64(0x7672_666b_6974_0001);
            let mut arms: BTreeMap<Arm, usize> = BTreeMap::new();
            let (mut fresh_alias, mut yielded, mut took_older) = (0, 0, 0);
            let (mut turned, mut cleared, mut clears) = (0, 0, 0);
            for sequence in 0..SEQUENCES {
                let mut cache = NetGuidCache::new();
                let mut model = Model::default();
                for call in 0..CALLS {
                    if rng.below(50) == 0 {
                        cache.clear();
                        model = Model::default();
                        assert_eq!(lookups(&cache), model.lookups(), "clear left a lookup");
                        clears += 1;
                        continue;
                    }
                    let path = PATHS[rng.below(PATHS.len())];
                    let index = rng.below(INDEXES) as u32;
                    let slots = rng.below(4) as u32;
                    let what = format!(
                        "declare={declare}, sequence {sequence}, call {call}: {path:?} at {index}"
                    );
                    let step = apply(&mut cache, &mut model, path, index, slots, &what, declare);
                    *arms.entry(step.arm).or_default() += 1;
                    fresh_alias += usize::from(step.fresh_alias);
                    yielded += usize::from(step.yielded_to_path);
                    took_older += usize::from(step.took_older_alias);
                    turned += step.leaves_turned_ambiguous;
                    cleared += step.leaves_disambiguated;
                }
            }

            let tallies = format!(
                "arms {arms:?}, fresh with alias {fresh_alias}, yielded to a path {yielded}, \
             took an older alias {took_older}, leaves turned ambiguous {turned}, \
             disambiguated {cleared}, clears {clears}"
            );
            for arm in [
                Arm::Fresh,
                Arm::Redeclared,
                Arm::NewIndex,
                Arm::NewSpelling,
                Arm::Replaced,
                Arm::Crossed,
            ] {
                assert!(
                    arms.get(&arm).is_some_and(|&n| n > 0),
                    "{arm:?} never taken: {tallies}"
                );
            }
            assert!(fresh_alias > 0, "no new group had an alias: {tallies}");
            assert!(yielded > 0, "no alias met an older path: {tallies}");
            assert!(took_older > 0, "no alias took an older alias: {tallies}");
            assert!(turned > 0, "no leaf turned ambiguous: {tallies}");
            assert!(cleared > 0, "no ambiguous leaf became unique: {tallies}");
            assert!(clears > 0, "clear was never exercised: {tallies}");
        }
    }
}
