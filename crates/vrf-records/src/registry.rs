#![forbid(unsafe_code)]

//! One stream's declarations, resource accounts and invalidation stamps.

mod groups;
mod guids;
mod index;
mod resolve;

use crate::policy::{Result, admit};
use crate::{NetFieldExportGroup, PacketSchema, SchemaLimits};
use guids::Guids;
use index::Indexes;
use std::fmt;

#[derive(Default)]
struct Usage {
    slots: usize,
    retirements: usize,
    strings: usize,
    guid_bytes: usize,
}

impl Usage {
    fn reprice(&self, refund: usize, add: Option<usize>, limit: usize) -> Result<usize> {
        let retained = self.strings - refund;
        admit(
            "retained schema string bytes",
            add.and_then(|n| retained.checked_add(n)),
            limit,
        )
    }
}

#[derive(Default)]
struct Changes {
    groups: u64,
    fields: u64,
    inserts: u64,
    revisions: u64,
}

#[derive(Default)]
struct Losses {
    drops: u64,
    replacements: u64,
    renames: u64,
}

/// A main stream or a single independent checkpoint. Create a fresh registry
/// for each stream and scope all cached positions and misses to that instance.
///
/// The aggregate [generation](Self::generation) is sufficient for any
/// lookup. Consumers with separate path, declaration and GUID caches can
/// use the narrower generation methods to retain more hits.
#[derive(Default)]
pub struct Registry {
    limits: SchemaLimits,
    groups: Vec<NetFieldExportGroup>,
    index: Indexes,
    guids: Guids,
    usage: Usage,
    changes: Changes,
    losses: Losses,
}

impl fmt::Debug for Registry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Registry")
            .field("generation", &self.generation())
            .field("groups", &self.group_count())
            .field("slots", &self.field_slot_count())
            .field("guids", &self.guids.len())
            .finish_non_exhaustive()
    }
}

impl Registry {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn with_limits(limits: SchemaLimits) -> Self {
        Self {
            limits,
            ..Self::default()
        }
    }

    #[must_use]
    pub fn limits(&self) -> SchemaLimits {
        self.limits
    }

    /// Borrow the declarations visible when a packet has finished applying.
    #[must_use]
    pub fn packet_schema(&self) -> PacketSchema<'_> {
        PacketSchema::new(self)
    }

    /// Invalidation token for both successful and unsuccessful lookups.
    /// Compare for equality only. A reset never rewinds the counters.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.changes
            .groups
            .wrapping_add(self.changes.fields)
            .wrapping_add(self.guid_generation())
    }

    /// Group names, positions, indices and declared capacities. An individual
    /// field write leaves these unchanged.
    #[must_use]
    pub fn schema_generation(&self) -> u64 {
        self.changes.groups
    }

    /// Includes field writes, so a memoized hole expires when filled.
    #[must_use]
    pub fn declaration_generation(&self) -> (u64, u64) {
        (self.changes.groups, self.changes.fields)
    }

    #[must_use]
    pub fn guid_generation(&self) -> u64 {
        self.changes.inserts.wrapping_add(self.changes.revisions)
    }

    /// A new GUID can satisfy a previous miss, including a missing outer.
    #[must_use]
    pub fn guid_insert_generation(&self) -> u64 {
        self.changes.inserts
    }

    /// A changed path, changed outer or released map invalidates hits too.
    #[must_use]
    pub fn guid_mutate_generation(&self) -> u64 {
        self.changes.revisions
    }

    #[must_use]
    pub fn retained_string_bytes(&self) -> usize {
        self.usage.strings
    }

    #[must_use]
    pub fn field_slot_count(&self) -> usize {
        self.usage.slots
    }

    #[must_use]
    pub fn group_count(&self) -> usize {
        self.groups.len()
    }

    /// Stable storage order. A replacement occupies the displaced position.
    #[must_use]
    pub fn groups(&self) -> &[NetFieldExportGroup] {
        &self.groups
    }

    #[must_use]
    pub fn group_index_by_path(&self, path: &str) -> Option<usize> {
        self.index.path(&self.groups, path)
    }

    /// Full or aliased path. For exact spelling use [PacketSchema::group].
    #[must_use]
    pub fn get_group_by_path(&self, path: &str) -> Option<&NetFieldExportGroup> {
        self.groups.get(self.index.path(&self.groups, path)?)
    }

    pub(crate) fn exact_group(&self, path: &str) -> Option<&NetFieldExportGroup> {
        self.groups.get(self.index.exact(&self.groups, path)?)
    }

    #[must_use]
    pub fn get_group_by_index(&self, path_name_index: u32) -> Option<&NetFieldExportGroup> {
        self.groups.get(self.index.number(path_name_index)?)
    }

    #[must_use]
    pub fn get_gameplay_tag_name(&self, tag_index: u32) -> Option<&str> {
        let tags = self.get_group_by_path("NetworkGameplayTagNodeIndex")?;
        Some(&tags.get_field(tag_index)?.name)
    }

    #[must_use]
    pub fn dropped_field_exports(&self) -> u64 {
        self.losses.drops
    }

    #[must_use]
    pub fn replaced_export_groups(&self) -> u64 {
        self.losses.replacements
    }

    /// Individual slot writes that changed an existing field's name.
    #[must_use]
    pub fn renamed_field_exports(&self) -> u64 {
        self.losses.renames
    }

    /// Keep groups for a manifest. Their logical text charge remains reserved.
    /// The next successful registration restores every index.
    pub fn release_group_lookup_tables(&mut self) {
        self.index = Indexes::default();
        self.changes.groups = self.changes.groups.wrapping_add(1);
    }

    pub fn release_guid_lookup_tables(&mut self) {
        self.guids = Guids::default();
        self.usage.strings -= self.usage.guid_bytes;
        self.usage.guid_bytes = 0;
        self.changes.revisions = self.changes.revisions.wrapping_add(1);
    }

    pub fn release_lookup_tables(&mut self) {
        self.release_group_lookup_tables();
        self.release_guid_lookup_tables();
    }

    /// Remove all registrations and reset budgets, preserving diagnostic totals.
    pub fn clear(&mut self) {
        self.groups.clear();
        self.index.clear();
        self.guids.clear();
        self.usage = Usage::default();
        self.changes.groups = self.changes.groups.wrapping_add(1);
        self.changes.revisions = self.changes.revisions.wrapping_add(1);
    }

    /// Start a new stream with the same limits and fresh diagnostics.
    pub fn reset(&mut self) {
        self.clear();
        self.losses = Losses::default();
    }

    pub(crate) fn reserve_guids(&mut self, hint: usize) {
        self.guids.reserve(hint.min(self.limits.max_guids));
    }

    pub(crate) fn reserve_groups(&mut self, hint: usize) {
        let count = hint.min(self.limits.max_groups);
        self.groups.reserve_exact(count);
        self.index.reserve(count);
    }

    pub(crate) fn group_position(&self, number: u32) -> Option<usize> {
        self.index.number(number)
    }
}
