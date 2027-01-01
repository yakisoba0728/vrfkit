#![forbid(unsafe_code)]

//! Placed (odd GUID) targets may lack a dynamic class declaration. Keep
//! the original opening even if the actor wakes on a different channel.
use std::{
    collections::btree_map::{BTreeMap, Entry},
    sync::Arc,
};
use vrf_records::{ActorRecord, FieldRecord};

struct Track {
    first: u64,
    class: Option<Arc<str>>,
    packet: u32,
    time: u32,
    event: &'static str,
    channel: u32,
}
impl Track {
    fn next(&self, row: &ActorRecord) -> bool {
        if row.packet_id < self.packet || row.time_ms < self.time {
            return false;
        }
        if row.event == "open" {
            return self.event == "dormant" && self.class == row.class_path;
        }
        let forward = matches!(
            (self.event, row.event),
            ("open", "dormant" | "close") | ("dormant", "close")
        );
        forward
            && self.channel == row.channel_index
            && (row.class_path.is_none() || row.class_path == self.class)
    }
    fn update(&mut self, row: &ActorRecord) {
        self.packet = row.packet_id;
        self.time = row.time_ms;
        self.event = row.event;
        self.channel = row.channel_index;
    }
}

#[derive(Default)]
pub(super) struct Placed(BTreeMap<u32, Option<Track>>);
impl Placed {
    pub fn observe(&mut self, first: u64, row: &ActorRecord) {
        match self.0.entry(row.actor_net_guid) {
            Entry::Vacant(slot) => {
                slot.insert((row.event == "open").then(|| Track {
                    first,
                    class: row.class_path.clone(),
                    packet: row.packet_id,
                    time: row.time_ms,
                    event: row.event,
                    channel: row.channel_index,
                }));
            }
            Entry::Occupied(slot) => {
                let prior = slot.into_mut();
                if let Some(t) = prior.as_mut().filter(|t| t.next(row)) {
                    t.update(row);
                } else {
                    *prior = None;
                }
            }
        }
    }
    pub fn receiver(&self, row: &FieldRecord) -> Option<u64> {
        let t = self.0.get(&row.actor_net_guid)?.as_ref()?;
        let same = row.packet_id == t.packet && row.time_ms == t.time;
        let active = t.event == "open" && t.packet <= row.packet_id && t.time <= row.time_ms;
        (t.channel == row.channel_index && (same || active)).then_some(t.first)
    }
    pub fn valid(&self, id: u32) -> bool {
        matches!(self.0.get(&id), Some(Some(_)))
    }
}
