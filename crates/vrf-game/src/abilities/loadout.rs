#![forbid(unsafe_code)]

//! Historical inventory lookup. Use the most recent slot binding and the
//! most recent contents write independently, strictly before each query.
use super::{Error, RecordProvenance, Result};
use crate::{
    InputSummary, SlotSelection,
    actors::Actors,
    groups::INVENTORY,
    inputs::{MULTI, SINGLE},
};
use smallvec::SmallVec;
use std::collections::BTreeMap;
use vrf_data::ModifierLayout;
use vrf_decode::{Observation, RouteCounts, Value};
use vrf_records::{FieldRecord, PacketSchema};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Slot {
    pub slot: u8,
    pub item_index: u8,
    pub inventory_net_guid: u32,
    pub slot_net_guid: u32,
    pub item_net_guid: u32,
    pub slot_row_ordinal: u64,
    pub contents_update_ordinal: u64,
    pub contents_row_ordinal: u64,
}

struct Entry<T> {
    time_ms: u32,
    packet: u32,
    ordinal: u64,
    data: T,
}

impl<T> Entry<T> {
    fn before(list: &[Self], limit: u64, at: RecordProvenance) -> Option<&Self> {
        let n = list.partition_point(|w| w.ordinal < limit);
        list[..n]
            .last()
            .filter(|w| w.time_ms <= at.time_ms && w.packet <= at.packet_id)
    }
    fn capture(row: &FieldRecord, ordinal: u64, data: T) -> Self {
        Self {
            time_ms: row.time_ms,
            packet: row.packet_id,
            ordinal,
            data,
        }
    }
}
type Items = SmallVec<[(u64, u32); 4]>;
#[derive(Default)]
pub(super) struct Loadout {
    current: InputSummary,
    slots: BTreeMap<(u32, u8), Vec<Entry<SlotSelection>>>,
    items: BTreeMap<(u32, u32), Vec<Entry<Items>>>,
    pub multi: RouteCounts,
}
impl Loadout {
    pub fn rows(&self) -> u64 {
        self.current.slot_writes + self.current.single_writes + self.current.multi_writes
    }

    pub fn observe(
        &mut self,
        row: &FieldRecord,
        ordinal: u64,
        schema: PacketSchema<'_>,
        actors: &Actors,
        layout: ModifierLayout,
        multi: Option<&Observation>,
    ) -> Result<()> {
        let h = row.handle;
        let name = row.field_name.as_deref();
        let path = row.group_path.as_ref();
        let last = if layout == ModifierLayout::Shifted {
            18
        } else {
            17
        };
        let expected = match path {
            INVENTORY if (2..=last).contains(&h) || name == Some("ItemSlots") => "ItemSlots",
            MULTI if h == 1 || name == Some("MultiContents") => "MultiContents",
            SINGLE if h == 0 || name == Some("Contents") => "Contents",
            _ => {
                return if multi.is_some() {
                    Err(Error::Inventory)
                } else {
                    Ok(())
                };
            }
        };
        if let Some(obs) = multi {
            if path != MULTI || obs.fields.len() != 1 {
                return Err(Error::Inventory);
            }
            self.multi.observe(std::slice::from_ref(row), &obs.value);
        }
        let actor = row.actor_net_guid;
        if !actors
            .get(actor)
            .is_some_and(|p| p.class.ends_with("_PC_C"))
        {
            return Ok(());
        }
        let object = row
            .object_net_guid
            .filter(|&o| o != actor)
            .ok_or(Error::Inventory)?;
        if actors.class_at(row).is_none()
            || name != Some(expected)
            || schema.field(path, h)
                != Some((expected, row.compatible_checksum.ok_or(Error::Declaration)?))
        {
            return Err(Error::Inventory);
        }
        if path == INVENTORY {
            if schema.guid(object) != Some(("InventoryComponent", Some(actor))) {
                return Err(Error::Inventory);
            }
            self.current
                .binding(row, ordinal, layout)
                .map_err(|_| Error::Inventory)?;
            let slot = (h - 2) as u8;
            let selected = self
                .current
                .inventory
                .lookup(actor, slot, 0)
                .ok_or(Error::Inventory)?;
            self.slots
                .entry((actor, slot))
                .or_default()
                .push(Entry::capture(row, ordinal, selected));
            return Ok(());
        }
        if path == MULTI {
            let Some(Ok(Value::MultiContents(update))) = multi.map(|v| &v.value) else {
                return Err(Error::Inventory);
            };
            if schema.field(MULTI, 2) != Some(("MultiContents", 31_807_053)) {
                return Err(Error::Declaration);
            }
            let raw = row.raw_bits.as_deref().ok_or(Error::Inventory)?;
            if vrf_decode::replicated::multi_contents(raw, row.bit_count).as_ref() != Ok(update) {
                return Err(Error::Inventory);
            }
            self.current.multi(row, ordinal, update)
        } else {
            self.current.single(row, ordinal)
        }
        .map_err(|_| Error::Inventory)?;
        let (_, items) = self
            .current
            .inventory
            .contents(actor, object)
            .ok_or(Error::Inventory)?;
        self.items
            .entry((actor, object))
            .or_default()
            .push(Entry::capture(row, ordinal, Items::from_slice(items)));
        Ok(())
    }

    pub fn find(
        &self,
        actor: u32,
        item: u32,
        selected: Option<u8>,
        ordinal: u64,
        at: RecordProvenance,
    ) -> Option<Slot> {
        if item == 0 || item % 2 != 0 {
            return None;
        }
        let min = (actor, selected.unwrap_or_default());
        let max = (actor, selected.unwrap_or(u8::MAX));
        let mut found = None;
        for (&(_, slot), writes) in self.slots.range(min..=max) {
            let Some(binding) = Entry::before(writes, ordinal, at) else {
                continue;
            };
            let s = binding.data;
            let Some(items) = self
                .items
                .get(&(actor, s.slot_net_guid))
                .and_then(|list| Entry::before(list, ordinal, at))
            else {
                continue;
            };
            for (i, &(origin, id)) in items.data.iter().enumerate() {
                if id != item {
                    continue;
                }
                if found.is_some() {
                    return None;
                }
                found = Some(Slot {
                    slot,
                    item_index: i as u8,
                    inventory_net_guid: s.inventory_net_guid,
                    slot_net_guid: s.slot_net_guid,
                    item_net_guid: item,
                    slot_row_ordinal: binding.ordinal,
                    contents_update_ordinal: items.ordinal,
                    contents_row_ordinal: origin,
                });
            }
        }
        found
    }
}
