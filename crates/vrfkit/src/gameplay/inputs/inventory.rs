//! Latest preceding bindings on each observed actor. Object references
//! are scoped to that actor. A reference to a slot can precede its contents.

use std::collections::BTreeMap;

use smallvec::SmallVec;
use vrf_decode::replicated::ModifierLayout;

use super::{InputSummary, InputTimelineError as Error};
use crate::FieldRecord;
use crate::gameplay::identity::checked_guid;
use crate::groups::ARES_INVENTORY;
use crate::wire::MultiContents;

pub(in crate::gameplay) const SINGLE: &str = "/Script/ShooterGame.ItemSlot";
pub(in crate::gameplay) const MULTI: &str = "/Script/ShooterGame.MultiItemSlot";

// Static array entries use distinct checksums. Slot 16 first appears at
// handle 18 in the shifted layout and is outside the input's low four bits.
const SLOT_CHECKSUMS: [u32; 17] = [
    3092365079, 15587442, 307787676, 2867073273, 926099520, 2408533797, 2637881547, 629573550,
    2112198648, 3311005853, 3622592371, 1867528214, 4068933807, 1245407178, 1485752356, 3761418049,
    3897092232,
];

/// Evidence for one index in a single-item or multi-item slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SlotContents {
    /// No preceding contents observation on this actor and slot object.
    Unknown,
    /// The latest observed list does not contain the requested index.
    IndexUnavailable { contents_row_ordinal: u64 },
    /// An explicit write to the index. Zero records an empty slot.
    Item {
        contents_row_ordinal: u64,
        item_net_guid: u32,
    },
}

/// The slot object bound to an inventory index and the evidence available
/// for the queried item. Ordinals count from zero across all main fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct SlotSelection {
    pub slot_row_ordinal: u64,
    pub inventory_net_guid: u32,
    pub slot_net_guid: u32,
    pub contents: SlotContents,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Items {
    ordinal: u64,
    multi: bool,
    // Each index keeps its own write, even across sparse replacements.
    writes: SmallVec<[(u64, u32); 4]>,
}

/// Main-stream inventory bindings at the end of an observed packet or replay.
/// These are the latest field writes. They do not establish the equipped item.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Inventory {
    slots: BTreeMap<(u32, u8), SlotSelection>,
    items: BTreeMap<(u32, u32), Items>,
}

impl Inventory {
    pub(crate) fn slot_checksum(slot: usize) -> Option<u32> {
        SLOT_CHECKSUMS.get(slot).copied()
    }

    pub(in crate::gameplay) fn contents(
        &self,
        actor: u32,
        slot: u32,
    ) -> Option<(u64, &[(u64, u32)])> {
        let items = self.items.get(&(actor, slot))?;
        Some((items.ordinal, &items.writes))
    }

    /// Bound (actor NetGUID, slot index) pairs in ascending order.
    pub fn slots(&self) -> impl ExactSizeIterator<Item = (u32, u8)> + '_ {
        self.slots.keys().copied()
    }

    /// Resolve an explicit binding. A missing binding returns `None`.
    #[must_use]
    pub fn lookup(&self, actor: u32, slot: u8, item_index: u8) -> Option<SlotSelection> {
        let mut selection = *self.slots.get(&(actor, slot))?;
        if let Some(items) = self.items.get(&(actor, selection.slot_net_guid)) {
            selection.contents = match items.writes.get(usize::from(item_index)) {
                Some(&(contents_row_ordinal, item_net_guid)) => SlotContents::Item {
                    contents_row_ordinal,
                    item_net_guid,
                },
                None => SlotContents::IndexUnavailable {
                    contents_row_ordinal: items.ordinal,
                },
            };
        }
        Some(selection)
    }
}

fn object(row: &FieldRecord) -> Result<u32, Error> {
    row.object_net_guid
        .filter(|&id| {
            id != 0 && id & 1 == 0 && row.actor_net_guid != 0 && row.actor_net_guid & 1 == 0
        })
        .ok_or(Error::Inventory)
}

fn target(row: &FieldRecord) -> Result<u32, Error> {
    checked_guid(row)
        .ok()
        .filter(|id| id & 1 == 0)
        .ok_or(Error::Inventory)
}

impl InputSummary {
    pub(in crate::gameplay) fn binding(
        &mut self,
        row: &FieldRecord,
        ordinal: u64,
        layout: ModifierLayout,
    ) -> Result<(), Error> {
        if row.group_path.as_ref() != ARES_INVENTORY {
            return Ok(());
        }
        let slot = row.handle.checked_sub(2).ok_or(Error::Inventory)? as usize;
        let crc = Inventory::slot_checksum(slot).ok_or(Error::Inventory)?;
        if slot == 16 && layout != ModifierLayout::Shifted || row.compatible_checksum != Some(crc) {
            return Err(Error::Inventory);
        }
        let binding = SlotSelection {
            slot_row_ordinal: ordinal,
            inventory_net_guid: object(row)?,
            slot_net_guid: target(row)?,
            contents: SlotContents::Unknown,
        };
        self.inventory
            .slots
            .insert((row.actor_net_guid, slot as u8), binding);
        self.slot_writes += 1;
        Ok(())
    }

    pub(in crate::gameplay) fn single(
        &mut self,
        row: &FieldRecord,
        ordinal: u64,
    ) -> Result<(), Error> {
        if row.group_path.as_ref() != SINGLE {
            return Ok(());
        }
        if row.handle != 0 || row.compatible_checksum != Some(914122246) {
            return Err(Error::Inventory);
        }
        self.inventory.items.insert(
            (row.actor_net_guid, object(row)?),
            Items {
                ordinal,
                multi: false,
                writes: SmallVec::from_slice(&[(ordinal, target(row)?)]),
            },
        );
        self.single_writes += 1;
        Ok(())
    }

    pub(in crate::gameplay) fn multi(
        &mut self,
        row: &FieldRecord,
        ordinal: u64,
        update: &MultiContents,
    ) -> Result<(), Error> {
        if row.group_path.as_ref() != MULTI
            || row.field_name.as_deref() != Some("MultiContents")
            || row.handle != 1
            || row.compatible_checksum != Some(3216223256)
            || !row.value.is_none()
        {
            return Err(Error::Inventory);
        }
        let items = self
            .inventory
            .items
            .entry((row.actor_net_guid, object(row)?))
            .or_default();
        let len = usize::from(update.capacity);
        // The wire reader checks full replacements, prefixes and appends.
        // A prefix needs the old tail, and an append needs its entire base.
        if update.writes.len() < len {
            let first = update.writes.first().ok_or(Error::Inventory)?.0;
            let prior = if first == 0 { len } else { usize::from(first) };
            if !items.multi || items.writes.len() != prior {
                return Err(Error::Inventory);
            }
        }
        items.writes.truncate(len);
        for &(i, guid) in &update.writes {
            if usize::from(i) == items.writes.len() {
                items.writes.push((ordinal, guid));
            } else {
                *items
                    .writes
                    .get_mut(usize::from(i))
                    .ok_or(Error::Inventory)? = (ordinal, guid);
            }
        }
        items.multi = true;
        items.ordinal = ordinal;
        self.multi_writes += 1;
        Ok(())
    }
}
