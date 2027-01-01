#![forbid(unsafe_code)]

//! Opt-in main-stream champion selections and ceremony subjects.
//!
//! Every observation represents one transmitted reference. A zero clears the
//! subject and an omitted argument emits nothing. The replay does not establish
//! award criteria, a computed MVP, a round result or a credit grant here.
//! Attributions expose replay-local references only.
//!
//! [read] enables grouped RPC capture. For a shared traversal, include
//! [Builder::requirements] so that adjacent sparse calls remain distinct.

mod source;
pub use crate::counters::Position;
use crate::{
    Subject, Team,
    counters::{Origin, Stream, declared},
    groups, projection, roster,
};
use std::collections::BTreeMap;
use vrf_decode::{Route, Routes, reflection::Decoder};
use vrf_engine::{ReplayEvent, ReplayRecords, ReplaySummary};
use vrf_records::{FieldRecord, PacketSchema};

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("incomplete or unordered recognition stream")]
    Incomplete,
    #[error("non-finite replay frame time")]
    Clock,
    #[error("unmeasured recognition layout")]
    Unsupported,
    #[error("champion selections require grouped RPC capture")]
    MissingWire,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Kind {
    NewChampion,
    AttackerChampion,
    DefenderChampion,
    AcePlayer,
    FlawlessTeam,
    SalvagingTeam,
    TeamAcingTeam,
    CloserPlayer,
    ClutchPlayer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Attribution {
    Player {
        player_state_net_guid: u32,
        subject_row_ordinal: u64,
    },
    Team {
        game_state_net_guid: u32,
        team: Team,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Observation {
    pub position: Position,
    pub kind: Kind,
    /// First physical argument of this call. Both sides of a single team
    /// update share this ordinal. Ceremony properties have no call.
    pub call_row_ordinal: Option<u64>,
    /// The transmitted reference, including explicit zero clears.
    pub subject_net_guid: u32,
    /// Absent for a clear or a reference without a unique live link.
    pub attribution: Option<Attribution>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct History {
    pub observations: Vec<Observation>,
    /// Selected rows with an invalid source, declaration or payload.
    pub refused: u64,
}

#[derive(Default)]
pub struct Builder {
    stream: Stream,
    decoder: Option<Decoder>,
    // Retain only a prior verified roster entry or a permanent conflict.
    // Account identifiers never enter the history.
    players: BTreeMap<u32, Option<(Position, Subject)>>,
    history: History,
    error: Option<Error>,
}

history!(Routes::grouped_rpcs());

impl Builder {
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        sticky!(self, {
            if let Some(branch) =
                projection::enter(&mut self.stream.branch, event, Error::Incomplete)?
            {
                self.decoder = Some(Decoder::for_branch(branch).ok_or(Error::Unsupported)?);
            }
            if let ReplayEvent::Records(rows) = event {
                self.packet(*rows, self.decoder.ok_or(Error::Incomplete)?)?;
            }
            Ok(())
        })
    }

    fn packet(&mut self, rows: ReplayRecords<'_>, decoder: Decoder) -> Result<(), Error> {
        let base = self.stream.record(rows).ok_or(Error::Incomplete)?;
        for (i, row) in rows.fields.iter().enumerate() {
            let name = row.field_name.as_deref();
            let position = Position::new(row, base + i as u64);
            if (row.handle == 23 || name == Some("Subject"))
                && groups::player_state(&row.group_path)
            {
                self.player(rows.schema, row, position);
                continue;
            }
            let (candidate, call_row_ordinal) = if row.group_path.as_ref() == source::CHAMPION {
                if !rows.wire_routes.contains(Route::DeclaredRpc)
                    || !rows.wire_routes.groups_rpc_arguments()
                    || rows.wire_values.is_none()
                {
                    return Err(Error::MissingWire);
                }
                let wire = rows.wire_at(i);
                let call = wire.map(|o| base + o.fields.start as u64);
                (
                    source::champion(&self.stream.actors, decoder, rows, i, wire),
                    call,
                )
            } else if row.handle == 15 {
                let Some(ceremony) = source::ceremony(&row.group_path) else {
                    continue;
                };
                (
                    ceremony.read(&self.stream.actors, decoder, rows.schema, row),
                    None,
                )
            } else {
                continue;
            };
            let Some((kind, subject_net_guid)) = candidate else {
                self.history.refused += 1;
                continue;
            };
            self.history.observations.push(Observation {
                position,
                kind,
                call_row_ordinal,
                subject_net_guid,
                attribution: self.attribute(rows.schema, position, kind, subject_net_guid),
            });
        }
        Ok(())
    }

    fn player(&mut self, schema: PacketSchema<'_>, row: &FieldRecord, position: Position) {
        let subject = if row.object_net_guid.is_none()
            && self.stream.actors.class_at(row) == Some(&row.group_path)
            && declared(schema, row, 23, "Subject", 739_601_100)
        {
            roster::read_account(row)
        } else {
            None
        };
        self.players
            .entry(row.actor_net_guid)
            .and_modify(|prior| {
                if prior.as_ref().map(|(_, value)| value) != subject.as_ref() {
                    *prior = None;
                }
            })
            .or_insert_with(|| subject.map(|s| (position, s)));
    }

    fn attribute(
        &self,
        schema: PacketSchema<'_>,
        position: Position,
        kind: Kind,
        id: u32,
    ) -> Option<Attribution> {
        let at = position.source;
        if id == 0 || id & 1 != 0 || id == at.actor_net_guid || Some(id) == at.object_net_guid {
            return None;
        }
        let actors = &self.stream.actors;
        if matches!(
            kind,
            Kind::FlawlessTeam | Kind::SalvagingTeam | Kind::TeamAcingTeam
        ) {
            let game = schema.guid(id)?.1?;
            let state = actors.get(game)?;
            if actors.get(id).is_some() || !state.current(at) || !source::game_state(&state.class) {
                return None;
            }
            return Some(Attribution::Team {
                game_state_net_guid: game,
                team: Team::from_component(schema, game, id)?,
            });
        }
        let (proof, subject) = self.players.get(&id)?.as_ref()?;
        if !proof.precedes(position) || !actors.get(id)?.current(at) {
            return None;
        }
        // One account claimed by two live states is ambiguous.
        if self.players.iter().any(|(&other, item)| {
            other != id
                && item.as_ref().is_some_and(|(_, s)| s == subject)
                && actors.get(other).is_some_and(|a| a.current(at))
        }) {
            return None;
        }
        Some(Attribution::Player {
            player_state_net_guid: id,
            subject_row_ordinal: proof.field_row_ordinal,
        })
    }

    pub fn finish(self, replay: &ReplaySummary) -> Result<History, Error> {
        projection::check_clock(self.error, replay, Error::Clock)?;
        if !self.stream.complete(replay, Origin::FirstWrite) {
            return Err(Error::Incomplete);
        }
        Ok(self.history)
    }
}
