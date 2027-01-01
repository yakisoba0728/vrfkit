#![forbid(unsafe_code)]

//! Opt-in server performance and raw player-state Ping observations.
//!
//! Ping is an unsigned 16-bit value with no assumed conversion to time. It is
//! independent of communication pings. Configured rates do not establish the
//! measured server cadence. Summaries weight each main-stream write once,
//! including repeats, and exclude all saved copies.
//!
//! [read_bytes] and the native read_path use [Builder::requirements]. A shared
//! reader must include checkpoints. Only [History] is free of private metadata.

mod json;

pub use crate::support::stream::saved::Error;
use crate::{
    RecordProvenance,
    actors::Actors,
    counters::declared,
    groups, rpc,
    support::stream::saved::{self, Streams},
};
use std::collections::BTreeMap;
use vrf_decode::wire::health::{field_bool, field_float, field_int};
use vrf_engine::{ReplayEvent, ReplaySummary};
use vrf_records::{FieldRecord, PacketSchema};

const OBSERVER: &str = "/Game/GameModes/Common/BaseObserverPlayerState.BaseObserverPlayerState_C";
const STEPS: &str = "/Script/ShooterGame.FixedMoveTimeStepManagerComponent";
const PARAMETERS: &str =
    "/Script/ShooterGame.ShooterGameState:MulticastUpdateServerPerformanceInfo";

const PING: u32 = 1_482_599_241;
const FRAME_TIME: u32 = 1_136_026_074;
const TICK_RATE: u32 = 2_116_685_603;
const FIXED_STEPS: u32 = 1_023_431_539;
const TRACKING: u32 = 2_431_377_823;

#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum Reading {
    Ping { player_state_ref: u32, raw: u16 },
    ServerFrameTimeMs(f32),
    NetServerMaxTickRate(i32),
    FixedMoveTimeStepsPerSecond(u8),
    PerformanceInstabilityTrackingEnabled(bool),
}

#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Observation {
    pub source: RecordProvenance,
    /// Zero-based within the main stream or this checkpoint.
    pub field_row_ordinal: u64,
    pub checkpoint_index: Option<u32>,
    pub reading: Reading,
}

/// Exact sample extrema, midpoint median and nearest-rank 95th percentile.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Stats<T> {
    pub sample_count: usize,
    pub min: T,
    pub median: f64,
    pub p95: T,
    pub max: T,
}

fn stats<T: Copy + Into<f64>>(sorted: &[T]) -> Option<Stats<T>> {
    let min = *sorted.first()?;
    let n = sorted.len();
    // ceil(0.95 * n) - 1, without multiplication or floating-point rounding.
    let p95 = n - 1 - n / 20;
    Some(Stats {
        sample_count: n,
        min,
        median: (sorted[(n - 1) / 2].into() + sorted[n / 2].into()) / 2.0,
        p95: sorted[p95],
        max: sorted[n - 1],
    })
}

#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct PlayerSummary {
    pub player_state_ref: u32,
    pub raw_ping: Stats<u16>,
}

#[derive(Debug, Default, Clone, PartialEq)]
#[non_exhaustive]
pub struct History {
    /// Physical order, with a separate packet namespace for every checkpoint.
    pub observations: Vec<Observation>,
    /// Ordered by replay-local player-state reference.
    pub players: Vec<PlayerSummary>,
    pub server_frame_time_ms: Option<Stats<f32>>,
    pub refused: u64,
}

#[derive(Default)]
pub struct Builder {
    streams: Streams,
    history: History,
    error: Option<Error>,
}

saved::saved_history!();

fn state(path: &str) -> bool {
    matches!(
        vrf_decode::canonical_group(path),
        groups::STATE | groups::SKIRMISH_STATE
    )
}

fn tick_slot(group: &str, slots: u32) -> Option<u32> {
    match (group, slots) {
        (groups::SKIRMISH_STATE, 130) => Some(77),
        (groups::STATE, 135) => Some(77),
        (groups::STATE, 158) => Some(85),
        (groups::STATE, 164) => Some(91),
        _ if vrf_decode::canonical_group(group) == groups::STATE => match slots {
            149 => Some(76),
            142 | 150 | 154 => Some(77),
            156 => Some(84),
            161 => Some(88),
            _ => None,
        },
        _ => None,
    }
}

fn reading(
    actors: &Actors,
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    saved: bool,
) -> Option<Reading> {
    let group = row.group_path.as_ref();
    let slots = schema.slot_count(group)?;
    let actor = row.actor_net_guid;
    let class = actors.class_at(row)?;
    let property = |handle, name, crc| {
        row.object_net_guid.is_none() && class == group && declared(schema, row, handle, name, crc)
    };
    match row.compatible_checksum? {
        PING if property(15, "Ping", PING) => {
            let shape = matches!(
                (group, slots),
                (OBSERVER, 39) | (groups::SKIRMISH_PLAYER, 215) | (groups::PLAYER, 212)
            ) || (vrf_decode::canonical_group(group) == groups::PLAYER
                && matches!(slots, 215 | 227));
            let raw = u16::from_le_bytes(row.raw_bits.as_deref()?.try_into().ok()?);
            (shape && row.bit_count == 16 && row.value_i64() == Some(raw.into())).then_some(
                Reading::Ping {
                    player_state_ref: actor,
                    raw,
                },
            )
        }
        FRAME_TIME
            if !saved
                && matches!(
                    (group, row.handle, slots),
                    (groups::STATE_RPC | groups::SWIFT_RPC, 27, 34)
                        | (groups::STATE_RPC | groups::SWIFT_RPC, 29, 36)
                        | (groups::SKIRMISH_RPC, 26, 33)
                )
                && rpc::route(
                    actors,
                    schema,
                    row,
                    "MulticastUpdateServerPerformanceInfo",
                    3_280_578_630,
                )
                .is_some()
                && schema.slot_count(PARAMETERS) == Some(2)
                && rpc::argument(schema, row, PARAMETERS, 0, "ServerFrameTimeMs", FRAME_TIME) =>
        {
            Some(Reading::ServerFrameTimeMs(field_float(row).ok()?))
        }
        TICK_RATE if property(tick_slot(group, slots)?, "NetServerMaxTickRate", TICK_RATE) => {
            Some(Reading::NetServerMaxTickRate(field_int(row).ok()?))
        }
        FIXED_STEPS
            if group == STEPS
                && slots == 8
                && state(class)
                && declared(schema, row, 2, "FixedMoveTimeStepsPerSecond", FIXED_STEPS)
                && row.object_net_guid.is_some_and(|id| {
                    id != 0
                        && id != actor
                        && schema.guid(id)
                            == Some(("FixedMoveTimeStepManagerComponent", Some(actor)))
                }) =>
        {
            Some(Reading::FixedMoveTimeStepsPerSecond(rpc::raw_byte(row, 8)?))
        }
        TRACKING
            if tick_slot(group, slots).is_some()
                && property(
                    36,
                    "bShouldPerformanceInstabilityTrackingBeEnabled",
                    TRACKING,
                ) =>
        {
            Some(Reading::PerformanceInstabilityTrackingEnabled(
                field_bool(row).ok()?,
            ))
        }
        _ => None,
    }
}

impl Builder {
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        sticky!(self, {
            if let Some(packet) = self.streams.observe(event)? {
                let actors = self.streams.actors();
                for (i, row) in packet.rows.fields.iter().enumerate() {
                    if !matches!(
                        row.compatible_checksum,
                        Some(PING | FRAME_TIME | TICK_RATE | FIXED_STEPS | TRACKING)
                    ) {
                        continue;
                    }
                    let checkpoint_index = packet.checkpoint_index;
                    if let Some(reading) =
                        reading(actors, packet.rows.schema, row, checkpoint_index.is_some())
                    {
                        self.history.observations.push(Observation {
                            source: RecordProvenance::of(row),
                            field_row_ordinal: packet.first + i as u64,
                            checkpoint_index,
                            reading,
                        });
                    } else {
                        self.history.refused += 1;
                    }
                }
            }
            Ok(())
        })
    }

    pub fn finish(mut self, summary: &ReplaySummary) -> Result<History, Error> {
        self.streams.check(summary, self.error)?;
        if self.streams.observations_only() {
            return Ok(self.history);
        }
        let mut players = BTreeMap::<u32, Vec<u16>>::new();
        let mut frames = Vec::new();
        for row in self.history.main() {
            match row.reading {
                Reading::Ping {
                    player_state_ref,
                    raw,
                } => {
                    players.entry(player_state_ref).or_default().push(raw);
                }
                Reading::ServerFrameTimeMs(ms) => frames.push(ms),
                _ => {}
            }
        }
        for (player_state_ref, mut values) in players {
            values.sort_unstable();
            if let Some(raw_ping) = stats(&values) {
                self.history.players.push(PlayerSummary {
                    player_state_ref,
                    raw_ping,
                });
            }
        }
        frames.sort_unstable_by(f32::total_cmp);
        self.history.server_frame_time_ms = stats(&frames);
        Ok(self.history)
    }
}
