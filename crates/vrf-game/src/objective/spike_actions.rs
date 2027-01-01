#![forbid(unsafe_code)]

//! Opt-in, main-stream Spike interactions. Only complete, measured
//! Comp_BombEvents calls produce events. Coverage varies by build and RPC.
//! Round windows, planted locations and body ownership come from the same
//! traversal as the calls. No roster subjects or player names are exported.
//!
//! A "fake" means an observed cancellation or release, without a matching
//! death, completion or explosion. It does not establish intent. Durations
//! measure replay timestamps, including zero for taps in a single frame.
//! Missing ends stay unknown.
//!
//! ```
//! #![forbid(unsafe_code)]
//! # let bytes = vrf_testkit::replay_preamble();
//! use vrf_game::spike_actions::read_spike_actions;
//! let report = read_spike_actions(&bytes)?.value;
//! let taps = report.defuse_attempts.iter().filter(|a| a.is_fake).count();
//! assert_eq!(taps, report.fake_defuses);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod attempts;
mod json;

use crate::{
    BodyClaim, MatchBuilder, MatchError, RecordProvenance, Roster, actors::Actors,
    counters::declared, custody::PROXY, groups::STATE, identity::checked_guid, spike_summary::CALL,
};
use vrf_decode::{Routes, Value, reflection::BombEvent};
use vrf_engine::{Decoded, ReadError, ReplayEvent, ReplayReader, ReplaySummary};
use vrf_records::{FieldRecord, FxHashMap, PacketSchema};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SpikeActionKind {
    PlantStart,
    PlantCancel,
    PlanterKilled,
    Planted,
    DefuseStart,
    DefuseStop,
    DefuseCheckpointReached,
    DefuserKilled,
    Defused,
    Dropped,
    Exploded,
}

#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct SpikeActionEvent {
    /// Native round declaration, if the event is inside a numbered round.
    pub round_number: Option<u32>,
    pub time_ms: u32,
    pub packet_id: u32,
    pub kind: SpikeActionKind,
    /// Acting pawn or former holder. May be a non-player (e.g. Wingman).
    pub actor_net_guid: Option<u32>,
    /// Replay-local player state NetGUID, never the private roster subject.
    /// For Wingman, the player is resolved from its prior Instigator write.
    pub player_subject: Option<u32>,
    /// Planted Spike position, in replay world coordinates.
    pub location: Option<[f64; 3]>,
    pub site: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum PlantOutcome {
    Completed,
    CancelledFake,
    PlanterKilled,
    Incomplete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DefuseOutcome {
    Completed,
    StoppedFake,
    DefuserKilled,
    Incomplete,
}

/// One plant start, including superseded and unfinished actions.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct PlantAttempt {
    pub round_number: Option<u32>,
    pub start_ms: u32,
    pub end_ms: Option<u32>,
    pub duration_ms: Option<u32>,
    pub outcome: PlantOutcome,
    pub actor_net_guid: Option<u32>,
    pub player_subject: Option<u32>,
    pub site: Option<String>,
    pub location: Option<[f64; 3]>,
    pub is_fake: bool,
    pub was_killed_mid_action: bool,
}

/// One defuse start. The checkpoint belongs to the attempt that crossed it,
/// not a subsequent attempt that resumed from half. Detonation interrupts
/// the defuse with an observed end and an `Incomplete` outcome.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct DefuseAttempt {
    pub round_number: Option<u32>,
    pub start_ms: u32,
    pub end_ms: Option<u32>,
    pub duration_ms: Option<u32>,
    pub outcome: DefuseOutcome,
    pub reached_half_defuse: bool,
    /// Absolute replay time of the first matching checkpoint.
    pub half_defuse_ms: Option<u32>,
    pub actor_net_guid: Option<u32>,
    pub player_subject: Option<u32>,
    pub site: Option<String>,
    pub location: Option<[f64; 3]>,
    pub is_fake: bool,
    pub was_killed_mid_action: bool,
}

/// Events retain wire order. Fake counts refer to paired attempts. Checkpoint,
/// death and drop counts include calls with no observed start.
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct SpikeActionsReport {
    pub events: Vec<SpikeActionEvent>,
    pub plant_attempts: Vec<PlantAttempt>,
    pub defuse_attempts: Vec<DefuseAttempt>,
    pub fake_plants: usize,
    pub fake_defuses: usize,
    pub half_defuses: usize,
    pub planter_kills: usize,
    pub defuser_kills: usize,
    pub drops: usize,
}

fn player(roster: &Roster, actor: Option<u32>) -> Option<u32> {
    match roster.body(actor?) {
        BodyClaim::Earlier(p) | BodyClaim::LastNonzero(p) | BodyClaim::MissingSubject(p) => {
            Some(p.player_state_net_guid)
        }
        _ => None,
    }
}

impl SpikeActionEvent {
    fn from_call(time_ms: u32, packet_id: u32, call: BombEvent) -> Option<Self> {
        use BombEvent as B;
        use SpikeActionKind as Kind;
        let mut location = None;
        let mut site = None;
        let (kind, actor) = match call {
            B::PlantStart { planter, site: s } => {
                site = Some(s.unwrap_or(0));
                (Kind::PlantStart, Some(planter))
            }
            B::PlantCancel { site: s } => {
                site = Some(s.unwrap_or(0));
                (Kind::PlantCancel, None)
            }
            B::PlanterKilled { planter } => (Kind::PlanterKilled, Some(planter)),
            B::Planted {
                planter,
                location: point,
                site: s,
            } => {
                site = Some(s.unwrap_or(0));
                location = Some(point.to_array());
                (Kind::Planted, Some(planter))
            }
            B::DefuseStart { defuser } => (Kind::DefuseStart, Some(defuser)),
            B::DefuseStop => (Kind::DefuseStop, None),
            B::DefuseCheckpoint {
                defuser,
                number: 1,
                progress,
            } if progress.is_finite() && progress > 0. => {
                (Kind::DefuseCheckpointReached, Some(defuser))
            }
            B::DefuserKilled { character } => (Kind::DefuserKilled, Some(character)),
            B::Defused { character } => (Kind::Defused, Some(character)),
            B::Dropped { old_holder } => (Kind::Dropped, Some(old_holder)),
            B::Exploded { site: s } => {
                site = Some(s.unwrap_or(0));
                (Kind::Exploded, None)
            }
            _ => return None,
        };
        let site = match site {
            Some(n) => Some(["A", "B", "C"].get(usize::from(n))?.to_string()),
            None => None,
        };
        Some(Self {
            time_ms,
            packet_id,
            kind,
            location,
            site,
            actor_net_guid: actor.filter(|&id| id != 0),
            player_subject: None,
            round_number: None,
        })
    }
}

#[derive(Default)]
pub(crate) struct Builder {
    game: MatchBuilder,
    actors: Actors,
    instigators: FxHashMap<u32, u32>,
    events: Vec<(SpikeActionEvent, Option<u32>)>,
}

impl Builder {
    fn instigator(&mut self, row: &FieldRecord, schema: PacketSchema<'_>) {
        let proxy = row.actor_net_guid;
        self.instigators.remove(&proxy);
        if self.actors.class_at(row) == Some(PROXY)
            && row.object_net_guid.is_none()
            && declared(schema, row, 13, "Instigator", 220_456_479)
        {
            if let Ok(id) = checked_guid(row) {
                if id != 0 && id % 2 == 0 && id != proxy {
                    self.instigators.insert(proxy, id);
                }
            }
        }
    }

    pub(crate) fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), MatchError> {
        self.game.observe(event)?;
        let ReplayEvent::Records(rows) = event else {
            return Ok(());
        };
        for actor in rows.actors {
            self.actors.observe(actor, |class| {
                class == PROXY || vrf_decode::canonical_group(class) == STATE
            });
        }
        // Preserve field order so a later reset cannot change who initiated
        // a proxy action. Only the first row of a validated RPC is an event.
        for (i, row) in rows.fields.iter().enumerate() {
            if row.handle == 13 && row.group_path.as_ref() == PROXY {
                self.instigator(row, rows.schema);
            }
            if row.handle > 12 || row.group_path.as_ref() != CALL {
                continue;
            }
            let Some(observation) = rows.wire_at(i).filter(|o| o.fields.start == i) else {
                continue;
            };
            let Ok(Value::DeclaredRpc(call)) = &observation.value else {
                continue;
            };
            let Some(component) = row.object_net_guid else {
                continue;
            };
            if component % 2 != 0
                || self.actors.class_at(row).map(vrf_decode::canonical_group) != Some(STATE)
                || rows.schema.guid(component)
                    != Some(("Comp_BombEvents", Some(row.actor_net_guid)))
            {
                continue;
            }
            if let Some(action) = call
                .bomb_event()
                .and_then(|bomb| SpikeActionEvent::from_call(row.time_ms, row.packet_id, bomb))
            {
                let pawn = action.actor_net_guid.map(|id| {
                    self.instigators
                        .get(&id)
                        .copied()
                        .filter(|_| {
                            self.actors
                                .get(id)
                                .is_some_and(|a| a.active(RecordProvenance::of(row)))
                        })
                        .unwrap_or(id)
                });
                self.events.push((action, pawn));
            }
        }
        Ok(())
    }

    fn finish(self, replay: &ReplaySummary) -> Result<SpikeActionsReport, MatchError> {
        let game = self.game.finish(replay)?;
        let events = self
            .events
            .into_iter()
            .map(|(mut event, pawn)| {
                event.player_subject = player(&game.roster, pawn);
                event
            })
            .collect();
        Ok(attempts::pair(events, &game.rounds))
    }
}

sink!(Builder, SpikeActionsReport, MatchError);

pub(crate) fn reader() -> ReplayReader {
    let options = crate::requirements().with_routes(Routes::GAMEPLAY.union(Routes::grouped_rpcs()));
    ReplayReader::new(options)
}

/// Decode the main replay stream from memory.
pub fn read_spike_actions(
    bytes: &[u8],
) -> Result<Decoded<SpikeActionsReport>, ReadError<MatchError>> {
    reader().project(bytes, Builder::default())
}

/// Decode a seekable replay without buffering the entire input.
pub fn read_spike_actions_reader(
    input: impl std::io::Read + std::io::Seek,
) -> Result<Decoded<SpikeActionsReport>, ReadError<MatchError>> {
    reader().project_seek(input, Builder::default())
}

/// Decode a replay file with the engine's native path adapter.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_spike_actions_path(
    path: impl AsRef<std::path::Path>,
) -> Result<Decoded<SpikeActionsReport>, ReadError<MatchError>> {
    crate::paths::project(reader(), path, Builder::default())
}
