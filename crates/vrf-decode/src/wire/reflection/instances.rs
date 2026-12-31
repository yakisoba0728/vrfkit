#![forbid(unsafe_code)]

//! Reconcile anonymous rows with live component registrations. Each reader
//! owns one ordered stream. A close becomes effective after the last field
//! from its packet, including when an actor opens and closes together.

mod calls;
mod checks;
mod preserved;
mod properties;
mod roles;

use super::{Decoder, Delta, Error, MemberValue, Result, Scope, Value};
use crate::wire::Packet;
pub use calls::{InstanceArgument, InstanceCall};
pub use preserved::{PreservedValue, PreservedWindow};
pub use properties::InstanceProperty;
pub use roles::{RoleCounts, RoleProof, RoleReader, RoleSource};
pub use vrf_data::reflection::{Instance, InstanceBinding, InstanceMethod, InstanceSource};
use vrf_records::{ActorRecord, FieldRecord, FxHashMap, PacketSchema};

type Channel = (u32, u32);
type Actors = FxHashMap<Channel, ActorRecord>;

fn base(name: &str) -> &str {
    name.split_once("_UAID_").map_or(name, |(part, _)| part)
}

fn matches_open(open: &ActorRecord, row: &FieldRecord) -> bool {
    open.event == "open"
        && open.packet_id <= row.packet_id
        && open.channel_index == row.channel_index
        && open.actor_net_guid == row.actor_net_guid
}

fn registered(
    instance: Instance,
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    open: &ActorRecord,
) -> bool {
    matches_open(open, row) && registered_class(instance, schema, row, open.class_path.as_deref())
}

fn registered_class(
    instance: Instance,
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    class: Option<&str>,
) -> bool {
    instance.registered(
        &row.group_path,
        row.actor_net_guid,
        row.object_net_guid,
        class,
        |id| schema.guid(id),
    )
}

fn declared(schema: PacketSchema<'_>, group: &str, fields: &[(u32, &str, u32)]) -> bool {
    let owner = schema.group(group);
    fields.iter().all(|&(h, name, crc)| {
        owner
            .and_then(|g| g.get_field(h))
            .is_some_and(|f| f.name == name && f.compatible_checksum == crc)
    })
}

fn member_error(error: crate::replicated::Error) -> Error {
    match error {
        crate::replicated::Error::Scope => Error::Declaration,
        e => Error::Wire(e),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct InstanceObservation<T> {
    pub row_index: usize,
    pub value: Result<T>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct InstancePacket {
    pub calls: Vec<InstanceObservation<InstanceCall>>,
    pub properties: Vec<InstanceObservation<InstanceProperty>>,
}

pub struct InstanceReader {
    decoder: Decoder,
    scope: Scope,
    previous: Option<u32>,
    live: Actors,
}

impl Decoder {
    #[must_use]
    pub fn instances(self, scope: Scope) -> InstanceReader {
        InstanceReader {
            decoder: self,
            scope,
            previous: None,
            live: Actors::default(),
        }
    }
}

fn opening(packet: Packet<'_>) -> impl Iterator<Item = &ActorRecord> {
    packet.actors.iter().filter(|a| a.event == "open")
}

fn closing(packet: Packet<'_>) -> impl Iterator<Item = Channel> {
    packet
        .actors
        .iter()
        .filter(|a| matches!(a.event, "dormant" | "close"))
        .map(|a| (a.channel_index, a.actor_net_guid))
}

impl InstanceReader {
    fn visit(
        &mut self,
        packet: Packet<'_>,
        mut visit: impl FnMut(usize, &FieldRecord, &Actors),
    ) -> Result<()> {
        let mut ids = packet
            .fields
            .iter()
            .map(|f| f.packet_id)
            .chain(packet.actors.iter().map(|a| a.packet_id));
        let Some(id) = ids.next() else { return Ok(()) };
        if self.previous.is_some_and(|prior| id <= prior) || ids.any(|other| other != id) {
            return Err(Error::Order);
        }
        self.previous = Some(id);

        for open in opening(packet) {
            let key = (open.channel_index, open.actor_net_guid);
            if self
                .live
                .get(&key)
                .is_some_and(|prior| prior.class_path != open.class_path)
            {
                return Err(Error::Order);
            }
            self.live.insert(key, open.clone());
        }
        for (index, row) in packet.fields.iter().enumerate() {
            visit(index, row, &self.live);
        }
        for key in closing(packet) {
            self.live.remove(&key);
        }
        Ok(())
    }

    /// Individual refusals stay at the ordinal of the original evidence.
    /// Only broken packet order or actor lifetimes fail the whole packet.
    pub fn packet(&mut self, packet: Packet<'_>) -> Result<InstancePacket> {
        let decoder = self.decoder;
        let scope = self.scope;
        let mut output = InstancePacket::default();
        self.visit(packet, |row_index, row, live| {
            if row.compatible_checksum.is_some() {
                return;
            }
            let open = live.get(&(row.channel_index, row.actor_net_guid));
            if let Some(value) = decoder.instance_call(packet.schema, row, scope, open) {
                output.calls.push(InstanceObservation { row_index, value });
            }
            if let Some(value) = decoder.instance_property(packet.schema, row, scope, open) {
                output
                    .properties
                    .push(InstanceObservation { row_index, value });
            }
        })?;
        Ok(output)
    }
}
