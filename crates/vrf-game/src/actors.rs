#![forbid(unsafe_code)]

//! Class-checked dynamic actors. A rejected GUID stays rejected even if a
//! later open happens to look plausible.
use crate::RecordProvenance;
use std::sync::Arc;
use vrf_records::{ActorRecord, FieldRecord, FxHashMap, FxHashSet};

#[derive(Debug, Clone, Copy)]
pub(crate) struct Stamp {
    pub ordinal: u64,
    pub packet: u32,
    pub time: u32,
}

impl Stamp {
    pub fn by(self, source: RecordProvenance) -> bool {
        self.packet <= source.packet_id && self.time <= source.time_ms
    }

    fn covers(self, source: RecordProvenance) -> bool {
        self.packet >= source.packet_id && self.time >= source.time_ms
    }
}

#[derive(Debug)]
pub(crate) struct Actor {
    pub class: Arc<str>,
    pub opened: Stamp,
    pub closed: Option<Stamp>,
    last_open: Stamp,
    sleep: Option<Stamp>,
    channel: u32,
}

impl Actor {
    pub fn active(&self, at: RecordProvenance) -> bool {
        self.opened.by(at) && self.closed.is_none_or(|end| end.covers(at))
    }

    pub fn current(&self, at: RecordProvenance) -> bool {
        self.last_open.by(at)
            && self.sleep.is_none_or(|end| end.covers(at))
            && self.closed.is_none_or(|end| end.covers(at))
    }

    pub(crate) fn class_at(&self, row: &FieldRecord) -> Option<&str> {
        (row.channel_index == self.channel && self.current(RecordProvenance::of(row)))
            .then_some(&self.class)
    }

    fn advance(&mut self, row: &ActorRecord, at: Stamp) -> bool {
        let latest = self.sleep.unwrap_or(self.last_open);
        if self.closed.is_some()
            || latest.packet > at.packet
            || latest.time > at.time
            || row
                .class_path
                .as_ref()
                .is_some_and(|path| path != &self.class)
        {
            return false;
        }
        match row.event {
            "open" if self.sleep.is_some() && row.class_path.is_some() => {
                self.last_open = at;
                self.channel = row.channel_index;
                self.sleep = None;
            }
            "close" if row.channel_index == self.channel => self.closed = Some(at),
            "dormant" if row.channel_index == self.channel && self.sleep.is_none() => {
                self.sleep = Some(at)
            }
            _ => return false,
        }
        true
    }
}

#[derive(Debug, Default)]
pub(crate) struct Actors {
    accepted: FxHashMap<u32, Actor>,
    rejected: FxHashSet<u32>,
    pub rows: u64,
}

impl Actors {
    #[inline(never)]
    pub(crate) fn observe_all(&mut self, rows: &[ActorRecord]) {
        for row in rows {
            self.observe(row, |_| true);
        }
    }

    pub fn observe(&mut self, row: &ActorRecord, accepts: impl FnOnce(&str) -> bool) {
        let at = Stamp {
            ordinal: self.rows,
            packet: row.packet_id,
            time: row.time_ms,
        };
        self.rows += 1;
        let id = row.actor_net_guid;
        if id == 0 || id % 2 != 0 || self.rejected.contains(&id) {
            return;
        }
        if let Some(actor) = self.accepted.get_mut(&id) {
            if actor.advance(row, at) {
                return;
            }
            self.accepted.remove(&id);
        } else if let Some(class) = row
            .class_path
            .as_ref()
            .filter(|c| row.event == "open" && accepts(c))
        {
            self.accepted.insert(
                id,
                Actor {
                    class: class.clone(),
                    opened: at,
                    closed: None,
                    sleep: None,
                    last_open: at,
                    channel: row.channel_index,
                },
            );
            return;
        }
        self.rejected.insert(id);
    }

    pub fn get(&self, guid: u32) -> Option<&Actor> {
        self.accepted.get(&guid)
    }

    pub fn class_at(&self, row: &FieldRecord) -> Option<&str> {
        self.get(row.actor_net_guid)?.class_at(row)
    }

    pub fn consistent(&self, source: RecordProvenance) -> bool {
        self.get(source.actor_net_guid)
            .is_some_and(|actor| actor.active(source))
    }
}
