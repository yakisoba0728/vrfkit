#![forbid(unsafe_code)]

//! Optional combat and ability companions for completed field-table packets.
//! These readers do not participate in overlay validation. A missing proof
//! leaves the original field intact, including its raw bits and provenance.

mod arrays;
mod commands;
mod properties;

use crate::wire::{Scope, reflection::Decoder};
use crate::{BuildId, MAX_TOTAL_PATH_BYTES, is_zero_padded};
use std::fmt::{self, Write};
use vrf_records::{
    ActorRecord, FieldRecord, FieldValue, FxHashMap, PacketSchema, Registry,
    UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME as WHOLE,
};

const NATIVE_MAP: &str = "/Script/ShooterGame.MapTargetingStateComponent_ClassNetCache";

/// One ordered stream of packets. Construct a fresh reader per checkpoint.
/// Component calls and unnamed properties depend on the current actor open.
pub struct Projector {
    decoder: Decoder,
    scope: Scope,
    previous: Option<u32>,
    live: FxHashMap<u32, ActorRecord>,
}

impl Projector {
    #[must_use]
    pub fn new(build: BuildId, scope: Scope) -> Self {
        Self {
            decoder: Decoder::from(build),
            scope,
            previous: None,
            live: FxHashMap::default(),
        }
    }

    /// Project only rows with a captured payload and no previous value.
    /// Opens apply before the packet's fields, closes after its final field.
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
        let Some(packet) = ids.next() else { return };
        if self.previous.is_some_and(|last| last >= packet) || ids.any(|id| id != packet) {
            // A later packet cannot restore a missing segment of the history.
            self.previous = Some(u32::MAX);
            return;
        }
        self.previous = Some(packet);
        for actor in actors.iter().filter(|a| a.event == "open") {
            if self
                .open(actor.channel_index, actor.actor_net_guid)
                .is_some_and(|prior| prior.class_path != actor.class_path)
            {
                // Conflicting opens make the receiver history ambiguous.
                self.previous = Some(u32::MAX);
                return;
            }
            self.live.insert(actor.channel_index, actor.clone());
        }
        let mut remaining = crate::wire::remaining_field_bytes(fields);
        for i in 0..fields.len() {
            let (before, rest) = fields.split_at_mut(i);
            let row = &mut rest[0];
            if !row.value.is_none() || row.raw_bits.is_none() || row.bit_count == 0 {
                continue;
            }
            let mut text = Text::new(remaining);
            if let Some(value) = self.project(registry, row, before, &mut text) {
                if let FieldValue::Str(s) = &value {
                    remaining -= s.len();
                }
                row.value = value;
            }
        }
        for actor in actors
            .iter()
            .filter(|a| matches!(a.event, "close" | "dormant"))
        {
            if self
                .open(actor.channel_index, actor.actor_net_guid)
                .is_some()
            {
                self.live.remove(&actor.channel_index);
            }
        }
    }

    fn open(&self, channel: u32, actor: u32) -> Option<&ActorRecord> {
        self.live
            .get(&channel)
            .filter(|a| actor != 0 && a.actor_net_guid == actor)
    }

    fn class<'a>(&'a self, row: &FieldRecord) -> Option<&'a str> {
        self.open(row.channel_index, row.actor_net_guid)?
            .class_path
            .as_deref()
    }

    // Dynamic subobjects here have no static GUID path or component alias.
    // The group, slot count and live member declarations remain mandatory.
    fn dynamic(schema: PacketSchema<'_>, row: &FieldRecord) -> bool {
        row.actor_net_guid & 1 == 0
            && row.object_net_guid.is_some_and(|object| {
                object != 0
                    && object != row.actor_net_guid
                    && object & 1 == 0
                    && schema.guid(object).is_none()
            })
    }

    fn project(
        &self,
        registry: &Registry,
        row: &FieldRecord,
        before: &[FieldRecord],
        text: &mut Text,
    ) -> Option<FieldValue> {
        if !is_zero_padded(row.raw_bits.as_deref()?, row.bit_count) {
            return None;
        }
        let schema = registry.packet_schema();
        match row.field_name.as_deref() {
            Some(WHOLE) => self.instance(schema, row, text),
            None if row.group_path.as_ref() == NATIVE_MAP => self.instance(schema, row, text),
            Some(
                "UpdateHalosEvent" | "Multicast Update Daggers" | "CallPlayerMovingInSlowField",
            ) => self.omitted(registry, row, text),
            None => self.alias(schema, row, text),
            Some(
                "CooldownOption"
                | "TransitionState"
                | "NetExpireTime"
                | "TimerDuration"
                | "CursorWorldLocation",
            ) => self.property(schema, row, text),
            _ => self.array(schema, row, before, text),
        }
    }
}

// Refuse oversized output while formatting, without allocating the entire
// string first. No bytes are charged for a refused projection.
struct Text {
    value: String,
    limit: usize,
}

impl Text {
    fn new(remaining: usize) -> Self {
        Self {
            value: String::new(),
            limit: remaining.min(MAX_TOTAL_PATH_BYTES),
        }
    }

    fn finish(&mut self) -> FieldValue {
        FieldValue::Str(std::mem::take(&mut self.value))
    }

    fn vector(&mut self, [x, y, z]: [f64; 3]) -> fmt::Result {
        write!(self, "[{x:?},{y:?},{z:?}]")
    }
}

impl Write for Text {
    fn write_str(&mut self, part: &str) -> fmt::Result {
        if part.len() > self.limit - self.value.len() {
            return Err(fmt::Error);
        }
        self.value.push_str(part);
        Ok(())
    }
}
