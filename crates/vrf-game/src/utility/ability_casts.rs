#![forbid(unsafe_code)]

//! First sightings of casts in main-stream write order.
//!
//! Only the current sparse array per component and the distinct casts are
//! retained. For effect histories, targets and loadout proofs use
//! [crate::abilities]. Read [Builder::events] after each observation to
//! consume new casts incrementally. They are provisional until finish.

use crate::{
    counters::{self, Origin, Stream},
    projection,
};
use vrf_base::Cursor;
use vrf_decode::{
    FVector, Routes,
    replicated::value::{self, Kind, Value},
};
use vrf_engine::{Decoded, ReadError, ReplayEvent, ReplayReader, ReplaySummary};
use vrf_records::{FieldRecord, FxHashMap, FxHashSet, PacketSchema};

const GROUP: &str =
    "/Game/Characters/_Core/Comp_AbilityStatisticsReplicator.Comp_AbilityStatisticsReplicator_C";
const ROOT: &str = "AbilityCastsThisRound";

#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct AbilityCastEvent {
    /// Ordinal of the enclosing array write.
    pub field_row_ordinal: u64,
    pub time_ms: u32,
    pub packet_id: u32,
    pub channel_index: u32,
    pub actor_net_guid: u32,
    pub component_net_guid: u32,
    pub position: u8,
    pub round_number: u32,
    pub slot: u8,
    pub round_phase: u8,
    /// Signed CastTime offset in milliseconds, not replay time.
    pub cast_time_ms: i64,
    pub cast_location: FVector,
}

#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct AbilityCastReport {
    pub events: Vec<AbilityCastEvent>,
    pub updates: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("incomplete ability cast stream")]
    Incomplete,
    #[error("invalid ability cast component or declaration")]
    Declaration,
    #[error("malformed ability cast array or missing baseline")]
    Window,
}

#[derive(Clone, Copy, Default)]
struct Cast {
    slot: Option<u8>,
    round: Option<u32>,
    phase: Option<u8>,
    time: Option<i64>,
    location: Option<FVector>,
}

#[derive(Hash, PartialEq, Eq)]
struct Key {
    actor: u32,
    round: u32,
    slot: u8,
    time: i64,
    location: [u64; 3],
}

fn packed(bits: &mut Cursor<'_>) -> Result<u32, Error> {
    bits.read_minimal_int_packed()
        .ok()
        .flatten()
        .ok_or(Error::Window)
}

// Read only the top-level identity members. Nested effects and locations
// have independent handle spaces and are skipped by their declared width.
impl Cast {
    fn update(&mut self, schema: PacketSchema<'_>, bits: &mut Cursor<'_>) -> Result<(), Error> {
        let mut last = 0;
        loop {
            let code = packed(bits)?;
            if code == 0 {
                break;
            }
            let handle = code - 1;
            let width = packed(bits)?;
            if handle <= last || width == 0 {
                return Err(Error::Window);
            }
            last = handle;
            let member = bits.sub_reader(width.into()).map_err(|_| Error::Window)?;
            let (name, crc, kind) = match handle {
                4 => (
                    "Slot_12_22D571914FAFD5F0EBD400B7E2F28B36",
                    4228208913,
                    Kind::Code(8),
                ),
                5 => (
                    "Round_22_905E6CC0448D2C6270A94C9690101E49",
                    2136933654,
                    Kind::I32,
                ),
                6 => (
                    "RoundPhase_25_84478C0047988409FEEC9E95C15DFB02",
                    2267879547,
                    Kind::Code(8),
                ),
                7 => (
                    "CastTime_4_5AE288704801A9B74D6D159DFC2BD147",
                    3411988874,
                    Kind::F32,
                ),
                8 => (
                    "CastLocation_21_61F4B6BC47A10FE8CD34D29141FC9B88",
                    2086392256,
                    Kind::Vector,
                ),
                3 | 9 | 12 | 13 => continue,
                _ => return Err(Error::Window),
            };
            if schema.field(GROUP, handle) != Some((name, crc)) {
                return Err(Error::Declaration);
            }
            match value::read(member, kind).map_err(|_| Error::Window)? {
                Value::Code(slot) if handle == 4 => self.slot = Some(slot),
                Value::I32(round) => {
                    self.round = Some(round.try_into().map_err(|_| Error::Window)?)
                }
                Value::Code(phase) => self.phase = Some(phase),
                Value::F32(seconds) => {
                    let ms = (f64::from(seconds) * 1000.).round_ties_even();
                    if !(-f64::from(u32::MAX)..=f64::from(u32::MAX)).contains(&ms) {
                        return Err(Error::Window);
                    }
                    self.time = Some(ms as i64);
                }
                Value::Vector(v) => self.location = Some(v),
                _ => return Err(Error::Window),
            }
        }
        if last == 0 {
            return Err(Error::Window);
        }
        Ok(())
    }
}

#[derive(Default)]
pub struct Builder {
    stream: Stream,
    components: FxHashMap<(u32, u32), Vec<Cast>>,
    seen: FxHashSet<Key>,
    report: AbilityCastReport,
    error: Option<Error>,
}

impl Builder {
    pub fn events(&self) -> &[AbilityCastEvent] {
        &self.report.events
    }

    fn array(
        &mut self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        ordinal: u64,
    ) -> Result<(), Error> {
        let actor = row.actor_net_guid;
        let component = row.object_net_guid.ok_or(Error::Declaration)?;
        if !counters::declared(schema, row, 2, ROOT, 576266545)
            || schema.slot_count(GROUP) != Some(25)
            || !row.value.is_none()
            || component == 0
            || component == actor
            || component & 1 != 0
            || schema.guid(component) != Some(("Comp_AbilityStatisticsReplicator", Some(actor)))
            || !self
                .stream
                .actors
                .class_at(row)
                .is_some_and(|s| s.ends_with("_PC_C"))
        {
            return Err(Error::Declaration);
        }
        let raw = row.raw_bits.as_deref().ok_or(Error::Window)?;
        let mut bits =
            Cursor::with_bit_len(raw, row.bit_count.into()).map_err(|_| Error::Window)?;
        if !bits.matches_remaining(raw, row.bit_count.into()) {
            return Err(Error::Window);
        }
        let bound = packed(&mut bits)? as usize;
        if bound > 16 {
            return Err(Error::Window);
        }
        let slots = self.components.entry((actor, component)).or_default();
        slots.truncate(bound);
        let mut last = 0;
        loop {
            let code = packed(&mut bits)? as usize;
            if code == 0 {
                break;
            }
            if code <= last || code > bound || code > slots.len() + 1 {
                return Err(Error::Window);
            }
            last = code;
            let position = code - 1;
            if position == slots.len() {
                slots.push(Cast::default());
            }
            let cast = &mut slots[position];
            cast.update(schema, &mut bits)?;
            let Cast {
                slot: Some(slot),
                round: Some(round),
                phase: Some(phase),
                time: Some(time),
                location: Some(location),
            } = *cast
            else {
                return Err(Error::Window);
            };
            let key = Key {
                actor,
                round,
                slot,
                time,
                location: location
                    .to_array()
                    .map(|v| if v == 0. { 0 } else { v.to_bits() }),
            };
            if self.seen.insert(key) {
                self.report.events.push(AbilityCastEvent {
                    field_row_ordinal: ordinal,
                    time_ms: row.time_ms,
                    packet_id: row.packet_id,
                    channel_index: row.channel_index,
                    actor_net_guid: actor,
                    component_net_guid: component,
                    position: position as u8,
                    round_number: round,
                    slot,
                    round_phase: phase,
                    cast_time_ms: time,
                    cast_location: location,
                });
            }
        }
        if !bits.at_end() || slots.len() != bound || (last == 0 && bound != 0) {
            return Err(Error::Window);
        }
        self.report.updates += 1;
        Ok(())
    }

    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        sticky!(self, {
            projection::enter(&mut self.stream.branch, event, Error::Incomplete)?;
            if let ReplayEvent::Records(rows) = event {
                let offset = self.stream.record(*rows).ok_or(Error::Incomplete)?;
                for (i, row) in rows.fields.iter().enumerate() {
                    if row.group_path.as_ref() == GROUP && row.handle == 2 {
                        self.array(rows.schema, row, offset + i as u64)?;
                    }
                }
            }
            Ok(())
        })
    }
    pub fn finish(self, replay: &ReplaySummary) -> Result<AbilityCastReport, Error> {
        projection::check_clock(self.error, replay, Error::Incomplete)?;
        if !self.stream.complete(replay, Origin::FirstWrite) {
            return Err(Error::Incomplete);
        }
        Ok(self.report)
    }
}

pub type History = AbilityCastReport;
history!(Routes::NONE);
#[cfg(not(target_arch = "wasm32"))]
pub use read_path as read_ability_casts_path;

pub fn read_ability_casts_reader(
    input: impl std::io::Read + std::io::Seek,
) -> Result<Decoded<AbilityCastReport>, ReadError<Error>> {
    let builder = Builder::default();
    ReplayReader::new(builder.requirements()).project_seek(input, builder)
}
