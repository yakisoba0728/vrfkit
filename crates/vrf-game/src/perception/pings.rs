#![forbid(unsafe_code)]

//! Opt-in tactical pings and radio notifications in field order.
//!
//! UpdateHalosEvent has one optional CommActionEnum argument. The measured
//! declarations carry neither a position nor a target. A missing argument is
//! distinct from an explicit zero. No location is inferred from pawn motion.

pub use crate::support::stream::character::Error;
use crate::{RecordProvenance, classes::Agent, support::stream::character::CharacterStream};
use vrf_decode::{FVector, Route, RouteCounts, Routes, Value};
use vrf_engine::{Decoded, ReadError, ReplayEvent, ReplayReader, ReplaySummary};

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
