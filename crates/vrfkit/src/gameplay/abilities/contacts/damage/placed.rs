//! Placed (odd) actor IDs have no required class path and are outside the
//! dynamic actor index. Require a compatible open on the writing channel.
use crate::{ActorRecord, FieldRecord};
use std::{
    collections::{BTreeMap, btree_map::Entry},
    sync::Arc,
};

#[derive(Default)]
pub(super) struct Placed(BTreeMap<u32, Option<EntryState>>);

struct EntryState {
    opening: u64,
    class: Option<Arc<str>>,
    packet: u32,
    time: u32,
    event: &'static str,
    channel: u32,
}

impl Placed {
    pub(super) fn observe(&mut self, ordinal: u64, row: &ActorRecord) {
        let entry = match self.0.entry(row.actor_net_guid) {
            Entry::Vacant(slot) => {
                slot.insert((row.event == "open").then(|| EntryState {
                    opening: ordinal,
                    class: row.class_path.clone(),
                    packet: row.packet_id,
                    time: row.time_ms,
                    event: row.event,
                    channel: row.channel_index,
                }));
                return;
            }
            Entry::Occupied(slot) => slot.into_mut(),
        };
        let Some(s) = entry else { return };
        let compatible = match row.event {
            "open" => s.event == "dormant" && s.class == row.class_path,
            "dormant" | "close" => {
                s.event != "close"
                    && (s.event != "dormant" || row.event == "close")
                    && s.channel == row.channel_index
                    && (row.class_path.is_none() || row.class_path == s.class)
            }
            _ => false,
        };
        if !compatible || row.packet_id < s.packet || row.time_ms < s.time {
            *entry = None;
            return;
        }
        s.event = row.event;
        s.channel = row.channel_index;
        s.packet = row.packet_id;
        s.time = row.time_ms;
    }

    pub(super) fn receiver(&self, row: &FieldRecord) -> Option<u64> {
        let s = self.0.get(&row.actor_net_guid)?.as_ref()?;
        (row.channel_index == s.channel
            && row.packet_id >= s.packet
            && row.time_ms >= s.time
            && (s.event == "open" || (row.packet_id == s.packet && row.time_ms == s.time)))
            .then_some(s.opening)
    }

    pub(super) fn valid(&self, actor: u32) -> bool {
        self.0.get(&actor).is_some_and(Option::is_some)
    }
}
