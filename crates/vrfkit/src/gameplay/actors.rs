//! Active classes for gameplay observations that require a matching actor
//! and channel. Accumulate actor rows before the fields of each packet.

use std::collections::{BTreeMap, btree_map::Entry};
use std::sync::Arc;

use super::RecordProvenance;
use crate::{ActorRecord, FieldRecord};

/// Physical actor ordinal and the two independent replay coordinates.
#[derive(Debug, Clone, Copy)]
pub(super) struct Stamp {
    pub ordinal: u64,
    pub packet: u32,
    pub time: u32,
}

impl Stamp {
    pub fn by(self, at: RecordProvenance) -> bool {
        self.packet <= at.packet_id && self.time <= at.time_ms
    }
}

#[derive(Debug)]
pub(super) struct Actor {
    pub class: Arc<str>,
    pub opened: Stamp,
    packet: u32,
    time: u32,
    channel: u32,
    dormant: bool,
    pub closed: Option<Stamp>,
}

impl Actor {
    pub fn active(&self, at: RecordProvenance) -> bool {
        self.opened.by(at) && self.before_close(at.packet_id, at.time_ms)
    }

    // A close in the same packet can follow the observation.
    fn before_close(&self, packet: u32, time: u32) -> bool {
        self.closed
            .is_none_or(|end| packet <= end.packet && time <= end.time)
    }
}

#[derive(Debug, Default)]
pub(super) struct Actors {
    entries: BTreeMap<u32, Option<Actor>>,
    pub rows: u64,
}

impl Actors {
    // Remember rejected GUIDs so an incompatible re-open cannot erase the
    // earlier evidence. Only a same-class wake may change the channel.
    pub fn observe(&mut self, row: &ActorRecord, accept: impl FnOnce(&str) -> bool) {
        let at = Stamp {
            ordinal: self.rows,
            packet: row.packet_id,
            time: row.time_ms,
        };
        self.rows += 1;
        let guid = row.actor_net_guid;
        if guid == 0 || guid & 1 != 0 {
            return;
        }
        let entry = match self.entries.entry(guid) {
            Entry::Vacant(slot) => {
                let class = row
                    .class_path
                    .as_ref()
                    .filter(|s| row.event == "open" && accept(s));
                slot.insert(class.map(|name| Actor {
                    class: Arc::clone(name),
                    opened: at,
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
                actor.closed = Some(at);
            }
            _ => *entry = None,
        }
    }

    pub fn get(&self, guid: u32) -> Option<&Actor> {
        self.entries.get(&guid)?.as_ref()
    }

    pub fn class_at(&self, row: &FieldRecord) -> Option<&str> {
        let actor = self.get(row.actor_net_guid)?;
        (actor.packet <= row.packet_id
            && actor.time <= row.time_ms
            && actor.channel == row.channel_index
            && actor.before_close(row.packet_id, row.time_ms))
        .then_some(&actor.class)
    }

    /// Check again on completion for a later contradictory open or close.
    pub fn consistent(&self, source: RecordProvenance) -> bool {
        self.get(source.actor_net_guid)
            .is_some_and(|a| a.active(source))
    }
}
