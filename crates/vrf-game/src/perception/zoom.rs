#![forbid(unsafe_code)]

//! ADS and scope transitions from ZoomMultiplierComponent. Each successful
//! TransitionState write snapshots the latest preceding component values.
//! Unwritten levels remain absent. A transmitted -1 is preserved.

pub use crate::support::stream::character::Error;
use crate::{
    RecordProvenance, classes::Agent, counters, health::EvidenceKind,
    support::stream::character::CharacterStream,
};
use vrf_decode::{Route, RouteCounts, Routes, Value, wire::health};
use vrf_engine::{Decoded, ReadError, ReplayEvent, ReplayReader, ReplaySummary};
use vrf_records::{FieldRecord, FxHashMap, PacketSchema};

const GROUP: &str = "/Script/ShooterGame.ZoomMultiplierComponent";

#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct ZoomEvent {
    pub field_row_ordinal: u64,
    pub time_ms: u32,
    pub round_number: Option<u32>,
    pub packet_id: u32,
    pub channel_index: u32,
    /// The equippable hosting ZoomMultiplier, distinct from its wielder.
    pub actor_net_guid: u32,
    pub component_net_guid: u32,
    pub character_net_guid: Option<u32>,
    pub player_state_net_guid: Option<u32>,
    pub agent: Option<Agent>,
    pub source_zoom_level: Option<i32>,
    pub target_zoom_level: Option<i32>,
    pub target_fov: Option<f32>,
    /// Duration in seconds.
    pub total_transition_time_duration: Option<f32>,
    pub transition_state: u8,
}

#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct ZoomReport {
    pub events: Vec<ZoomEvent>,
    pub coverage: RouteCounts,
}

#[derive(Default)]
struct State {
    source: Option<i32>,
    target: Option<i32>,
    fov: Option<f32>,
    duration: Option<f32>,
}

#[derive(Default)]
pub struct Builder {
    stream: CharacterStream,
    components: FxHashMap<(u32, u32), State>,
    events: Vec<ZoomEvent>,
    error: Option<Error>,
}

impl State {
    fn write(&mut self, schema: PacketSchema<'_>, row: &FieldRecord) {
        let checked =
            |name, crc| counters::declared(schema, row, row.handle, name, crc).then_some(row);
        match row.handle {
            4 => {
                self.source =
                    checked("SourceZoomLevel", 2522443847).and_then(|r| health::field_int(r).ok())
            }
            5 => {
                self.fov =
                    checked("TargetFov", 1552272055).and_then(|r| health::field_float(r).ok())
            }
            7 => {
                self.target =
                    checked("TargetZoomLevel", 1894259017).and_then(|r| health::field_int(r).ok())
            }
            8 => {
                self.duration = checked("TotalTransitionTimeDuration", 4010079194)
                    .and_then(|r| health::field_float(r).ok())
            }
            _ => {}
        }
    }
}

impl Builder {
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        sticky!(self, {
            let Some((offset, rows)) = self.stream.observe(event, Route::ZoomTransition)? else {
                return Ok(());
            };
            let mut transitions = rows
                .wire_values
                .unwrap_or_default()
                .iter()
                .filter(|o| o.route == Route::ZoomTransition)
                .peekable();
            for (i, row) in rows.fields.iter().enumerate() {
                // Consume refusals at their own ordinal, even for a bad
                // component registration. They cannot mask later writes.
                let transition = transitions.next_if(|o| o.fields.start == i);
                if row.group_path.as_ref() != GROUP {
                    continue;
                }
                let actor = row.actor_net_guid;
                let Some(component) = row.object_net_guid else {
                    continue;
                };
                if actor == 0
                    || component == 0
                    || actor == component
                    || (actor | component) & 1 != 0
                    || rows.schema.guid(component) != Some(("ZoomMultiplier", Some(actor)))
                    || rows.schema.slot_count(GROUP) != Some(12)
                {
                    continue;
                }
                let state = self.components.entry((actor, component)).or_default();
                state.write(rows.schema, row);
                if row.handle != 10 {
                    continue;
                }
                let Some(o) = transition else {
                    continue;
                };
                let Ok(Value::ZoomCode(transition_state)) = o.value else {
                    continue;
                };
                self.events.push(ZoomEvent {
                    field_row_ordinal: offset + i as u64,
                    time_ms: row.time_ms,
                    packet_id: row.packet_id,
                    channel_index: row.channel_index,
                    actor_net_guid: actor,
                    component_net_guid: component,
                    character_net_guid: None,
                    player_state_net_guid: None,
                    agent: None,
                    round_number: None,
                    source_zoom_level: state.source,
                    target_zoom_level: state.target,
                    target_fov: state.fov,
                    total_transition_time_duration: state.duration,
                    transition_state,
                });
            }
            Ok(())
        })
    }

    pub fn finish(mut self, replay: &ReplaySummary) -> Result<ZoomReport, Error> {
        if let Some(error) = self.error {
            return Err(error);
        }
        self.stream.check(replay, Route::ZoomTransition)?;
        if self.events.len() as u64 != self.stream.counts.decoded {
            return Err(Error::Incomplete);
        }
        let mut cursor = self.stream.context.cursor();
        for event in &mut self.events {
            event.round_number = self.stream.round(event.time_ms);
            cursor.before(event.field_row_ordinal);
            let actor = event.actor_net_guid;
            let source = RecordProvenance {
                time_ms: event.time_ms,
                packet_id: event.packet_id,
                channel_index: event.channel_index,
                actor_net_guid: actor,
                object_net_guid: Some(event.component_net_guid),
            };
            if !self.stream.context.actors().consistent(source) {
                continue;
            }
            let Some((pawn, _)) = cursor.prior.reference(actor, EvidenceKind::Owner, source) else {
                continue;
            };
            let Some(character) = self
                .stream
                .context
                .actors()
                .get(pawn)
                .filter(|a| a.active(source))
            else {
                continue;
            };
            event.agent = Agent::from_character_class(&character.class);
            if event.agent.is_some() {
                event.character_net_guid = Some(pawn);
                event.player_state_net_guid = cursor.source(pawn, source).player();
            }
        }
        Ok(ZoomReport {
            events: self.events,
            coverage: self.stream.counts,
        })
    }
}

pub type History = ZoomReport;
history!(Routes::only(&[Route::ZoomTransition]));
#[cfg(not(target_arch = "wasm32"))]
pub use read_path as read_zoom_path;

pub fn read_zoom_reader(
    input: impl std::io::Read + std::io::Seek,
) -> Result<Decoded<ZoomReport>, ReadError<Error>> {
    let builder = Builder::default();
    ReplayReader::new(builder.requirements()).project_seek(input, builder)
}
