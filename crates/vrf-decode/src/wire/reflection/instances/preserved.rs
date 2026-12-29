#![forbid(unsafe_code)]

//! The full payload or unparsed suffix can itself be a measured window.
//! Keep that original boundary through dispatch and all refusal paths.

use super::super::GroundEntry;
use super::{
    Decoder, Error, InstanceCall, InstanceObservation, InstanceReader, Result, Scope, matches_open,
};
use crate::wire::{
    self, ABILITIES_AND_BUFFS_COMPONENT, GameplayEffectDelta, GameplayEffectSource, Packet,
    UNPARSED_REP_LAYOUT_TAIL_FIELD_NAME as TAIL,
};
use vrf_records::{
    ActorRecord, FieldRecord, PacketSchema, UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME as WHOLE,
};

#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum PreservedValue {
    Rpc(InstanceCall),
    Ground(Vec<GroundEntry>),
    GameplayEffects {
        source: GameplayEffectSource,
        delta: Box<GameplayEffectDelta>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct PreservedWindow {
    pub bit_count: u32,
    pub tail: bool,
    pub value: PreservedValue,
}

impl Decoder {
    pub fn preserved_window(
        self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        scope: Scope,
        open: Option<&ActorRecord>,
    ) -> Option<Result<PreservedWindow>> {
        let name = row.field_name.as_deref()?;
        if !matches!(name, WHOLE | TAIL) {
            return None;
        }
        let decoded = self
            .ground_volume(schema, row, scope)
            .map(|r| r.map(PreservedValue::Ground))
            .or_else(|| {
                self.instance_call(schema, row, scope, open)
                    .map(|r| r.map(PreservedValue::Rpc))
            })
            .unwrap_or_else(|| self.preserved_effect(schema, row, scope, open, name));
        Some(decoded.map(|value| PreservedWindow {
            bit_count: row.bit_count,
            tail: name == TAIL,
            value,
        }))
    }

    fn preserved_effect(
        self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        scope: Scope,
        open: Option<&ActorRecord>,
        label: &str,
    ) -> Result<PreservedValue> {
        let source = if row.group_path.as_ref() == ABILITIES_AND_BUFFS_COMPONENT {
            GameplayEffectSource::AbilitiesAndBuffs
        } else {
            GameplayEffectSource::identify(&row.group_path, label).ok_or(Error::Declaration)?
        };
        let class = open
            .filter(|a| matches_open(a, row))
            .and_then(|a| a.class_path.as_deref());
        match wire::gameplay::decode(self.catalog(scope), schema, row, source, None, class) {
            Ok(wire::Value::GameplayEffects { source, delta }) => {
                Ok(PreservedValue::GameplayEffects { source, delta })
            }
            Err(wire::Error::Unmeasured) => Err(Error::Scope),
            Err(wire::Error::GameplayEffect(e)) => Err(Error::GameplayEffect(e)),
            _ => Err(Error::Declaration),
        }
    }
}

impl InstanceReader {
    pub fn preserved_packet(
        &mut self,
        packet: Packet<'_>,
    ) -> Result<Vec<InstanceObservation<PreservedWindow>>> {
        let decoder = self.decoder;
        let scope = self.scope;
        let mut rows = Vec::new();
        self.visit(packet, |row_index, row, live| {
            if matches!(row.field_name.as_deref(), Some(WHOLE | TAIL)) {
                let open = live.get(&(row.channel_index, row.actor_net_guid));
                if let Some(value) = decoder.preserved_window(packet.schema, row, scope, open) {
                    rows.push(InstanceObservation { row_index, value });
                }
            }
        })?;
        Ok(rows)
    }
}
