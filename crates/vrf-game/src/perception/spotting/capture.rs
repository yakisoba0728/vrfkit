#![forbid(unsafe_code)]

use super::{
    MinimapPulseEvent, MinimapSnapshotEvent, SpottingError as Error, SpottingReport, SpottingRound,
};
use crate::{
    GameplayKind, classes,
    counters::{Origin, Position, Stream, declared},
    health::{Evidence, EvidenceKind, Prior},
    identity::spawn_slot,
    native_event, projection, rpc,
};
use vrf_base::Cursor;
use vrf_data::{BuildId, Scope, reflection::METHODS};
use vrf_decode::{
    FRepMovement, FieldType, Value,
    reflection::{Body, MethodCall, Value as Scalar},
    resolve_field_type_with_checksum,
};
use vrf_engine::{ReplayEvent, ReplayRecords, ReplaySummary};
use vrf_records::{CLASS_NET_CACHE_SUFFIX, FieldRecord, FxHashMap, FxHashSet};

const SNAPSHOT: &str = "MulticastApplyLastSeenMinimapSnapshot";
const PULSE: &str = "MultiCastSetMinimapPulse";

enum Signal {
    Snapshot {
        location: [f64; 3],
        facing: [f64; 3],
    },
    Pulse {
        class: &'static str,
        pulsate: Option<bool>,
        location: Option<[f64; 3]>,
    },
}

#[derive(Default)]
pub(crate) struct Capture {
    stream: Stream,
    spawn: Option<u32>,
    receivers: FxHashSet<&'static str>,
    positions: FxHashMap<u32, Option<(u32, [f64; 3])>>,
    evidence: Vec<Evidence>,
    calls: Vec<(Position, Signal)>,
    rounds: Vec<SpottingRound>,
}

sink!(Capture, SpottingReport, Error);

impl Capture {
    pub(crate) fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        if let Some(branch) = projection::enter(&mut self.stream.branch, event, Error::Incomplete)?
        {
            if let Some(build) = BuildId::for_branch(branch) {
                self.spawn = Some(spawn_slot(build.version()));
                self.receivers.extend(
                    METHODS
                        .iter()
                        .filter(|m| m.name == PULSE && m.coverage.contains(build, Scope::Main))
                        .filter_map(|m| m.receiver.strip_suffix(CLASS_NET_CACHE_SUFFIX)),
                );
            }
        }
        match event {
            ReplayEvent::ContainerEvent(c) if c.group == "roundStarted" => {
                let event = native_event(c).ok().flatten().ok_or(Error::Round)?;
                let GameplayKind::RoundStarted { round_number } = event.kind else {
                    return Err(Error::Round);
                };
                if self
                    .rounds
                    .last()
                    .is_some_and(|r| r.start_ms >= c.time1 || r.round_number >= round_number)
                {
                    return Err(Error::Round);
                }
                self.rounds.push(SpottingRound {
                    round_number,
                    start_ms: c.time1,
                    snapshot_count: 0,
                    pulse_count: 0,
                    first_spot_ms: None,
                    first_snapshot_index: None,
                    first_pulse_ms: None,
                });
            }
            ReplayEvent::Records(rows) => self.packet(*rows)?,
            _ => {}
        }
        Ok(())
    }

    fn packet(&mut self, rows: ReplayRecords<'_>) -> Result<(), Error> {
        let base = self.stream.record(rows).ok_or(Error::Incomplete)?;
        let Some(spawn) = self.spawn else {
            return Ok(());
        };
        let actors = &self.stream.actors;
        // The walker delivers all actor openings before the fields. Movement
        // RPCs have a separate row stream without interleaved field ordinals,
        // so only completed earlier packets can supply those samples.
        for a in rows.actors {
            if a.event == "open"
                && a.class_path
                    .as_deref()
                    .is_some_and(|c| self.receivers.contains(c))
            {
                let point = match (a.spawn_x, a.spawn_y, a.spawn_z) {
                    (Some(x), Some(y), Some(z)) => position(a.time_ms, [x, y, z]),
                    _ => None,
                };
                self.positions.insert(a.actor_net_guid, point);
            }
        }
        let mut calls = rows
            .wire_values
            .ok_or(Error::Incomplete)?
            .iter()
            .filter_map(|o| match &o.value {
                Ok(Value::DeclaredRpc(c)) if matches!(c.method.name, SNAPSHOT | PULSE) => {
                    Some((o.fields.start, c.as_ref()))
                }
                _ => None,
            })
            .peekable();
        for (i, row) in rows.fields.iter().enumerate() {
            let ordinal = base + i as u64;
            if let Some(write) = Evidence::capture(
                actors,
                spawn,
                row,
                rows.schema,
                ordinal,
                |kind, class| match kind {
                    EvidenceKind::PlayerState | EvidenceKind::SpawnedCharacter => {
                        kind.relevant(class)
                    }
                    EvidenceKind::Instigator => self.receivers.contains(class),
                    _ => false,
                },
            ) {
                self.evidence.push(write);
            }
            if row.object_net_guid.is_none()
                && (row.handle == 10 || row.field_name.as_deref() == Some("ReplicatedMovement"))
                && actors.class_at(row) == Some(&row.group_path)
            {
                if let Some(slot) = self.positions.get_mut(&row.actor_net_guid) {
                    *slot = declared(rows.schema, row, 10, "ReplicatedMovement", 2_749_104_612)
                        .then(|| movement(row))
                        .flatten()
                        .map(|v| (row.time_ms, v));
                }
            }
            // The declared RPC decoder checks the full call framing, live
            // declarations and measured build before yielding a MethodCall.
            let Some((_, call)) = calls.next_if(|(index, _)| *index == i) else {
                continue;
            };
            let method = call.method;
            let Some(class) = method.receiver.strip_suffix(CLASS_NET_CACHE_SUFFIX) else {
                continue;
            };
            if rpc::route(
                actors,
                rows.schema,
                row,
                method.name,
                method.compatible_checksum,
            ) != Some(class)
            {
                continue;
            }
            let location = self
                .positions
                .get(&row.actor_net_guid)
                .copied()
                .flatten()
                .filter(|(time, _)| *time == row.time_ms)
                .map(|(_, xyz)| xyz);
            if let Some(signal) = signal(call, class, location) {
                self.calls.push((Position::new(row, ordinal), signal));
            }
        }
        for m in rows.movement {
            if let Some(slot) = self.positions.get_mut(&m.character_net_guid) {
                *slot = position(m.time_ms, [m.pos_x, m.pos_y, m.pos_z]);
            }
        }
        Ok(())
    }

    fn finish(self, replay: &ReplaySummary) -> Result<SpottingReport, Error> {
        if !self.stream.complete(replay, Origin::FirstWrite) || replay.non_finite_frame_times != 0 {
            return Err(Error::Incomplete);
        }
        let actors = &self.stream.actors;
        let mut prior = Prior::new(actors);
        let mut writes = self.evidence.iter().peekable();
        let mut report = SpottingReport {
            rounds: self.rounds,
            ..Default::default()
        };
        for (position, signal) in self.calls {
            let Position {
                source,
                field_row_ordinal,
            } = position;
            if !actors.consistent(source) {
                continue;
            }
            while let Some(write) = writes.next_if(|w| w.row_ordinal < field_row_ordinal) {
                prior.insert(write);
            }
            let time_ms = source.time_ms;
            let packet_id = source.packet_id;
            let actor = source.actor_net_guid;
            let end = report.rounds.partition_point(|r| r.start_ms <= time_ms);
            let round = report.rounds[..end].last_mut();
            let round_number = round.as_deref().map(|r| r.round_number);
            match signal {
                Signal::Snapshot { location, facing } => {
                    let subject_player = prior.body(actor, source).map(|b| b.player_state_net_guid);
                    let [x, y, _] = facing;
                    if let Some(r) = round {
                        r.snapshot_count += 1;
                        if r.first_spot_ms.is_none_or(|ms| time_ms < ms) {
                            r.first_spot_ms = Some(time_ms);
                            r.first_snapshot_index = Some(report.snapshots.len());
                        }
                    }
                    report.summary.resolved_subjects += usize::from(subject_player.is_some());
                    report.snapshots.push(MinimapSnapshotEvent {
                        round_number,
                        time_ms,
                        packet_id,
                        field_row_ordinal,
                        subject_actor_guid: actor,
                        subject_player,
                        snapshot_location: Some(location),
                        snapshot_facing: (x != 0.0 || y != 0.0).then(|| y.atan2(x).to_degrees()),
                        facing_vector: facing,
                    });
                }
                Signal::Pulse {
                    class,
                    pulsate,
                    location,
                } => {
                    let owner_player = prior
                        .reference(actor, EvidenceKind::Instigator, source)
                        .and_then(|(pawn, _)| {
                            let expected = classes::lookup(class)?.ability?.agent.character_class();
                            if actors.get(pawn)?.class.as_ref() != expected {
                                return None;
                            }
                            Some(prior.body(pawn, source)?.player_state_net_guid)
                        });
                    if let Some(r) = round {
                        r.pulse_count += 1;
                        r.first_pulse_ms =
                            Some(r.first_pulse_ms.map_or(time_ms, |ms| ms.min(time_ms)));
                    }
                    report.summary.resolved_owners += usize::from(owner_player.is_some());
                    report.pulses.push(MinimapPulseEvent {
                        round_number,
                        time_ms,
                        packet_id,
                        field_row_ordinal,
                        source_actor_guid: actor,
                        source_class: class,
                        owner_player,
                        pulsate,
                        location,
                    });
                }
            }
        }
        report.summary.snapshot_count = report.snapshots.len();
        report.summary.pulse_count = report.pulses.len();
        report.summary.rounds_with_spots = report
            .rounds
            .iter()
            .filter(|r| r.snapshot_count != 0)
            .count();
        Ok(report)
    }
}

fn signal(call: &MethodCall, class: &'static str, location: Option<[f64; 3]>) -> Option<Signal> {
    match call.method.name {
        SNAPSHOT => {
            let (Scalar::Vector(location), Scalar::Vector(facing)) =
                (call.scalar(0)?, call.scalar(1)?)
            else {
                return None;
            };
            (location.is_finite() && facing.is_finite()).then(|| Signal::Snapshot {
                location: location.to_array(),
                facing: facing.to_array(),
            })
        }
        PULSE => {
            let pulsate = match (call.method.body, call.scalar(0)) {
                (Body::Parameters, Some(Scalar::Flag(value))) => Some(*value),
                (Body::Omitted, None) => None,
                _ => return None,
            };
            Some(Signal::Pulse {
                class,
                pulsate,
                location,
            })
        }
        _ => None,
    }
}

fn position(time: u32, xyz: [f32; 3]) -> Option<(u32, [f64; 3])> {
    xyz.into_iter()
        .all(f32::is_finite)
        .then(|| (time, xyz.map(f64::from)))
}

fn movement(row: &FieldRecord) -> Option<[f64; 3]> {
    let FieldType::RepMovement { rotation, location } = resolve_field_type_with_checksum(
        &row.group_path,
        row.field_name.as_deref(),
        Some(row.handle),
        row.compatible_checksum,
    )?
    else {
        return None;
    };
    let raw = row.raw_bits.as_deref()?;
    let mut cursor = Cursor::with_bit_len(raw, row.bit_count.into()).ok()?;
    let value = FRepMovement::read(&mut cursor, location, Some(rotation)).ok()?;
    (cursor.at_end() && value.location.is_finite() && row.value_str()? == value.to_string())
        .then(|| value.location.to_array())
}
