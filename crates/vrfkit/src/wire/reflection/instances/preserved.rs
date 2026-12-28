//! One observation per primary unresolved block or RepLayout tail.
//! Extracted children, chained entries and named calls are outside the
//! transport skip total. This query requires no capture routes.

use super::super::{GroundEntry, table::VERSIONS};
use super::{Decoder, Error, InstanceCall, InstanceObservation, InstanceReader, Scope};
use crate::UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME as WHOLE;
use crate::wire::{
    ABILITIES_AND_BUFFS_COMPONENT, Error as WireError, GameplayEffectDelta, GameplayEffectSource,
    UNPARSED_REP_LAYOUT_TAIL_FIELD_NAME as TAIL, Value, declarations::gameplay,
};
use crate::{ActorRecord, FieldRecord, PacketSchema, ReplayRecords};

/// The complete contents of a retained primary transport window.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum PreservedValue {
    Rpc(InstanceCall),
    Ground(Vec<GroundEntry>),
    GameplayEffects {
        source: GameplayEffectSource,
        delta: Box<GameplayEffectDelta>,
    },
}

/// Use the primary bit count exactly once, including any ClassNetCache
/// prefix. The transport counter itself is unaffected by this query.
#[derive(Debug, Clone, PartialEq)]
pub struct PreservedWindow {
    pub bit_count: u32,
    pub tail: bool,
    pub value: PreservedValue,
}

impl Decoder {
    /// Inspect an original retained row without joining additive children.
    /// Unknown receivers of a retained window are explicit refusals.
    /// Supply the current actor open for instance calls and wall traps.
    pub fn preserved_window(
        self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        scope: Scope,
        open: Option<&ActorRecord>,
    ) -> Option<Result<PreservedWindow, Error>> {
        let tail = match row.field_name.as_deref()? {
            WHOLE => false,
            TAIL => true,
            _ => return None,
        };
        let value = if let Some(ground) = self.ground_volume(schema, row, scope) {
            ground.map(PreservedValue::Ground)
        } else if let Some(call) = self.instance_call(schema, row, scope, open) {
            call.map(PreservedValue::Rpc)
        } else {
            self.preserved_effect(schema, row, scope, open)
        };
        Some(value.map(|value| PreservedWindow {
            bit_count: row.bit_count,
            tail,
            value,
        }))
    }

    fn preserved_effect(
        self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        scope: Scope,
        open: Option<&ActorRecord>,
    ) -> Result<PreservedValue, Error> {
        let source = if row.group_path.as_ref() == ABILITIES_AND_BUFFS_COMPONENT {
            GameplayEffectSource::AbilitiesAndBuffs
        } else {
            GameplayEffectSource::identify(row).ok_or(Error::Declaration)?
        };
        let trap_class = open
            .filter(|a| {
                a.event == "open"
                    && a.actor_net_guid == row.actor_net_guid
                    && a.channel_index == row.channel_index
                    && a.packet_id <= row.packet_id
            })
            .and_then(|a| a.class_path.as_deref());
        let layout = gameplay::Layout::new(VERSIONS[usize::from(self.version)]);
        match layout.decode(schema.0, scope, row, source, None, trap_class) {
            Ok(Value::GameplayEffects { source, delta }) => {
                Ok(PreservedValue::GameplayEffects { source, delta })
            }
            Err(WireError::GameplayEffect(e)) => Err(e.into()),
            Err(WireError::Unmeasured) => Err(Error::Scope),
            _ => Err(Error::Declaration),
        }
    }
}

impl InstanceReader {
    /// Decode primary transport windows in source order. Feed this reader
    /// once per packet. Use a separate reader for [Self::packet] if both
    /// sets of projections are needed. A fresh reader starts each checkpoint.
    pub fn preserved_packet(
        &mut self,
        packet: ReplayRecords<'_>,
    ) -> Result<Vec<InstanceObservation<PreservedWindow>>, Error> {
        let (decoder, scope) = (self.decoder, self.scope);
        let mut windows = Vec::new();
        self.visit(packet, |row_index, row, live| {
            if !matches!(row.field_name.as_deref(), Some(WHOLE | TAIL)) {
                return;
            }
            let open = live.get(&(row.channel_index, row.actor_net_guid));
            if let Some(value) = decoder.preserved_window(packet.schema, row, scope, open) {
                windows.push(InstanceObservation { row_index, value });
            }
        })?;
        Ok(windows)
    }
}
