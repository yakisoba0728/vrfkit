#![forbid(unsafe_code)]

//! Opt-in tactical pings and radio notifications in field order.
//!
//! UpdateHalosEvent has one optional CommActionEnum argument. The measured
//! declarations carry neither a position nor a target. A missing argument is
//! distinct from an explicit zero. No location is inferred from pawn motion.

use crate::{
    GameplayKind, RecordProvenance, classes::Agent, context::Context, counters::Origin,
    native_event, projection,
};
use vrf_decode::{FVector, Route, RouteCounts, Routes, Value};
use vrf_engine::{Decoded, ReadError, ReplayEvent, ReplayReader, ReplayRecords, ReplaySummary};

#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct PingEvent {
    pub field_row_ordinal: u64,
    pub time_ms: u32,
    /// Zero-based native round, absent before the first round start.
    pub round_number: Option<u32>,
    pub packet_id: u32,
    pub channel_index: u32,
    /// Character receiving the notification.
    pub actor_net_guid: u32,
    pub agent: Option<Agent>,
    /// Replay-local pinger, when prior possession evidence agrees.
    pub player_state_net_guid: Option<u32>,
    /// Raw CommActionEnum code, without speculative labels.
    pub kind: Option<u8>,
    pub world_position: Option<FVector>,
}

impl PingEvent {
    /// Look up the pinger in a roster from the same replay. The returned
    /// subject is private and is deliberately omitted from the event itself.
    pub fn subject<'a>(&self, roster: &'a crate::Roster) -> Option<&'a crate::Subject> {
        roster.state(self.player_state_net_guid?)?.subject.as_ref()
    }
}

#[derive(Default, Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct PingReport {
    pub events: Vec<PingEvent>,
    pub coverage: RouteCounts,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("incomplete main stream or inconsistent wire observations")]
    Incomplete,
}

// Pings and zoom share the same native clock and time-scoped pawn ownership.
// Container events need not precede the packets they describe.
#[derive(Default)]
pub(crate) struct CharacterStream {
    pub context: Context,
    rounds: Vec<u32>,
    chunks: u64,
    pub counts: RouteCounts,
}

impl CharacterStream {
    pub fn observe<'a>(
        &mut self,
        event: &ReplayEvent<'a>,
        route: Route,
    ) -> Result<Option<(u64, ReplayRecords<'a>)>, Error> {
        if let Some(branch) =
            projection::enter(&mut self.context.stream.branch, event, Error::Incomplete)?
        {
            self.context.start(branch).ok_or(Error::Incomplete)?;
        }
        match event {
            ReplayEvent::ContainerEvent(c) => {
                self.chunks += 1;
                if c.group == "roundStarted" {
                    let event = native_event(c).ok().flatten().ok_or(Error::Incomplete)?;
                    let GameplayKind::RoundStarted { round_number } = event.kind else {
                        return Err(Error::Incomplete);
                    };
                    if round_number as usize != self.rounds.len()
                        || self.rounds.last().is_some_and(|&t| t >= c.time1)
                    {
                        return Err(Error::Incomplete);
                    }
                    self.rounds.push(c.time1);
                }
            }
            ReplayEvent::Records(rows) => {
                let offset = self.context.record(*rows).ok_or(Error::Incomplete)?;
                if !rows.wire_routes.contains(route) {
                    return Err(Error::Incomplete);
                }
                let mut end = 0;
                for o in rows
                    .wire_values
                    .ok_or(Error::Incomplete)?
                    .iter()
                    .filter(|o| o.route == route)
                {
                    let source = o.source(rows.fields).ok_or(Error::Incomplete)?;
                    if source.len() != 1 || o.fields.start < end {
                        return Err(Error::Incomplete);
                    }
                    end = o.fields.end;
                    self.counts.observe(source, &o.value);
                }
                return Ok(Some((offset, *rows)));
            }
            _ => {}
        }
        Ok(None)
    }

    pub fn round(&self, time_ms: u32) -> Option<u32> {
        let n = self.rounds.partition_point(|&t| t <= time_ms);
        n.checked_sub(1).map(|i| i as u32)
    }

    pub fn check(&self, replay: &ReplaySummary, route: Route) -> Result<(), Error> {
        let counts = replay.wire_counts.as_ref().ok_or(Error::Incomplete)?;
        if !self.context.stream.complete(replay, Origin::FirstWrite)
            || self.chunks != replay.event_chunks
            || !counts.routes.contains(route)
            || counts.get(route) != &self.counts
            || replay.non_finite_frame_times != 0
        {
            return Err(Error::Incomplete);
        }
        Ok(())
    }
}

#[derive(Default)]
pub struct Builder {
    stream: CharacterStream,
    events: Vec<PingEvent>,
    error: Option<Error>,
}

impl Builder {
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        sticky!(self, {
            let Some((offset, rows)) = self.stream.observe(event, Route::HaloAction)? else {
                return Ok(());
            };
            for o in rows
                .wire_values
                .unwrap_or_default()
                .iter()
                .filter(|o| o.route == Route::HaloAction)
            {
                let Ok(Value::HaloAction(kind)) = o.value else {
                    continue;
                };
                let row = &rows.fields[o.fields.start];
                self.events.push(PingEvent {
                    field_row_ordinal: offset + o.fields.start as u64,
                    time_ms: row.time_ms,
                    round_number: None,
                    packet_id: row.packet_id,
                    channel_index: row.channel_index,
                    actor_net_guid: row.actor_net_guid,
                    agent: self
                        .stream
                        .context
                        .actors()
                        .class_at(row)
                        .and_then(Agent::from_character_class),
                    player_state_net_guid: None,
                    kind,
                    world_position: None,
                });
            }
            Ok(())
        })
    }

    pub fn finish(mut self, replay: &ReplaySummary) -> Result<PingReport, Error> {
        if let Some(error) = self.error {
            return Err(error);
        }
        self.stream.check(replay, Route::HaloAction)?;
        if self.events.len() as u64 != self.stream.counts.decoded {
            return Err(Error::Incomplete);
        }
        let mut cursor = self.stream.context.cursor();
        for event in &mut self.events {
            cursor.before(event.field_row_ordinal);
            let source = RecordProvenance {
                time_ms: event.time_ms,
                packet_id: event.packet_id,
                channel_index: event.channel_index,
                actor_net_guid: event.actor_net_guid,
                object_net_guid: None,
            };
            event.player_state_net_guid = cursor.source(event.actor_net_guid, source).player();
            event.round_number = self.stream.round(event.time_ms);
        }
        Ok(PingReport {
            events: self.events,
            coverage: self.stream.counts,
        })
    }
}

pub type History = PingReport;
history!(Routes::only(&[Route::HaloAction]));
#[cfg(not(target_arch = "wasm32"))]
pub use read_path as read_pings_path;

/// Read a stable seekable source, rewinding it before traversal.
pub fn read_pings_reader(
    input: impl std::io::Read + std::io::Seek,
) -> Result<Decoded<PingReport>, ReadError<Error>> {
    let builder = Builder::default();
    ReplayReader::new(builder.requirements()).project_seek(input, builder)
}
