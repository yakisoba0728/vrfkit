#![forbid(unsafe_code)]

//! Join prior owner and inventory evidence in field order, even within a tick.
use super::{Owner, Position, Receiver, Respawn, Write};
use crate::{
    actors::Actors,
    classes::Agent,
    counters::declared,
    groups::{INVENTORY, player_state},
    health::{Evidence, EvidenceKind, Prior},
    identity::spawn_slot,
    projection::one,
};
use std::collections::BTreeSet;
use vrf_decode::wire::health::field_int;
use vrf_records::{FieldRecord, FxHashMap, PacketSchema};

#[derive(Default)]
pub(super) struct Links {
    bindings: Vec<Evidence>,
    respawns: Vec<(Position, Option<i32>)>,
}

impl Links {
    pub(super) fn capture(
        &mut self,
        actors: &Actors,
        version: &str,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        ordinal: u64,
    ) {
        if row.group_path.as_ref() == INVENTORY {
            let slot = if version >= "13.09" { 25 } else { 24 };
            if row.handle == slot || row.field_name.as_deref() == Some("RespawnNumber") {
                // A selected but malformed write masks the previous respawn.
                let number = inventory_number(actors, schema, row, slot);
                self.respawns.push((Position::new(row, ordinal), number));
            }
        } else if row.object_net_guid.is_none() {
            let select = |kind, class: &str| match kind {
                EvidenceKind::Owner => true,
                EvidenceKind::PlayerState => Agent::from_character_class(class).is_some(),
                EvidenceKind::SpawnedCharacter => player_state(class),
                _ => false,
            };
            if let Some(write) =
                Evidence::capture(actors, spawn_slot(version), row, schema, ordinal, select)
            {
                self.bindings.push(write);
            }
        }
    }

    pub(super) fn join(&self, actors: &Actors, writes: &mut [Write]) {
        let mut prior = Prior::new(actors);
        let mut states = BTreeSet::new();
        let mut inventory = FxHashMap::default();
        let mut bindings = self.bindings.iter().peekable();
        let mut respawns = self.respawns.iter().peekable();
        for write in writes {
            let at = write.position.source;
            let ordinal = write.position.field_row_ordinal;
            while let Some(e) = bindings.next_if(|e| e.row_ordinal < ordinal) {
                let id = e.source.actor_net_guid;
                if e.kind == EvidenceKind::Owner
                    && actors.get(id).is_some_and(|a| player_state(&a.class))
                {
                    states.insert(id);
                }
                prior.insert(e);
            }
            while let Some(&(position, number)) =
                respawns.next_if(|(p, _)| p.field_row_ordinal < ordinal)
            {
                inventory.insert(
                    position.source.actor_net_guid,
                    number.map(|number| Respawn { position, number }),
                );
            }
            if !actors.consistent(at) {
                continue;
            }
            let owner = |id| prior.reference(id, EvidenceKind::Owner, at);
            let Some((id, field_row_ordinal)) = owner(at.actor_net_guid) else {
                continue;
            };
            if id == at.actor_net_guid {
                continue;
            }
            write.owner = Some(Owner {
                net_guid: id,
                field_row_ordinal,
            });
            if id == 0 {
                continue;
            }
            let character = if write.receiver == Receiver::OwnerExclusivePlayerInfo {
                // The info actor and a unique PlayerState share a controller.
                let Some(state) = one(states.iter().copied().filter(|&state| {
                    state != id
                        && actors.get(state).is_some_and(|a| a.active(at))
                        && owner(state).is_some_and(|(controller, _)| controller == id)
                })) else {
                    continue;
                };
                write.player_state_net_guid = Some(state);
                let Some((pawn, _)) = prior.reference(state, EvidenceKind::SpawnedCharacter, at)
                else {
                    continue;
                };
                if prior
                    .body(pawn, at)
                    .is_none_or(|b| b.player_state_net_guid != state)
                {
                    continue;
                }
                pawn
            } else {
                // An item may belong to a pickup or another item. Only a
                // direct character owner supplies inventory context.
                if !actors.get(id).is_some_and(|a| {
                    a.active(at) && Agent::from_character_class(&a.class).is_some()
                }) {
                    continue;
                }
                write.player_state_net_guid = prior.body(id, at).map(|b| b.player_state_net_guid);
                id
            };
            write.character_net_guid = Some(character);
            write.respawn = inventory
                .get(&character)
                .copied()
                .flatten()
                .filter(|r| r.position.precedes(write.position));
        }
    }
}

fn inventory_number(
    actors: &Actors,
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    slot: u32,
) -> Option<i32> {
    Agent::from_character_class(actors.class_at(row)?)?;
    let id = row.object_net_guid?;
    if id == 0
        || id == row.actor_net_guid
        || id & 1 != 0
        || schema.guid(id) != Some(("InventoryComponent", Some(row.actor_net_guid)))
        || !matches!(
            (slot, schema.slot_count(INVENTORY)),
            (24, Some(32 | 33)) | (25, Some(34))
        )
        || !declared(schema, row, slot, "RespawnNumber", 1_835_148_649)
    {
        return None;
    }
    field_int(row).ok().filter(|&n| n >= 0)
}
