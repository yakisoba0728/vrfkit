//! A slot can be rebound and a multi-item change can leave an index
//! untouched. Keep the three distinct ordinals used to identify an item.

use super::{Error, ModifierLayout, RecordProvenance, Result};
use crate::gameplay::{
    InputSummary, SlotSelection,
    actors::Actors,
    inputs::{MULTI, SINGLE},
};
use crate::groups::ARES_INVENTORY;
use crate::wire::{Observation, RouteCounts, Value};
use crate::{FieldRecord, PacketSchema};
use smallvec::SmallVec;
use std::collections::BTreeMap;

/// Exactly one occurrence of the ability in the character's prior slots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Slot {
    pub slot: u8,
    pub item_index: u8,
    pub inventory_net_guid: u32,
    pub slot_net_guid: u32,
    pub item_net_guid: u32,
    pub slot_row_ordinal: u64,
    /// Latest contents update, which can retain an earlier item write.
    pub contents_update_ordinal: u64,
    pub contents_row_ordinal: u64,
}

struct Timed<T> {
    ordinal: u64,
    time: u32,
    packet: u32,
    value: T,
}

impl<T> Timed<T> {
    fn new(row: &FieldRecord, ordinal: u64, value: T) -> Self {
        Self {
            ordinal,
            time: row.time_ms,
            packet: row.packet_id,
            value,
        }
    }

    fn latest(writes: &[Self], ordinal: u64, at: RecordProvenance) -> Option<&Self> {
        let n = writes.partition_point(|w| w.ordinal < ordinal);
        // If the last write has a later clock, do not fall back to an
        // earlier value that it may have overwritten.
        let prior = writes[..n].last()?;
        (prior.time <= at.time_ms && prior.packet <= at.packet_id).then_some(prior)
    }
}

type Items = SmallVec<[(u64, u32); 4]>;

#[derive(Default)]
pub(super) struct Loadout {
    state: InputSummary,
    slots: BTreeMap<(u32, u8), Vec<Timed<SlotSelection>>>,
    items: BTreeMap<(u32, u32), Vec<Timed<Items>>>,
    pub multi: RouteCounts,
}

impl Loadout {
    pub fn observe(
        &mut self,
        row: &FieldRecord,
        ordinal: u64,
        schema: PacketSchema<'_>,
        actors: &Actors,
        layout: ModifierLayout,
        multi: Option<&Observation>,
    ) -> Result<()> {
        let group = row.group_path.as_ref();
        let h = row.handle;
        let name = row.field_name.as_deref();
        let slots = if layout == ModifierLayout::Shifted {
            17
        } else {
            16
        };
        let expected = match group {
            ARES_INVENTORY if (2..2 + slots).contains(&h) || name == Some("ItemSlots") => {
                "ItemSlots"
            }
            SINGLE if h == 0 || name == Some("Contents") => "Contents",
            MULTI if h == 1 || name == Some("MultiContents") => "MultiContents",
            _ if multi.is_none() => return Ok(()),
            _ => return Err(Error::Inventory),
        };
        if let Some(obs) = multi {
            if group != MULTI || obs.fields.len() != 1 {
                return Err(Error::Inventory);
            }
            self.multi.observe(std::slice::from_ref(row), &obs.value);
        }
        let actor = row.actor_net_guid;
        if !actors
            .get(actor)
            .is_some_and(|a| a.class.ends_with("_PC_C"))
        {
            return Ok(());
        }
        let obj = row
            .object_net_guid
            .filter(|&id| id != actor)
            .ok_or(Error::Inventory)?;
        if actors.class_at(row).is_none()
            || name != Some(expected)
            || schema.field(group, h)
                != Some((expected, row.compatible_checksum.ok_or(Error::Declaration)?))
        {
            return Err(Error::Inventory);
        }
        if group == ARES_INVENTORY {
            if schema.guid(obj) != Some(("InventoryComponent", Some(actor))) {
                return Err(Error::Inventory);
            }
            self.state
                .binding(row, ordinal, layout)
                .map_err(|_| Error::Inventory)?;
            let index = (h - 2) as u8;
            let binding = self
                .state
                .inventory
                .lookup(actor, index, 0)
                .ok_or(Error::Inventory)?;
            self.slots
                .entry((actor, index))
                .or_default()
                .push(Timed::new(row, ordinal, binding));
        } else {
            self.contents(row, ordinal, schema, multi)?;
            let (_, writes) = self
                .state
                .inventory
                .contents(actor, obj)
                .ok_or(Error::Inventory)?;
            self.items.entry((actor, obj)).or_default().push(Timed::new(
                row,
                ordinal,
                Items::from_slice(writes),
            ));
        }
        Ok(())
    }

    fn contents(
        &mut self,
        row: &FieldRecord,
        ordinal: u64,
        schema: PacketSchema<'_>,
        multi: Option<&Observation>,
    ) -> Result<()> {
        if row.group_path.as_ref() == SINGLE {
            return self
                .state
                .single(row, ordinal)
                .map_err(|_| Error::Inventory);
        }
        let Some(Ok(Value::MultiContents(update))) = multi.map(|obs| &obs.value) else {
            return Err(Error::Inventory);
        };
        if schema.field(MULTI, 2) != Some(("MultiContents", 31807053)) {
            return Err(Error::Declaration);
        }
        let raw = row.raw_bits.as_deref().ok_or(Error::Inventory)?;
        if vrf_decode::replicated::multi_contents(raw, row.bit_count).as_ref() != Ok(update) {
            return Err(Error::Inventory);
        }
        self.state
            .multi(row, ordinal, update)
            .map_err(|_| Error::Inventory)
    }

    pub fn rows(&self) -> u64 {
        self.state.slot_writes + self.state.single_writes + self.state.multi_writes
    }

    /// If a cast independently names the slot, require a unique occurrence
    /// there. For a heal the item must be unique across the entire inventory.
    pub fn find(
        &self,
        actor: u32,
        item: u32,
        selected: Option<u8>,
        ordinal: u64,
        at: RecordProvenance,
    ) -> Option<Slot> {
        if item == 0 || item & 1 != 0 {
            return None;
        }
        let mut result = None;
        let slots = (actor, selected.unwrap_or(0))..=(actor, selected.unwrap_or(u8::MAX));
        for (&(_, slot), history) in self.slots.range(slots) {
            let Some(link) = Timed::latest(history, ordinal, at) else {
                continue;
            };
            let binding = link.value;
            let Some(entries) = self
                .items
                .get(&(actor, binding.slot_net_guid))
                .and_then(|items| Timed::latest(items, ordinal, at))
            else {
                continue;
            };
            for (j, &(origin, id)) in entries.value.iter().enumerate() {
                if id != item {
                    continue;
                }
                if result.is_some() {
                    return None;
                }
                result = Some(Slot {
                    slot,
                    item_index: j as u8,
                    inventory_net_guid: binding.inventory_net_guid,
                    slot_net_guid: binding.slot_net_guid,
                    item_net_guid: item,
                    slot_row_ordinal: link.ordinal,
                    contents_update_ordinal: entries.ordinal,
                    contents_row_ordinal: origin,
                });
            }
        }
        result
    }
}
