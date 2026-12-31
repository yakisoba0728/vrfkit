#![forbid(unsafe_code)]

//! Event-time identity. An agent can announce its state, or a state can
//! announce its spawned body and independently possess a drone or camera.
//! As in the upstream tracker, only a new non-null link replaces a claim.

use super::FootstepEvent;
use crate::{
    Subject,
    classes::Agent,
    counters::{declared, player},
    identity::{SPAWN_CHECKSUM, checked_guid, spawn_slot},
    roster::read_account,
};
use std::collections::BTreeMap;
use vrf_data::BuildId;
use vrf_records::{FieldRecord, FxHashMap, PacketSchema};

#[derive(Default)]
pub(super) struct Players {
    spawn: u32,
    owners: FxHashMap<u32, u32>,
    subjects: BTreeMap<u32, Subject>,
}

impl Players {
    pub fn new(build: BuildId) -> Self {
        Self {
            spawn: spawn_slot(build.version()),
            ..Self::default()
        }
    }

    pub fn track(&mut self, schema: PacketSchema<'_>, fields: &[FieldRecord]) {
        for row in fields {
            let actor = row.actor_net_guid;
            if row.object_net_guid.is_some() || actor == 0 {
                continue;
            }
            let from_agent = match row.field_name.as_deref() {
                Some("PlayerState")
                    if declared(schema, row, 14, "PlayerState", 3_964_024_390)
                        && Agent::from_character_class(&row.group_path).is_some() =>
                {
                    true
                }
                Some("Subject")
                    if declared(schema, row, 23, "Subject", 739_601_100)
                        && player(&row.group_path) =>
                {
                    if let Some(subject) = read_account(row) {
                        self.subjects.insert(actor, subject);
                    }
                    continue;
                }
                Some("SpawnedCharacter")
                    if declared(schema, row, self.spawn, "SpawnedCharacter", SPAWN_CHECKSUM)
                        && player(&row.group_path) =>
                {
                    false
                }
                Some("PossessedCharacter")
                    if declared(
                        schema,
                        row,
                        self.spawn + 1,
                        "PossessedCharacter",
                        338_293_695,
                    ) && player(&row.group_path) =>
                {
                    false
                }
                _ => continue,
            };
            let Ok(target) = checked_guid(row) else {
                continue;
            };
            if target == 0 || target == actor {
                continue;
            }
            let (character, state) = if from_agent {
                (actor, target)
            } else {
                (target, actor)
            };
            self.owners.insert(character, state);
        }
    }

    pub fn attribute(&self, event: &mut FootstepEvent) {
        let Some(state) = event.character_net_guid.and_then(|id| self.owners.get(&id)) else {
            return;
        };
        event.player_state_net_guid = Some(*state);
        event.subject = self.subjects.get(state).map(|s| s.as_str().to_owned());
    }

    pub fn assign_slots(&self, events: &mut [FootstepEvent]) {
        let slots: FxHashMap<_, _> = self.subjects.keys().copied().zip(1..=u8::MAX).collect();
        for event in events {
            event.player_slot = event
                .player_state_net_guid
                .and_then(|id| slots.get(&id).copied());
        }
    }
}
