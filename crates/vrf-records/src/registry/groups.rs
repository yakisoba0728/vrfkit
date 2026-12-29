#![forbid(unsafe_code)]

//! A declaration is priced against the final table before allocating slots
//! or publishing any change to the lookup indexes.

use super::{Indexes, Registry};
use crate::path::GroupKeys;
use crate::policy::{Result, admit};
use crate::{CheckpointReadError, NetFieldExport, NetFieldExportGroup, SchemaError};
use std::borrow::Cow;

/// Empty fields with a nonzero slot count represent a wire declaration.
/// An owned group can supply a sparse set of overwrites in the same operation.
struct Incoming<'a> {
    path: Cow<'a, str>,
    number: u32,
    slots: usize,
    fields: Vec<Option<NetFieldExport>>,
}

impl Incoming<'_> {
    fn redundant(&self, group: &NetFieldExportGroup) -> bool {
        group.path == self.path
            && self.slots <= group.fields.len()
            && self
                .fields
                .iter()
                .zip(&group.fields)
                .all(|(new, old)| new.is_none() || new == old)
    }

    fn into_group(mut self) -> NetFieldExportGroup {
        self.fields.reserve_exact(self.slots - self.fields.len());
        self.fields.resize_with(self.slots, || None);
        NetFieldExportGroup {
            path: self.path.into_owned(),
            path_name_index: self.number,
            fields: self.fields,
        }
    }
}

#[derive(Clone, Copy)]
struct Admission {
    position: usize,
    merge: bool,
    retire: bool,
    slots: usize,
    strings: usize,
    keys: Option<GroupKeys>,
}

impl Registry {
    /// Register a sparse group. Only populated incoming entries overwrite
    /// existing slots. Returns a position in [Self::groups].
    pub fn add_export_group(&mut self, group: NetFieldExportGroup) -> Result<usize> {
        self.register(Incoming {
            path: Cow::Owned(group.path),
            number: group.path_name_index,
            slots: group.fields.len(),
            fields: group.fields,
        })
    }

    /// Check budgets before allocating. A repeat can grow the table and
    /// move it to a new index. A new path at an occupied index starts empty.
    pub fn declare_export_group(
        &mut self,
        path: String,
        path_name_index: u32,
        declared_slots: u32,
    ) -> Result<usize> {
        self.declare(Cow::Owned(path), path_name_index, declared_slots)
    }

    pub(crate) fn declare(&mut self, path: Cow<'_, str>, number: u32, slots: u32) -> Result<usize> {
        self.register(Incoming {
            path,
            number,
            slots: slots as usize,
            fields: Vec::new(),
        })
    }

    /// Snapshot declarations may not overwrite an active key, even through
    /// an asymmetric alias. Observe only after that check and before quotas.
    pub(crate) fn declare_checkpoint<E>(
        &mut self,
        path: Cow<'_, str>,
        number: u32,
        slots: u32,
        observe: impl FnOnce(&str) -> std::result::Result<(), E>,
    ) -> std::result::Result<usize, CheckpointReadError<E>> {
        let keys = GroupKeys::new(&path);
        if self.index.collides(&self.groups, number, &path, keys) {
            return Err(SchemaError::CheckpointGroupCollision {
                path: path.into_owned(),
                path_name_index: number,
            }
            .into());
        }
        observe(&path).map_err(CheckpointReadError::Sink)?;
        // Released lookups intentionally miss. Restore and resolve them with
        // the regular registration rules, including merges and refusals.
        if self.index.is_empty() && !self.groups.is_empty() {
            return Ok(self.declare(path, number, slots)?);
        }
        let incoming = Incoming {
            path,
            number,
            slots: slots as usize,
            fields: Vec::new(),
        };
        let plan = self.admission(&self.index, &incoming, Some(keys))?;
        self.install(incoming, plan);
        Ok(plan.position)
    }

    fn register(&mut self, incoming: Incoming<'_>) -> Result<usize> {
        if let Some(position) = self.index.number(incoming.number) {
            if incoming.redundant(&self.groups[position]) {
                return Ok(position);
            }
        }

        // After an explicit release, construct a candidate index off to the
        // side. Failure leaves all lookups, including misses, untouched.
        let restored = (self.index.is_empty() && !self.groups.is_empty()).then(|| {
            let mut index = Indexes::default();
            index.reserve(self.groups.len());
            for (pos, group) in self.groups.iter().enumerate() {
                index.insert(pos, group, GroupKeys::new(&group.path));
            }
            index
        });
        let plan = self.admission(restored.as_ref().unwrap_or(&self.index), &incoming, None)?;
        if let Some(index) = restored {
            self.index = index;
        }
        self.install(incoming, plan);
        Ok(plan.position)
    }

    fn admission(
        &self,
        index: &Indexes,
        incoming: &Incoming<'_>,
        checked: Option<GroupKeys>,
    ) -> Result<Admission> {
        let (by_path, by_number) = if checked.is_some() {
            (None, None)
        } else {
            (
                index.path(&self.groups, &incoming.path),
                index.number(incoming.number),
            )
        };
        if let (Some(p), Some(n)) = (by_path, by_number) {
            if p != n {
                return Err(SchemaError::CrossedExportGroupIdentity {
                    path: incoming.path.to_string(),
                    path_name_index: incoming.number,
                    path_group: self.groups[p].path.clone(),
                    index_group: self.groups[n].path.clone(),
                });
            }
        }

        let position = by_path.or(by_number).unwrap_or(self.groups.len());
        let previous = self.groups.get(position);
        let merge = by_path.is_some();
        let retire = previous.is_some_and(|old| old.path != incoming.path);
        let old_slots = previous.map_or(0, |old| old.fields.len());
        let new_slots = if merge {
            old_slots.max(incoming.slots)
        } else {
            incoming.slots
        };
        admit(
            "export groups",
            self.groups
                .len()
                .checked_add(usize::from(previous.is_none())),
            self.limits.max_groups,
        )?;
        let slots = admit(
            "field slots",
            (self.usage.slots - old_slots).checked_add(new_slots),
            self.limits.max_field_slots,
        )?;
        admit(
            "slots in one export group",
            Some(new_slots),
            isize::MAX as usize / size_of::<Option<NetFieldExport>>(),
        )?;
        if retire {
            admit(
                "group lookup rebuilds",
                self.usage.retirements.checked_add(1),
                self.limits.max_lookup_rebuilds,
            )?;
        }

        // Account for every displaced name before testing the byte limit.
        // A later shrink may offset an earlier growth within one merge.
        let mut refund = 0;
        let mut cost = Some(0);
        let keys = (previous.is_none() || retire)
            .then(|| checked.unwrap_or_else(|| GroupKeys::new(&incoming.path)));
        if let Some(keys) = keys {
            cost = keys.charge(&incoming.path);
            if let Some(group) = previous {
                refund = GroupKeys::new(&group.path)
                    .charge(&group.path)
                    .expect("previously admitted spelling");
                if !merge {
                    refund += group
                        .populated_fields()
                        .map(|f| f.name.len())
                        .sum::<usize>();
                }
            }
        }
        for (slot, field) in incoming.fields.iter().enumerate() {
            if let Some(field) = field {
                cost = cost.and_then(|n| n.checked_add(field.name.len()));
                if let Some(Some(old)) = by_path.and_then(|i| self.groups[i].fields.get(slot)) {
                    refund += old.name.len();
                }
            }
        }
        let strings = self
            .usage
            .reprice(refund, cost, self.limits.max_retained_string_bytes)?;
        Ok(Admission {
            position,
            merge,
            retire,
            slots,
            strings,
            keys,
        })
    }

    fn install(&mut self, incoming: Incoming<'_>, plan: Admission) {
        let pos = plan.position;
        if plan.retire {
            self.index.retire(pos, &self.groups);
            self.usage.retirements += 1;
        }
        if plan.merge {
            let group = &mut self.groups[pos];
            if plan.retire {
                group.path = incoming.path.into_owned();
            } else {
                self.index
                    .renumber(pos, group.path_name_index, incoming.number);
            }
            group.path_name_index = incoming.number;
            if incoming.slots > group.fields.len() {
                group.fields.resize_with(incoming.slots, || None);
            }
            for (target, update) in group.fields.iter_mut().zip(incoming.fields) {
                if update.is_some() {
                    *target = update;
                }
            }
        } else if plan.retire {
            self.groups[pos] = incoming.into_group();
            self.losses.replacements += 1;
        } else {
            self.groups.push(incoming.into_group());
        }
        if let Some(keys) = plan.keys {
            self.index.insert(pos, &self.groups[pos], keys);
        }
        self.usage.slots = plan.slots;
        self.usage.strings = plan.strings;
        self.changes.groups = self.changes.groups.wrapping_add(1);
    }

    /// Returns false and counts one drop for an unknown group or handle.
    pub fn set_field_on_group(
        &mut self,
        path_name_index: u32,
        field: NetFieldExport,
    ) -> Result<bool> {
        self.set_at(self.index.number(path_name_index), field)
    }

    pub(crate) fn set_at(
        &mut self,
        position: Option<usize>,
        field: NetFieldExport,
    ) -> Result<bool> {
        let slot = position.and_then(|pos| self.groups[pos].fields.get_mut(field.handle as usize));
        let Some(target) = slot else {
            self.losses.drops += 1;
            return Ok(false);
        };
        if target.as_ref() == Some(&field) {
            return Ok(true);
        }
        let old = target.as_ref();
        let refund = old.map_or(0, |old| old.name.len());
        self.usage.strings = self.usage.reprice(
            refund,
            Some(field.name.len()),
            self.limits.max_retained_string_bytes,
        )?;
        self.losses.renames += u64::from(old.is_some_and(|f| f.name != field.name));
        self.changes.fields = self.changes.fields.wrapping_add(1);
        *target = Some(field);
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SchemaLimits;

    #[test]
    fn slot_admission_checks_vector_layout_before_allocating() {
        let limits = SchemaLimits::default().with_max_field_slots(usize::MAX);
        let mut registry = Registry::with_limits(limits);
        registry.declare_export_group("A".into(), 1, 2).unwrap();
        let bound = isize::MAX as usize / size_of::<Option<NetFieldExport>>();
        // Exercise the wasm32 allocation bound on any host without resizing.
        for (path, number) in [("A", 1), ("B", 2)] {
            let mut request = Incoming {
                path: Cow::Borrowed(path),
                number,
                slots: bound,
                fields: Vec::new(),
            };
            assert!(registry.admission(&registry.index, &request, None).is_ok());
            request.slots += 1;
            assert_eq!(
                registry.admission(&registry.index, &request, None).err(),
                Some(SchemaError::ResourceLimit {
                    resource: "slots in one export group",
                    requested: bound + 1,
                    limit: bound,
                })
            );
        }
    }
}
