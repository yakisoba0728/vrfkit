#![forbid(unsafe_code)]

use super::{
    GadgetEventKind as Event, GadgetKind, GadgetLifecycle, GadgetSubEvent,
    GadgetTermination as End, GadgetsReport, signals,
};
use crate::{
    GameplayKind, RecordProvenance, RosterBuilder, RoundStart,
    abilities::lineage,
    classes,
    context::Context,
    counters::Origin,
    native_event, projection,
    rounds::{Marker, RoundField, Rounds},
};
use vrf_data::BuildId;
use vrf_decode::{Counts, Route, Routes};
use vrf_engine::{ReadOptions, ReplayEvent, ReplayRecords, ReplaySummary};
use vrf_records::{ActorRecord, FxHashMap};

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("unsupported replay build for gadget observations")]
    Unsupported,
    #[error("non-finite replay clock")]
    Clock,
    #[error("incomplete gadget observation stream")]
    Incomplete,
}

/// A single-pass observer for use with [vrf_engine::ReplayReader::project].
/// Include movement rows and all routes from [Builder::requirements] when
/// sharing a traversal.
#[derive(Default)]
pub struct Builder {
    build: Option<BuildId>,
    context: Context,
    roster: RosterBuilder,
    lineage: lineage::Builder,
    rounds: Rounds,
    events: u64,
    moves: u64,
    counts: Counts,
    tracks: FxHashMap<u32, Track>,
    pending: Vec<signals::Action>,
    reclaim: signals::Reclaims,
    error: Option<Error>,
}

pub(super) struct Track {
    pub row: GadgetLifecycle,
    pub possessed: bool,
    pub trap_open: Option<Box<ActorRecord>>,
}

impl Track {
    fn new(actor: &ActorRecord, class: &classes::Class, kind: GadgetKind) -> Self {
        let location = position(actor.spawn_x, actor.spawn_y, actor.spawn_z);
        let leaf = class.path.rsplit('.').next().unwrap_or_default();
        let archetype = actor
            .archetype_path
            .as_deref()
            .filter(|name| name.strip_prefix("Default__").unwrap_or(name) == leaf);
        Self {
            row: GadgetLifecycle {
                actor_net_guid: actor.actor_net_guid,
                class_path: class.path,
                archetype_path: archetype.map(str::to_owned),
                kind,
                agent_hint: class.ability.map(|a| a.agent.codename().to_owned()),
                owner_player: None,
                round_number: None,
                spawn_ms: actor.time_ms,
                end_ms: None,
                duration_ms: None,
                spawn_location: location,
                last_location: location,
                termination: End::Unknown,
                destroyed_by_player: None,
                events: vec![GadgetSubEvent {
                    time_ms: actor.time_ms,
                    kind: Event::Spawned,
                }],
            },
            possessed: false,
            trap_open: None,
        }
    }

    pub fn event(&mut self, time_ms: u32, kind: Event) {
        self.row.events.push(GadgetSubEvent { time_ms, kind });
    }

    fn finish(mut self, record: &lineage::Record, rounds: &crate::RoundTable) -> GadgetLifecycle {
        let life = &record.lifetime;
        let round = rounds.at(life.start_ms);
        let boundary = round.and_then(|r| {
            r.post_round_ms
                .filter(|&t| t >= life.start_ms)
                .or(r.next_open_ms)
        });
        self.row.round_number = round.and_then(|r| r.round_number());
        self.row.owner_player = record.player().map(|id| id.to_string());
        if let Some(t) = life.end_ms {
            self.event(t, Event::Despawned);
        }
        let row = &mut self.row;
        row.events.sort_by_key(|e| (e.time_ms, e.kind));
        row.events.dedup();
        let mut end = life.end_ms;
        let mut reason = End::Unknown;
        let ability = life.class().and_then(|c| c.ability);
        let agent = ability.map(|a| a.agent);
        for e in &row.events {
            // Camera control can end repeatedly without removing the camera.
            let cause = match e.kind {
                Event::Destroyed => End::Destroyed,
                Event::Expired => End::Expired,
                Event::Recalled => End::Recalled,
                Event::Unpossessed if row.kind != GadgetKind::Camera => End::Unpossessed,
                Event::Triggered
                    if row.kind == GadgetKind::Sensor
                        || agent == Some(classes::Agent::Grenadier)
                        || (row.kind == GadgetKind::Trap
                            && agent == Some(classes::Agent::Killjoy)) =>
                {
                    End::Triggered
                }
                _ => continue,
            };
            if reason == End::Unknown || (end == Some(e.time_ms) && cause < reason) {
                end = Some(e.time_ms);
                reason = cause;
            }
        }
        if let Some(t) =
            boundary.filter(|&t| end.is_none_or(|v| v > t || v == t && reason == End::Unknown))
        {
            end = Some(t);
            reason = End::RoundEnded;
        }
        // A wire can outlive its activation. A trigger only explains an
        // otherwise unexplained close. Arc Rose and Rendezvous are reusable.
        let consumed = match row.kind {
            GadgetKind::Tripwire | GadgetKind::Alarmbot | GadgetKind::Companion => true,
            GadgetKind::Teleporter => agent != Some(classes::Agent::Deadeye),
            GadgetKind::Trap => !ability.is_some_and(|a| {
                a.agent == classes::Agent::Nox && a.slot == classes::Slot::Ability2
            }),
            _ => false,
        };
        if reason == End::Unknown && end.is_some() && consumed {
            if let Some(e) = row.events.iter().rev().find(|e| e.kind == Event::Triggered) {
                reason = End::Triggered;
                end = Some(e.time_ms);
            }
        }
        if reason != End::Destroyed {
            row.destroyed_by_player = None;
        }
        row.end_ms = end;
        row.duration_ms = end.and_then(|t| t.checked_sub(row.spawn_ms));
        row.termination = reason;
        self.row
    }
}

fn position(x: Option<f32>, y: Option<f32>, z: Option<f32>) -> Option<[f64; 3]> {
    let xyz = [x?, y?, z?];
    xyz.into_iter()
        .all(f32::is_finite)
        .then(|| xyz.map(f64::from))
}

impl Builder {
    pub const WIRE_ROUTES: &'static [Route] = &[
        Route::DamageBase,
        Route::DamagePoint,
        Route::DeclaredRpc,
        Route::TripWire,
    ];

    pub(super) fn options() -> ReadOptions {
        ReadOptions::default().with_routes(Routes::only(Self::WIRE_ROUTES))
    }

    pub fn requirements(&self) -> ReadOptions {
        Self::options()
    }

    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        sticky!(self, self.accept(event))
    }

    fn accept(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        match (self.build, event) {
            (None, ReplayEvent::Metadata(m)) => {
                let branch = &m.header.replay_version.branch;
                self.build = Some(BuildId::for_branch(branch).ok_or(Error::Unsupported)?);
                self.context.start(branch).ok_or(Error::Unsupported)?;
            }
            (Some(build), ReplayEvent::Records(rows)) => self.packet(build, *rows)?,
            (Some(_), ReplayEvent::ContainerEvent(c)) => {
                if c.group == "roundStarted" {
                    let event = native_event(c).ok().flatten().ok_or(Error::Incomplete)?;
                    let GameplayKind::RoundStarted { round_number } = event.kind else {
                        return Err(Error::Incomplete);
                    };
                    self.rounds.table.starts.push(RoundStart {
                        time_ms: c.time1,
                        event_row_ordinal: self.events,
                        round_number,
                    });
                }
                self.events += 1;
            }
            (Some(_), ReplayEvent::Checkpoint(_)) => {}
            _ => return Err(Error::Incomplete),
        }
        // Roster failure withholds attribution, not otherwise valid actor observations.
        let _ = self.roster.observe(event);
        Ok(())
    }

    fn packet(&mut self, build: BuildId, rows: ReplayRecords<'_>) -> Result<(), Error> {
        let base = self.context.record(rows).ok_or(Error::Incomplete)?;
        let actors = self.context.actors();
        self.lineage.observe(actors, rows, base, build.version());
        for (actor, class) in classes::opens(rows) {
            let id = actor.actor_net_guid;
            if let Some(kind) = GadgetKind::classify(class).filter(|_| actors.get(id).is_some()) {
                let track = self
                    .tracks
                    .entry(id)
                    .or_insert_with(|| Track::new(actor, class, kind));
                if kind == GadgetKind::Trap
                    && class.ability.is_some_and(|a| {
                        matches!(a.agent, classes::Agent::Nox | classes::Agent::Pine)
                    })
                {
                    track.trap_open = Some(Box::new(actor.clone()));
                }
                if let Some(xyz) = position(actor.spawn_x, actor.spawn_y, actor.spawn_z) {
                    track.row.last_location = Some(xyz);
                }
            }
        }
        for (i, f) in rows.fields.iter().enumerate() {
            let field = match f.field_name.as_deref() {
                Some("MulticastSetPhase.NewPhase") => RoundField::Phase,
                Some("ClientResetRound") => RoundField::Call(Marker::Reset),
                Some("ClientRoundStart") => RoundField::Call(Marker::Start),
                Some("ClientBuyPhaseEnd") => RoundField::Call(Marker::BuyEnd),
                Some("Multicast Side Switch Event") => RoundField::Call(Marker::Switch),
                Some("Turret" | "DeployedActor" | "CurrentState") => {
                    self.reclaim
                        .observe(actors, rows.schema, f, &mut self.pending);
                    continue;
                }
                _ => {
                    if let Some(track) = self.tracks.get_mut(&f.actor_net_guid) {
                        if actors.class_at(f).is_some() {
                            signals::field(build, rows.schema, f, track);
                        }
                    }
                    continue;
                }
            };
            self.rounds
                .field(f, field, base + i as u64)
                .map_err(|_| Error::Incomplete)?;
        }
        if rows.movement_count != rows.movement.len() as u64 {
            return Err(Error::Incomplete);
        }
        self.moves += rows.movement_count;
        for m in rows.movement {
            if let Some(track) = self.tracks.get_mut(&m.character_net_guid) {
                let at = RecordProvenance {
                    time_ms: m.time_ms,
                    packet_id: m.packet_id,
                    actor_net_guid: m.character_net_guid,
                    ..Default::default()
                };
                if !actors
                    .get(m.character_net_guid)
                    .is_some_and(|a| a.current(at))
                {
                    continue;
                }
                if let Some(xyz) = position(Some(m.pos_x), Some(m.pos_y), Some(m.pos_z)) {
                    track.row.last_location = Some(xyz);
                }
            }
        }
        let values = rows
            .wire_values
            .filter(|_| {
                Self::WIRE_ROUTES
                    .iter()
                    .all(|&r| rows.wire_routes.contains(r))
            })
            .ok_or(Error::Incomplete)?;
        let mut end = 0;
        for v in values
            .iter()
            .filter(|o| Self::WIRE_ROUTES.contains(&o.route))
        {
            let fields = v
                .source(rows.fields)
                .filter(|_| v.fields.start >= end)
                .ok_or(Error::Incomplete)?;
            let f = fields.first().ok_or(Error::Incomplete)?;
            end = v.fields.end;
            self.counts.get_mut(v.route).observe(fields, &v.value);
            if let (Ok(value), Some(class)) = (&v.value, actors.class_at(f)) {
                signals::wire(
                    actors,
                    rows.schema,
                    class,
                    f,
                    value,
                    self.tracks.get_mut(&f.actor_net_guid),
                    &mut self.pending,
                );
            }
        }
        Ok(())
    }

    pub fn finish(mut self, replay: &ReplaySummary) -> Result<GadgetsReport, Error> {
        projection::check_clock(self.error, replay, Error::Clock)?;
        let totals = replay.wire_counts.as_ref().ok_or(Error::Incomplete)?;
        if !self.context.stream.complete(replay, Origin::FirstWrite)
            || self.events != replay.event_chunks
            || self.moves != replay.movement_rows
            || Self::WIRE_ROUTES
                .iter()
                .any(|&r| !totals.routes.contains(r) || totals.get(r) != self.counts.get(r))
        {
            return Err(Error::Incomplete);
        }
        let rounds = self.rounds.finish().map_err(|_| Error::Incomplete)?;
        let roster = self.roster.finish();
        let history = self
            .lineage
            .finish(&self.context, roster.as_ref().map_err(|e| *e));
        signals::resolve(self.pending, &history, &mut self.tracks);
        let mut report = GadgetsReport::default();
        for record in history.records {
            let id = record.lifetime.actor;
            if self.context.actors().get(id).is_none() {
                continue;
            }
            if let Some(track) = self.tracks.remove(&id) {
                let row = track.finish(&record, &rounds);
                *report.by_kind.entry(row.kind).or_default() += 1;
                *report.by_termination.entry(row.termination).or_default() += 1;
                report.gadgets.push(row);
            }
        }
        Ok(report)
    }
}

sink!(Builder, GadgetsReport, Error);
