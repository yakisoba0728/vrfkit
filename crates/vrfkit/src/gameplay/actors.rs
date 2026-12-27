//! Active classes for gameplay observations that require a matching actor
//! and channel. Accumulate actor rows before the fields of each packet.

use std::collections::{BTreeMap, btree_map::Entry};
use std::sync::Arc;

use super::RecordProvenance;
use crate::{ActorRecord, FieldRecord};

/// Physical actor ordinal and the two independent replay coordinates.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Stamp {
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
pub(crate) struct Actor {
    pub class: Arc<str>,
    pub opened: Stamp,
    packet: u32,
    time: u32,
    channel: u32,
    dormant: Option<Stamp>,
    pub closed: Option<Stamp>,
}

impl Actor {
    pub fn active(&self, at: RecordProvenance) -> bool {
        self.opened.by(at) && self.before_close(at.packet_id, at.time_ms)
    }

    /// The currently open channel, including observations in a closing packet.
    pub fn current(&self, at: RecordProvenance) -> bool {
        self.packet <= at.packet_id
            && self.time <= at.time_ms
            && self
                .dormant
                .is_none_or(|end| at.packet_id <= end.packet && at.time_ms <= end.time)
            && self.before_close(at.packet_id, at.time_ms)
    }

    // A close in the same packet can follow the observation.
    fn before_close(&self, packet: u32, time: u32) -> bool {
        self.closed
            .is_none_or(|end| packet <= end.packet && time <= end.time)
    }
}

#[derive(Debug, Default)]
pub(crate) struct Actors {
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
                    dormant: None,
                    closed: None,
                }));
                return;
            }
            Entry::Occupied(slot) => slot.into_mut(),
        };
        let Some(actor) = entry else { return };
        if actor.closed.is_some()
            || row.packet_id < actor.packet
            || row.time_ms < actor.time
            || actor
                .dormant
                .is_some_and(|at| row.packet_id < at.packet || row.time_ms < at.time)
            || row.class_path.as_ref().is_some_and(|c| c != &actor.class)
        {
            *entry = None;
            return;
        }
        match row.event {
            "open" if actor.dormant.is_some() && row.class_path.is_some() => {
                actor.packet = row.packet_id;
                actor.time = row.time_ms;
                actor.channel = row.channel_index;
                actor.dormant = None;
            }
            "dormant" if actor.dormant.is_none() && actor.channel == row.channel_index => {
                actor.dormant = Some(at);
            }
            "close" if actor.channel == row.channel_index => actor.closed = Some(at),
            _ => *entry = None,
        }
    }

    pub fn get(&self, guid: u32) -> Option<&Actor> {
        self.entries.get(&guid)?.as_ref()
    }

    pub fn class_at(&self, row: &FieldRecord) -> Option<&str> {
        let actor = self.get(row.actor_net_guid)?;
        (actor.channel == row.channel_index && actor.current(RecordProvenance::of(row)))
            .then_some(&actor.class)
    }

    /// Check again on completion for a later contradictory open or close.
    pub fn consistent(&self, source: RecordProvenance) -> bool {
        self.get(source.actor_net_guid)
            .is_some_and(|a| a.active(source))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gameplay::tests::declaration;

    fn event(event: &'static str, packet_id: u32, channel_index: u32) -> ActorRecord {
        ActorRecord {
            actor_net_guid: 4,
            class_path: Some("Hero".into()),
            time_ms: packet_id * 10,
            packet_id,
            channel_index,
            event,
            ..Default::default()
        }
    }

    #[test]
    fn dormant_stops_writes_until_a_same_class_wake_can_change_channel() {
        let mut actors = Actors::default();
        actors.observe(&event("open", 1, 4), |_| true);
        actors.observe(&event("dormant", 2, 4), |_| true);
        let mut field = declaration(2, 4, 10);
        field.time_ms = 20;
        assert_eq!(actors.class_at(&field), Some("Hero"));
        field.packet_id = 3;
        field.time_ms = 30;
        assert_eq!(actors.class_at(&field), None);
        actors.observe(&event("open", 3, 9), |_| true);
        assert_eq!(actors.class_at(&field), None);
        field.channel_index = 9;
        assert_eq!(actors.class_at(&field), Some("Hero"));
        actors.observe(&event("close", 3, 9), |_| true);
        assert_eq!(actors.class_at(&field), Some("Hero"));
        field.packet_id += 1;
        assert_eq!(actors.class_at(&field), None);
    }

    #[test]
    fn contradictory_lifetime_events_permanently_invalidate_the_actor() {
        for bad in [
            event("open", 3, 9),
            ActorRecord {
                time_ms: 39,
                ..event("open", 5, 4)
            },
            event("dormant", 5, 4),
            event("close", 3, 4),
            ActorRecord {
                class_path: Some("Other".into()),
                ..event("close", 5, 4)
            },
        ] {
            let mut actors = Actors::default();
            actors.observe(&event("open", 1, 4), |_| true);
            actors.observe(&event("dormant", 4, 4), |_| true);
            actors.observe(&bad, |_| true);
            actors.observe(&event("open", 6, 4), |_| true);
            assert!(actors.get(4).is_none());
        }
        for bad in [
            event("dormant", 2, 9),
            event("close", 2, 9),
            event("close", 0, 4),
        ] {
            let mut actors = Actors::default();
            actors.observe(&event("open", 1, 4), |_| true);
            actors.observe(&bad, |_| true);
            assert!(actors.get(4).is_none());
        }
    }
}
