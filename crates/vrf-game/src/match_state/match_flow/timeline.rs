#![forbid(unsafe_code)]

//! Common main-stream bookkeeping. Native events can arrive separately from
//! packets, so join rounds by timestamp only after traversal.
use crate::{
    GameplayKind,
    classes::Agent,
    counters::{self, Origin, Stream},
    native_event, projection,
};
use std::collections::BTreeMap;
use vrf_decode::wire::health::field_guid;
use vrf_engine::{ReplayEvent, ReplaySummary};
use vrf_records::{FieldRecord, FxHashMap, PacketSchema};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("incomplete or unordered main stream")]
    Incomplete,
    #[error("non-finite frame time")]
    Clock,
    #[error("invalid native event")]
    Native(#[from] crate::GameplayError),
    #[error("mechanics requires movement rows")]
    Movement,
}

#[derive(Default)]
pub(crate) struct Timeline {
    pub stream: Stream,
    rounds: BTreeMap<u32, Option<u32>>,
    players: FxHashMap<u32, u32>,
}

impl Timeline {
    pub fn enter(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        projection::enter(&mut self.stream.branch, event, Error::Incomplete)?;
        match event {
            ReplayEvent::ContainerEvent(e) if e.group == "roundStarted" => {
                if let Some(observation) = native_event(e)? {
                    if let GameplayKind::RoundStarted { round_number } = observation.kind {
                        self.rounds
                            .entry(observation.time_ms())
                            .and_modify(|r| {
                                if *r != Some(round_number) {
                                    *r = None
                                }
                            })
                            .or_insert(Some(round_number));
                    }
                }
            }
            ReplayEvent::Records(batch) => {
                self.stream.record(*batch).ok_or(Error::Incomplete)?;
            }
            _ => {}
        }
        Ok(())
    }

    // Advance the link at its field ordinal. An earlier RPC in the same
    // packet must see the previous owner even if this write clears it.
    pub fn observe_link(&mut self, schema: PacketSchema<'_>, row: &FieldRecord) {
        if row.field_name.as_deref() != Some("PlayerState")
            || row.object_net_guid.is_some()
            || self.stream.actors.class_at(row) != Some(&row.group_path)
            || Agent::from_character_class(&row.group_path).is_none()
        {
            return;
        }
        let pawn = row.actor_net_guid;
        if counters::declared(schema, row, 14, "PlayerState", 3_964_024_390) {
            if let Ok(state @ 1..) = field_guid(row) {
                self.players.insert(pawn, state);
                return;
            }
        }
        self.players.remove(&pawn);
    }

    pub fn class(&self, actor: u32, packet: u32) -> Option<&str> {
        let a = self.stream.actors.get(actor)?;
        (a.opened.packet <= packet && a.closed.is_none_or(|end| end.packet >= packet))
            .then_some(&a.class)
    }

    pub fn player(&self, actor: u32, packet: u32) -> Option<u32> {
        let class = self.class(actor, packet)?;
        if player_state(class) {
            return Some(actor);
        }
        let state = *self.players.get(&actor)?;
        player_state(self.class(state, packet)?).then_some(state)
    }

    pub fn pawn(&self, actor: u32, packet: u32) -> Option<u32> {
        if Agent::from_character_class(self.class(actor, packet)?).is_some() {
            return Some(actor);
        }
        crate::projection::one(
            self.players
                .keys()
                .copied()
                .filter(|&pawn| self.player(pawn, packet) == Some(actor)),
        )
    }

    pub fn round(&self, time_ms: u32) -> Option<u32> {
        *self.rounds.range(..=time_ms).next_back()?.1
    }

    pub fn check(&self, replay: &ReplaySummary, error: Option<Error>) -> Result<(), Error> {
        projection::check_clock(error, replay, Error::Clock)?;
        self.stream
            .complete(replay, Origin::FirstWrite)
            .then_some(())
            .ok_or(Error::Incomplete)
    }
}

pub(super) fn player_state(class: &str) -> bool {
    counters::player(class)
        || matches!(
            class,
            "/Script/Engine.PlayerState" | "/Script/ShooterGame.ShooterPlayerState"
        )
}
