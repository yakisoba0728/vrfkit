//! Active classes for gameplay observations that require a matching actor
//! and channel. Accumulate actor rows before the fields of each packet.

use std::collections::{BTreeMap, btree_map::Entry};
use std::sync::Arc;

use super::RecordProvenance;
use crate::{ActorRecord, FieldRecord};

#[derive(Debug)]
struct Actor {
    class: Arc<str>,
    packet: u32,
    time: u32,
    channel: u32,
    dormant: bool,
    closed: Option<(u32, u32)>,
}

impl Actor {
    // A close in the same packet can follow the observation.
    fn before_close(&self, packet: u32, time: u32) -> bool {
        self.closed
            .is_none_or(|(end, ms)| packet <= end && time <= ms)
    }
}

#[derive(Debug, Default)]
pub(super) struct Actors(BTreeMap<u32, Option<Actor>>);

impl Actors {
    // Remember rejected GUIDs so an incompatible re-open cannot erase the
    // earlier evidence. Only a same-class wake may change the channel.
    pub fn observe(&mut self, row: &ActorRecord, accept: impl FnOnce(&str) -> bool) {
        let guid = row.actor_net_guid;
        if guid == 0 || guid & 1 != 0 {
            return;
        }
        let entry = match self.0.entry(guid) {
            Entry::Vacant(slot) => {
                let class = row
                    .class_path
                    .as_ref()
                    .filter(|s| row.event == "open" && accept(s));
                slot.insert(class.map(|name| Actor {
                    class: Arc::clone(name),
                    packet: row.packet_id,
                    time: row.time_ms,
                    channel: row.channel_index,
                    dormant: false,
                    closed: None,
                }));
                return;
            }
            Entry::Occupied(slot) => slot.into_mut(),
        };
        let Some(actor) = entry else { return };
        match row.event {
            "dormant" if actor.closed.is_none() => actor.dormant = true,
            "open"
                if actor.dormant
                    && actor.closed.is_none()
                    && row.class_path.as_ref() == Some(&actor.class)
                    && actor.packet <= row.packet_id
                    && actor.time <= row.time_ms =>
            {
                actor.packet = row.packet_id;
                actor.time = row.time_ms;
                actor.channel = row.channel_index;
                actor.dormant = false;
            }
            "close" if actor.closed.is_none() && actor.channel == row.channel_index => {
                actor.closed = Some((row.packet_id, row.time_ms));
            }
            _ => *entry = None,
        }
    }

    pub fn class_at(&self, row: &FieldRecord) -> Option<&str> {
        let actor = self.0.get(&row.actor_net_guid)?.as_ref()?;
        (actor.packet <= row.packet_id
            && actor.time <= row.time_ms
            && actor.channel == row.channel_index
            && actor.before_close(row.packet_id, row.time_ms))
        .then_some(&actor.class)
    }

    /// Check again on completion for a later contradictory open or close.
    pub fn consistent(&self, source: RecordProvenance) -> bool {
        self.0
            .get(&source.actor_net_guid)
            .and_then(Option::as_ref)
            .is_some_and(|actor| actor.before_close(source.packet_id, source.time_ms))
    }
}
