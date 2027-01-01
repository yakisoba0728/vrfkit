#![forbid(unsafe_code)]

//! Slot bindings and their item references have independent write clocks.
use super::{Error, InputSummary};
use crate::{groups::INVENTORY, identity::checked_guid};
use smallvec::SmallVec;
use std::collections::BTreeMap;
use vrf_data::ModifierLayout;
use vrf_decode::wire::MultiContents;
use vrf_records::FieldRecord;

pub(crate) const SINGLE: &str = "/Script/ShooterGame.ItemSlot";
pub(crate) const MULTI: &str = "/Script/ShooterGame.MultiItemSlot";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SlotContents {
    Unknown,
    IndexUnavailable {
        contents_row_ordinal: u64,
    },
    Item {
        contents_row_ordinal: u64,
        item_net_guid: u32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlotSelection {
    pub slot_row_ordinal: u64,
    pub inventory_net_guid: u32,
    pub slot_net_guid: u32,
    pub contents: SlotContents,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Contents {
    last: u64,
    array: bool,
    entries: SmallVec<[(u64, u32); 4]>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Inventory {
    bindings: BTreeMap<(u32, u8), SlotSelection>,
    values: BTreeMap<(u32, u32), Contents>,
}

impl Inventory {
    pub(crate) fn slot_checksum(slot: usize) -> Option<u32> {
        const CRC: [u32; 17] = [
            3_092_365_079,
            15_587_442,
            307_787_676,
            2_867_073_273,
            926_099_520,
            2_408_533_797,
            2_637_881_547,
            629_573_550,
            2_112_198_648,
            3_311_005_853,
            3_622_592_371,
            1_867_528_214,
            4_068_933_807,
            1_245_407_178,
            1_485_752_356,
            3_761_418_049,
            3_897_092_232,
        ];
        CRC.get(slot).copied()
    }

    pub(crate) fn contents(&self, actor: u32, slot: u32) -> Option<(u64, &[(u64, u32)])> {
        let list = self.values.get(&(actor, slot))?;
        Some((list.last, &list.entries))
    }

    pub fn slots(&self) -> impl ExactSizeIterator<Item = (u32, u8)> + '_ {
        self.bindings.keys().copied()
    }

    pub fn lookup(&self, actor: u32, slot: u8, item_index: u8) -> Option<SlotSelection> {
        let mut selected = *self.bindings.get(&(actor, slot))?;
        if let Some((last, entries)) = self.contents(actor, selected.slot_net_guid) {
            selected.contents = match entries.get(usize::from(item_index)) {
                None => SlotContents::IndexUnavailable {
                    contents_row_ordinal: last,
                },
                Some(&(contents_row_ordinal, item_net_guid)) => SlotContents::Item {
                    contents_row_ordinal,
                    item_net_guid,
                },
            };
        }
        Some(selected)
    }
}

fn object(row: &FieldRecord) -> Result<u32, Error> {
    let guid = row.object_net_guid.ok_or(Error::Inventory)?;
    (row.actor_net_guid != 0 && guid != 0 && (row.actor_net_guid | guid) & 1 == 0)
        .then_some(guid)
        .ok_or(Error::Inventory)
}

fn reference(row: &FieldRecord) -> Result<u32, Error> {
    checked_guid(row)
        .ok()
        .filter(|id| id & 1 == 0)
        .ok_or(Error::Inventory)
}

impl InputSummary {
    pub(crate) fn binding(
        &mut self,
        row: &FieldRecord,
        ordinal: u64,
        layout: ModifierLayout,
    ) -> Result<(), Error> {
        if row.group_path.as_ref() != INVENTORY {
            return Ok(());
        }
        let index = row.handle.checked_sub(2).ok_or(Error::Inventory)? as usize;
        let crc = Inventory::slot_checksum(index).ok_or(Error::Inventory)?;
        if row.compatible_checksum != Some(crc) || index == 16 && layout != ModifierLayout::Shifted
        {
            return Err(Error::Inventory);
        }
        let slot = SlotSelection {
            slot_row_ordinal: ordinal,
            inventory_net_guid: object(row)?,
            slot_net_guid: reference(row)?,
            contents: SlotContents::Unknown,
        };
        self.inventory
            .bindings
            .insert((row.actor_net_guid, index as u8), slot);
        self.slot_writes += 1;
        Ok(())
    }

    pub(crate) fn single(&mut self, row: &FieldRecord, ordinal: u64) -> Result<(), Error> {
        if row.group_path.as_ref() != SINGLE {
            return Ok(());
        }
        if (row.handle, row.compatible_checksum) != (0, Some(914_122_246)) {
            return Err(Error::Inventory);
        }
        let entry = Contents {
            last: ordinal,
            array: false,
            entries: SmallVec::from_slice(&[(ordinal, reference(row)?)]),
        };
        self.inventory
            .values
            .insert((row.actor_net_guid, object(row)?), entry);
        self.single_writes += 1;
        Ok(())
    }

    pub(crate) fn multi(
        &mut self,
        row: &FieldRecord,
        ordinal: u64,
        update: &MultiContents,
    ) -> Result<(), Error> {
        if row.group_path.as_ref() != MULTI
            || row.field_name.as_deref() != Some("MultiContents")
            || (row.handle, row.compatible_checksum) != (1, Some(3_216_223_256))
            || !row.value.is_none()
        {
            return Err(Error::Inventory);
        }
        let key = (row.actor_net_guid, object(row)?);
        let list = self.inventory.values.entry(key).or_default();
        let size = usize::from(update.capacity);
        // A prefix replaces entries in an existing array of that size. An
        // append requires exactly the preceding entries to be present.
        if update.writes.len() < size {
            let required = match update.writes.first() {
                Some((0, _)) => size,
                Some(&(i, _)) => usize::from(i),
                None => return Err(Error::Inventory),
            };
            if !list.array || list.entries.len() != required {
                return Err(Error::Inventory);
            }
        }
        list.entries.truncate(size);
        for &(i, id) in &update.writes {
            let i = usize::from(i);
            let entry = (ordinal, id);
            if i == list.entries.len() {
                list.entries.push(entry);
            } else {
                *list.entries.get_mut(i).ok_or(Error::Inventory)? = entry;
            }
        }
        list.array = true;
        list.last = ordinal;
        self.multi_writes += 1;
        Ok(())
    }
}
