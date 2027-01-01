#![forbid(unsafe_code)]

//! Main-stream body proof shared with melee. The prior declaration is useful
//! only while both actors, their channels and the live schema still agree.

use super::stream::saved::Error;
use crate::{
    ActorReference, GameplayKind, IdentityError, IdentityResolution, MainIdentityTimeline,
    RecordProvenance, actors::Actors, identity::spawn_slot, native_event,
};
use vrf_data::{BuildId, Scope, client};
use vrf_engine::{ReplayEvent, ReplayRecords};
use vrf_records::FieldRecord;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Link {
    pub player: u32,
    pub body_open: u32,
    pub state_open: u32,
    pub spawn: u32,
}

#[derive(Default)]
pub(crate) struct Players {
    build: Option<BuildId>,
    timeline: MainIdentityTimeline,
    pub error: Option<IdentityError>,
    rounds: Vec<(u32, u32)>,
}

impl Players {
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        match event {
            ReplayEvent::Metadata(meta) => {
                self.build = BuildId::for_branch(&meta.header.replay_version.branch);
            }
            ReplayEvent::ContainerEvent(c) if c.group == "roundStarted" => {
                let event = native_event(c).ok().flatten().ok_or(Error::Round)?;
                let GameplayKind::RoundStarted { round_number } = event.kind else {
                    return Err(Error::Round);
                };
                if self.rounds.last().is_some_and(|&(ms, _)| ms >= c.time1) {
                    return Err(Error::Round);
                }
                self.rounds.push((c.time1, round_number));
            }
            ReplayEvent::Records(rows) if self.error.is_none() => {
                // Some modes have an unsupported player-state declaration.
                // Keep their physical observations and disable all later joins.
                self.error = self.timeline.observe_records(rows).err();
            }
            _ => {}
        }
        Ok(())
    }

    pub fn starts_seen(&self) -> usize {
        self.rounds.len()
    }

    // Native event chunks can arrive after the packets they describe.
    pub fn round(&self, time_ms: u32) -> Option<(u32, u32)> {
        let end = self.rounds.partition_point(|&(ms, _)| ms <= time_ms);
        self.rounds[..end].last().copied()
    }

    pub fn link(
        &self,
        actors: &Actors,
        rows: ReplayRecords<'_>,
        row: &FieldRecord,
        character: u32,
    ) -> Option<Link> {
        let build = self.build?;
        let IdentityResolution::Resolved(id) = self.timeline.resolve_before_packet(
            ActorReference {
                net_guid: character,
            },
            row.packet_id,
        ) else {
            return None;
        };
        let state = id.player_state_net_guid;
        let body = id.character_open;
        let player = id.player_state_open;
        let class = body.class_path.as_deref()?;
        let spawn = id.declaration;
        let at = RecordProvenance::of(row);
        let groups = client::body(class)?.groups;
        if (row.actor_net_guid == character
            && (row.channel_index != body.channel_index || actors.class_at(row) != Some(class)))
            || spawn.channel_index != player.channel_index
            || player.class_path.as_deref() != Some(&spawn.group_path)
            || actors.class_at(spawn) != Some(&spawn.group_path)
            || !actors.get(state)?.current(at)
            || !actors.get(character)?.current(at)
            || spawn.handle != spawn_slot(build.version())
            || rows.schema.declaration(spawn).is_none()
            || !groups.opens.contains(build, Scope::Main)
            || !groups.registered(build, Scope::Main, rows.schema.slot_count(class), |slot| {
                rows.schema.field(class, slot)
            })
        {
            return None;
        }
        // resolve_before_packet deliberately excludes changes in this packet.
        // Reject simultaneous writes instead of guessing bunch order.
        if rows.actors.iter().any(|a| {
            a.actor_net_guid == character
                || a.actor_net_guid == state
                || a.channel_index == player.channel_index
                || a.channel_index == body.channel_index
        }) || rows.fields.iter().any(|f| {
            f.field_name.as_deref() == Some("SpawnedCharacter")
                && (f.actor_net_guid == state || f.value_i64() == Some(character.into()))
        }) {
            return None;
        }
        Some(Link {
            player: state,
            body_open: body.packet_id,
            state_open: player.packet_id,
            spawn: spawn.packet_id,
        })
    }
}
