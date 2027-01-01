#![forbid(unsafe_code)]

//! Table-only companions for economy, inventory, round and map evidence.
//! Resolve declarations after the last block, while retaining the original
//! byte windows and physical row ordering. Each checkpoint is a new stream.

mod arrays;
mod json;
mod world;

use crate::BuildId;
use crate::wire::{Scope, reflection::Decoder};
use json::Budget;
use vrf_records::{ActorRecord, FieldRecord, FxHashMap, Registry};

/// Live receivers for one ordered table stream. A packet can open an actor,
/// send its final fields and close it again, in that order.
pub struct Projector {
    decoder: Decoder,
    scope: Scope,
    live: FxHashMap<(u32, u32), ActorRecord>,
    last: Option<u32>,
}

impl Projector {
    #[must_use]
    pub fn new(build: BuildId, scope: Scope) -> Self {
        Self {
            decoder: build.into(),
            scope,
            live: FxHashMap::default(),
            last: None,
        }
    }

    /// Call once per packet, including actor-only packets. Broken ordering
    /// invalidates the lifetime evidence for the remainder of the stream.
    pub fn packet(
        &mut self,
        registry: &Registry,
        actors: &[ActorRecord],
        fields: &mut [FieldRecord],
    ) {
        let mut ids = fields
            .iter()
            .map(|r| r.packet_id)
            .chain(actors.iter().map(|a| a.packet_id));
        let Some(id) = ids.next() else { return };
        if self.last.is_some_and(|prior| id <= prior) || ids.any(|other| other != id) {
            self.last = Some(u32::MAX);
            return;
        }
        self.last = Some(id);
        for open in actors.iter().filter(|a| a.event == "open") {
            let key = (open.channel_index, open.actor_net_guid);
            if self
                .live
                .get(&key)
                .is_some_and(|old| old.class_path != open.class_path)
            {
                self.last = Some(u32::MAX);
                return;
            }
            self.live.insert(key, open.clone());
        }

        let schema = registry.packet_schema();
        let mut budget = Budget::new(fields);
        for i in 0..fields.len() {
            let (before, rest) = fields.split_at_mut(i);
            let row = &mut rest[0];
            if !row.value.is_none() || row.raw_bits.is_none() {
                continue;
            }
            let value = match row.compatible_checksum {
                Some(crc) if arrays::candidate(crc) => self.array(schema, row, before, &mut budget),
                Some(2716306929) if self.scope == Scope::Checkpoint => self.banner(schema, row),
                None => self.world(registry, row, &mut budget),
                _ => None,
            };
            if let Some(value) = value {
                row.value = value;
            }
        }

        for close in actors
            .iter()
            .filter(|a| matches!(a.event, "close" | "dormant"))
        {
            self.live
                .remove(&(close.channel_index, close.actor_net_guid));
        }
    }

    fn open(&self, row: &FieldRecord) -> Option<&ActorRecord> {
        self.live.get(&(row.channel_index, row.actor_net_guid))
    }

    fn actor(&self, row: &FieldRecord) -> Option<()> {
        let class = row
            .group_path
            .strip_suffix("_ClassNetCache")
            .unwrap_or(&row.group_path);
        (row.actor_net_guid != 0
            && row.actor_net_guid & 1 == 0
            && row.object_net_guid.is_none()
            && self.open(row)?.class_path.as_deref() == Some(class))
        .then_some(())
    }
}
