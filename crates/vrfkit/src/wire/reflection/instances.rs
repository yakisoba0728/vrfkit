//! Recover single retained calls and writes from registered instances.
//!
//! The original row has no compatible checksum. These are independently
//! supported candidates. They never overwrite the source, add route bits
//! or change transport counters. Start a fresh reader for each checkpoint.

mod calls;
mod checks;
mod preserved;
mod properties;
mod registry;
mod roles;
#[cfg(test)]
mod tests;

use super::{Decoder, Error, Scope};
use crate::reader::RecordOrder;
use crate::{ActorRecord, FieldRecord, PacketSchema, ReplayRecords};
pub use calls::{InstanceArgument, InstanceCall};
pub use preserved::{PreservedValue, PreservedWindow};
pub use properties::{InstanceBinding, InstanceProperty};
pub use registry::InstanceMethod;
pub use roles::{RoleCounts, RoleProof, RoleReader, RoleSource};
use vrf_schema::FxHashMap;

/// The source's relationship to the actor open and GUID registrations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum InstanceSource {
    Component,
    /// A static child of the actor's dynamic GroundVolume component.
    Nested,
    /// A child actor with its exact generated class on the actor open.
    Actor,
    /// A named static actor below a registered PersistentLevel.
    Level,
    /// Like Level, with a validated per-placement suffix.
    Placed,
    /// An unnamed entry on the native map-targeting group. The object
    /// registration selects its independently declared Blueprint.
    MapTargeting,
}

/// One witnessed receiver context. A level name restricts static actors.
/// Dynamic receivers instead require an exact actor class path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Instance {
    pub name: &'static str,
    pub source: InstanceSource,
    pub context: &'static str,
}

fn key(name: &str) -> &str {
    name.split_once("_UAID_").map_or(name, |v| v.0)
}

fn placed(name: &str, prefix: &str) -> bool {
    name.split_once("_UAID_").is_some_and(|(base, suffix)| {
        base == prefix
            && suffix.split_once('_').is_some_and(|(hex, number)| {
                hex.len() == 18
                    && hex
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_lowercase())
                    && number.len() == 10
                    && number.bytes().all(|b| b.is_ascii_digit())
            })
    })
}

impl Instance {
    fn new(name: &'static str, mode: &str, context: &'static str) -> Self {
        Self {
            name,
            context,
            source: match mode {
                "component" => InstanceSource::Component,
                "nested" => InstanceSource::Nested,
                "actor" => InstanceSource::Actor,
                "level" => InstanceSource::Level,
                "placed" => InstanceSource::Placed,
                "map" => InstanceSource::MapTargeting,
                _ => panic!("unknown instance route"),
            },
        }
    }

    fn matches(self, schema: PacketSchema<'_>, row: &FieldRecord, open: &ActorRecord) -> bool {
        let actor = row.actor_net_guid;
        let group = row.group_path.as_ref();
        if actor == 0
            || open.event != "open"
            || open.packet_id > row.packet_id
            || open.actor_net_guid != actor
            || open.channel_index != row.channel_index
        {
            return false;
        }
        if matches!(self.source, InstanceSource::Level | InstanceSource::Placed) {
            if actor & 1 == 0
                || open.class_path.is_some()
                || row.object_net_guid.is_some()
                || !(if self.source == InstanceSource::Placed {
                    placed(group, self.name)
                } else {
                    group == self.name
                })
            {
                return false;
            }
            let Some((name, Some(level))) = schema.guid(actor) else {
                return false;
            };
            let Some(("PersistentLevel", Some(world))) = schema.guid(level) else {
                return false;
            };
            return name == group && schema.guid(world).is_some_and(|(n, _)| n == self.context);
        }
        if actor & 1 != 0 || open.class_path.as_deref() != Some(self.context) || group != self.name
        {
            return false;
        }
        if self.source == InstanceSource::Actor {
            return row.object_net_guid.is_none();
        }
        let Some(id) = row.object_net_guid else {
            return false;
        };
        if self.source == InstanceSource::Nested {
            let Some((name, Some(parent))) = schema.guid(id) else {
                return false;
            };
            return id & 1 != 0
                && name == group
                && parent != 0
                && parent != actor
                && parent & 1 == 0
                && schema.guid(parent) == Some(("GroundVolume", Some(actor)));
        }
        let registered = if self.source == InstanceSource::MapTargeting {
            "MapTargetingState"
        } else {
            group
        };
        id != 0 && id != actor && id & 1 == 0 && schema.guid(id) == Some((registered, Some(actor)))
    }
}

/// Original row ordinal within a packet. Refusals are retained in order.
#[derive(Debug, Clone, PartialEq)]
pub struct InstanceObservation<T> {
    pub row_index: usize,
    pub value: Result<T, Error>,
}

/// Results for one packet, separate from the existing named wire routes.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct InstancePacket {
    pub calls: Vec<InstanceObservation<InstanceCall>>,
    pub properties: Vec<InstanceObservation<InstanceProperty>>,
}

/// Actor-open evidence for a single ordered stream. Feed all packets,
/// including packets with no matching fields, exactly once.
pub struct InstanceReader {
    decoder: Decoder,
    scope: Scope,
    order: RecordOrder,
    live: FxHashMap<(u32, u32), ActorRecord>,
}

impl Decoder {
    /// Start with no actor registrations. Each checkpoint is independent.
    #[must_use]
    pub fn instances(self, scope: Scope) -> InstanceReader {
        InstanceReader {
            decoder: self,
            scope,
            order: RecordOrder::default(),
            live: FxHashMap::default(),
        }
    }
}

impl InstanceReader {
    /// Opens apply to the current packet, closes after its field rows.
    /// A packet order error invalidates this reader. Row errors are local.
    pub fn packet(&mut self, packet: ReplayRecords<'_>) -> Result<InstancePacket, Error> {
        let mut out = InstancePacket::default();
        let (decoder, scope) = (self.decoder, self.scope);
        self.visit(packet, |row_index, row, live| {
            if row.compatible_checksum.is_some() {
                return;
            }
            let open = live.get(&(row.channel_index, row.actor_net_guid));
            if let Some(value) = decoder.instance_call(packet.schema, row, scope, open) {
                out.calls.push(InstanceObservation { row_index, value });
            }
            if let Some(value) = decoder.instance_property(packet.schema, row, scope, open) {
                out.properties
                    .push(InstanceObservation { row_index, value });
            }
        })?;
        Ok(out)
    }

    fn visit(
        &mut self,
        packet: ReplayRecords<'_>,
        mut read: impl FnMut(usize, &FieldRecord, &FxHashMap<(u32, u32), ActorRecord>),
    ) -> Result<(), Error> {
        self.order.record(packet).ok_or(Error::Order)?;
        for open in packet.actors.iter().filter(|a| a.event == "open") {
            let key = (open.channel_index, open.actor_net_guid);
            if self
                .live
                .get(&key)
                .is_some_and(|r| r.class_path != open.class_path)
            {
                return Err(Error::Order);
            }
            self.live.insert(key, open.clone());
        }
        for (row_index, row) in packet.fields.iter().enumerate() {
            read(row_index, row, &self.live);
        }
        for close in packet
            .actors
            .iter()
            .filter(|a| matches!(a.event, "close" | "dormant"))
        {
            self.live
                .remove(&(close.channel_index, close.actor_net_guid));
        }
        Ok(())
    }
}
