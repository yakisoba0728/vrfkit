#![forbid(unsafe_code)]

//! Opt-in main-stream world settings, slow-time requests and clock samples.
//!
//! [History::events] follows physical field order. Replay frame time is in
//! [Position], the replicated world clock is in seconds, and a request's
//! remaining time is just a transmitted value. No request is paired with a
//! dilation change. Movement timestamps belong to [crate::physics_forces].
//! Checkpoint state is independent and ignored.
//!
//! Use [read_bytes] or native `read_path`, or feed a [Builder] the same
//! events as other visitors and call [Builder::finish] after a successful read.
//! For example, one traversal can supply all three histories.
//!
//! ```
//! #![forbid(unsafe_code)]
//! # let bytes = vrf_testkit::replay_preamble();
//! use vrf_engine::{ReplayEvent, ReplayReader};
//! use vrf_game::{interactions, physics_forces, world_clock};
//!
//! let mut clock = world_clock::Builder::new();
//! let mut uses = interactions::Builder::new();
//! let mut forces = physics_forces::Builder::new();
//! // Grouped calls are the only additional route these builders need.
//! let reader = ReplayReader::new(forces.requirements());
//! let replay = reader.read(&bytes, &mut |event: ReplayEvent<'_>| {
//!     clock.observe(&event)?;
//!     uses.observe(&event)?;
//!     forces.observe(&event)
//! })?;
//! let clock = clock.finish(&replay)?;
//! let uses = uses.finish(&replay)?;
//! let forces = forces.finish(&replay)?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

pub use crate::counters::Position;
pub use crate::support::stream::world::Error;
use crate::support::stream::world::{Packet, Stream};
use crate::{counters::declared, groups, rpc};
use vrf_data::Scope;
pub use vrf_decode::reflection::SlowTime as SlowTimeRequest;
use vrf_decode::{
    Routes, health,
    reflection::{Field, MemberValue, Value},
    replicated::delta,
};
use vrf_engine::{ReplayEvent, ReplaySummary};
use vrf_records::FieldRecord;

const SETTINGS: &str = "/Script/ShooterGame.AresWorldSettings";
const DILATION: u32 = 2_589_039_588;
const GRAVITY: u32 = 1_726_438_979;
const REQUESTS: u32 = 3_189_510_968;
const ACTIVE: u32 = 1_807_371_052;
const CLOCK: u32 = 3_201_434_597;

#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Kind {
    TimeDilation(f32),
    WorldGravityZ(f32),
    /// Sparse array writes, including resets. An omitted member never means zero.
    SlowTimeRequests {
        capacity: u32,
        edits: Vec<SlowTimeRequest>,
    },
    ActiveSlowTimeEffects(bool),
    ReplicatedWorldTimeSecondsDouble(f64),
}

#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Event {
    pub position: Position,
    pub kind: Kind,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct Samples<T> {
    pub writes: usize,
    pub first: Option<T>,
    pub last: Option<T>,
}

impl<T: Copy> Samples<T> {
    fn record(&mut self, value: T) {
        self.writes += 1;
        self.first.get_or_insert(value);
        self.last = Some(value);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct Summary {
    pub world_time_seconds: Samples<f64>,
    pub time_dilation: Samples<f32>,
    pub world_gravity_z: Samples<f32>,
    pub active_slow_time_effects: Samples<bool>,
    pub request_writes: usize,
    pub request_edits: usize,
}

#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct History {
    pub events: Vec<Event>,
    /// Candidate fields with missing, malformed or contradictory evidence.
    pub refused: Vec<Position>,
}

impl History {
    pub fn summary(&self) -> Summary {
        let mut summary = Summary::default();
        for event in &self.events {
            match event.kind {
                Kind::TimeDilation(v) => summary.time_dilation.record(v),
                Kind::WorldGravityZ(v) => summary.world_gravity_z.record(v),
                Kind::ActiveSlowTimeEffects(v) => summary.active_slow_time_effects.record(v),
                Kind::ReplicatedWorldTimeSecondsDouble(v) => summary.world_time_seconds.record(v),
                Kind::SlowTimeRequests { ref edits, .. } => {
                    summary.request_writes += 1;
                    summary.request_edits += edits.len();
                }
            }
        }
        summary
    }
}

#[derive(Default)]
pub struct Builder {
    stream: Stream,
    history: History,
}

history!(Routes::NONE);
pub use read as read_bytes;

impl Builder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        self.stream.observe(event, |packet| {
            for (i, row) in packet.rows.fields.iter().enumerate() {
                let Some(crc @ (DILATION | GRAVITY | REQUESTS | ACTIVE | CLOCK)) =
                    row.compatible_checksum
                else {
                    continue;
                };
                let position = Position::new(row, packet.base + i as u64);
                if let Some(kind) = decode(packet, row, crc) {
                    self.history.events.push(Event { position, kind });
                } else {
                    self.history.refused.push(position);
                }
            }
            Ok(())
        })
    }

    pub fn finish(self, replay: &ReplaySummary) -> Result<History, Error> {
        self.stream.finish(replay)?;
        Ok(self.history)
    }
}

fn settings(packet: Packet<'_>, row: &FieldRecord) -> bool {
    if row.group_path.as_ref() != SETTINGS || row.object_net_guid.is_some() {
        return false;
    }
    if packet.actor(row) {
        return true;
    }
    let schema = packet.rows.schema;
    packet.placed(row)
        && match schema.guid(row.actor_net_guid) {
            Some((SETTINGS, None)) => true,
            Some(("AresWorldSettings", Some(level))) => {
                level != row.actor_net_guid
                    && level & 1 == 1
                    && matches!(schema.guid(level), Some(("PersistentLevel", _)))
            }
            _ => false,
        }
}

fn decode(packet: Packet<'_>, row: &FieldRecord, crc: u32) -> Option<Kind> {
    let schema = packet.rows.schema;
    let group = row.group_path.as_ref();
    let slots = schema.slot_count(group)?;
    if matches!(crc, DILATION | GRAVITY) {
        if slots != 20 || !settings(packet, row) {
            return None;
        }
        return match crc {
            DILATION if declared(schema, row, 17, "TimeDilation", DILATION) => {
                Some(Kind::TimeDilation(health::field_float(row).ok()?))
            }
            GRAVITY if declared(schema, row, 15, "WorldGravityZ", GRAVITY) => {
                Some(Kind::WorldGravityZ(health::field_float(row).ok()?))
            }
            _ => None,
        };
    }
    if !packet.actor(row) {
        return None;
    }
    // The request slot varies with the GameState layout. The flag is six
    // handles later in each measured layout. Skirmish has its own receiver.
    let request = if group == groups::SKIRMISH_STATE {
        (packet.decoder.build().version() == "13.11" && slots == 130).then_some(118)?
    } else {
        packet
            .decoder
            .array_bindings(REQUESTS, Scope::Main)
            .find(|b| b.receiver == group && b.slots == slots)?
            .handle
    };
    match crc {
        CLOCK if declared(schema, row, 21, "ReplicatedWorldTimeSecondsDouble", CLOCK) => {
            Some(Kind::ReplicatedWorldTimeSecondsDouble(rpc::double(row)?))
        }
        ACTIVE if declared(schema, row, request + 6, "ActiveSlowTimeEffects", ACTIVE) => {
            Some(Kind::ActiveSlowTimeEffects(health::field_bool(row).ok()?))
        }
        REQUESTS if declared(schema, row, request, "SlowTimeRequests", REQUESTS) => {
            requests(packet, row)
        }
        _ => None,
    }
}

// Skirmish shares the measured child declarations but has no ordinary
// reflection binding for the parent. Resolve relative handles and generated
// spelling fingerprints against the same catalog for all three receivers.
fn requests(packet: Packet<'_>, row: &FieldRecord) -> Option<Kind> {
    if !row.value.is_none() {
        return None;
    }
    let catalog = packet.decoder.catalog(Scope::Main);
    let root = Field {
        handle: row.handle,
        compatible_checksum: REQUESTS,
    };
    let delta = delta::decode(
        row.raw_bits.as_deref()?,
        row.bit_count,
        root,
        catalog.resize(REQUESTS),
        |parent, handle| {
            let (name, crc) = packet.rows.schema.field(&row.group_path, handle)?;
            let relative = handle.checked_sub(parent.handle)?;
            let member =
                catalog.member(REQUESTS, parent.compatible_checksum, relative, crc, name)?;
            Some((crc, member.layout))
        },
    )
    .ok()?;
    let mut edits = Vec::with_capacity(delta.edits.len());
    for edit in delta.edits {
        let mut request = SlowTimeRequest {
            index: edit.index,
            goal: None,
            remaining: None,
            speed: None,
            requestor: None,
        };
        for member in edit.members {
            let MemberValue::Scalar(value) = member.value else {
                return None;
            };
            match (member.field.handle.checked_sub(row.handle)?, value) {
                (1, Value::F32(v)) => request.goal = Some(v),
                (2, Value::F32(v)) => request.remaining = Some(v),
                (3, Value::F32(v)) => request.speed = Some(v),
                (4, Value::NetGuid(v)) => request.requestor = Some(v),
                _ => return None,
            }
        }
        edits.push(request);
    }
    Some(Kind::SlowTimeRequests {
        capacity: delta.capacity,
        edits,
    })
}
