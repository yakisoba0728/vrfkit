#![forbid(unsafe_code)]

//! Main-stream ownership checks shared by the optional world, interaction
//! and physics histories. Placed actors have no dynamic class in their open.

use crate::{
    RecordProvenance,
    actors::Actors,
    counters::{self, Origin},
    projection,
};
use vrf_decode::reflection::Decoder;
use vrf_engine::{ReplayEvent, ReplayRecords, ReplaySummary};
use vrf_records::{ActorRecord, FieldRecord, FxHashMap};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("unmeasured replay build")]
    Unsupported,
    #[error("inconsistent or incomplete main-stream observations")]
    Incomplete,
    #[error("non-finite replay frame time")]
    Clock,
    #[error("missing grouped RPC capture for force applications")]
    MissingWire,
}

#[derive(Default)]
pub(crate) struct Stream {
    main: counters::Stream,
    decoder: Option<Decoder>,
    placed: Placements,
    error: Option<Error>,
}

#[derive(Clone, Copy)]
pub(crate) struct Packet<'a> {
    pub rows: ReplayRecords<'a>,
    pub base: u64,
    pub decoder: Decoder,
    actors: &'a Actors,
    placed: &'a Placements,
}

#[derive(Default)]
struct Placements {
    // Keep both lookups bounded by the live channel count. The referenced
    // target of a hold need not be on the user's channel.
    by_actor: FxHashMap<u32, (u32, u32)>,
    by_channel: FxHashMap<u32, u32>,
}

impl Placements {
    fn advance(&mut self, actor: &ActorRecord) {
        let channel = actor.channel_index;
        let id = actor.actor_net_guid;
        if actor.event == "open" {
            if let Some(old) = self.by_channel.remove(&channel) {
                self.by_actor.remove(&old);
            }
            if id > 1 && id & 1 != 0 && actor.class_path.is_none() {
                if let Some((old, _)) = self.by_actor.insert(id, (channel, actor.time_ms)) {
                    self.by_channel.remove(&old);
                }
                self.by_channel.insert(channel, id);
            }
        } else if matches!(actor.event, "close" | "dormant")
            && self.by_channel.get(&channel) == Some(&id)
        {
            self.by_channel.remove(&channel);
            self.by_actor.remove(&id);
        }
    }
}

impl Stream {
    pub fn observe(
        &mut self,
        event: &ReplayEvent<'_>,
        visit: impl FnOnce(Packet<'_>) -> Result<(), Error>,
    ) -> Result<(), Error> {
        sticky!(self, {
            if let Some(branch) =
                projection::enter(&mut self.main.branch, event, Error::Incomplete)?
            {
                self.decoder = Some(Decoder::for_branch(branch).ok_or(Error::Unsupported)?);
            }
            let ReplayEvent::Records(rows) = event else {
                return Ok(());
            };
            let base = self.main.record(*rows).ok_or(Error::Incomplete)?;
            visit(Packet {
                rows: *rows,
                base,
                decoder: self.decoder.ok_or(Error::Incomplete)?,
                actors: &self.main.actors,
                placed: &self.placed,
            })?;
            // Honor close/reopen order when a packet recycles a channel.
            for actor in rows.actors {
                self.placed.advance(actor);
            }
            Ok(())
        })
    }

    pub fn finish(self, replay: &ReplaySummary) -> Result<(), Error> {
        projection::check_clock(self.error, replay, Error::Clock)?;
        self.main
            .complete(replay, Origin::FirstWrite)
            .then_some(())
            .ok_or(Error::Incomplete)
    }
}

impl Packet<'_> {
    pub fn actor(self, row: &FieldRecord) -> bool {
        row.object_net_guid.is_none() && self.actors.class_at(row) == Some(&row.group_path)
    }

    pub fn placed(self, row: &FieldRecord) -> bool {
        self.placed_channel(row.actor_net_guid, row.time_ms) == Some(row.channel_index)
    }

    fn placed_channel(self, id: u32, time: u32) -> Option<u32> {
        if id <= 1 || id & 1 == 0 {
            return None;
        }
        // Field and actor tables have no common ordinal. An opening or a
        // final bunch may both supply fields in the actor's boundary packet.
        if let Some(open) = self
            .rows
            .actors
            .iter()
            .rfind(|a| a.actor_net_guid == id && a.event == "open")
        {
            return (open.class_path.is_none() && open.time_ms <= time)
                .then_some(open.channel_index);
        }
        let &(channel, opened) = self.placed.by_actor.get(&id)?;
        (opened <= time).then_some(channel)
    }

    pub fn component(self, row: &FieldRecord, label: &str) -> bool {
        let Some(id) = row.object_net_guid else {
            return false;
        };
        let actor = row.actor_net_guid;
        (self.actors.class_at(row).is_some() || self.placed(row))
            && id != 0
            && id != actor
            && (id ^ actor) & 1 == 0
            && self.rows.schema.guid(id) == Some((label, Some(actor)))
    }

    /// Resolve a referenced component independently of the receiving actor.
    pub fn owner(self, row: &FieldRecord, id: u32, label: &str) -> Option<u32> {
        let (name, Some(owner)) = self.rows.schema.guid(id)? else {
            return None;
        };
        (name == label
            && id != 0
            && id != owner
            && (id ^ owner) & 1 == 0
            && owner != row.actor_net_guid
            && (self.placed_channel(owner, row.time_ms).is_some()
                || self.actors.get(owner)?.current(RecordProvenance::of(row))))
        .then_some(owner)
    }
}
