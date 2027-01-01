#![forbid(unsafe_code)]

use super::{
    AgentMechanicEvent, AgentMechanicKind as Kind, AgentMechanicsReport, Error, classify::Receiver,
};
use crate::{
    GameplayKind, RecordProvenance,
    context::{Context, Cursor},
    counters::{Origin, Position},
    groups,
    health::EvidenceKind,
    native_event, projection,
};
use vrf_data::client::{self, Agent};
use vrf_decode::{
    FVector, Scope, Value,
    wire::{
        Packet,
        reflection::{Decoder, InstanceReader, MethodCall, Value as Scalar},
    },
};
use vrf_engine::{RecordSink, ReplayEvent, ReplayRecords, ReplaySummary, ReplayVisitor};
use vrf_records::{CLASS_NET_CACHE_SUFFIX, FieldRecord, FxHashMap};

#[derive(Clone, Copy)]
enum Source {
    Actor(Receiver, Kind),
    Resurrection {
        class: &'static str,
        caster: u32,
        target: u32,
    },
    Downed {
        class: &'static str,
        subject: u32,
        rescuer: Option<u32>,
    },
    Playspace {
        class: &'static str,
        destination: u32,
    },
}

struct Signal {
    at: Position,
    source: Source,
    label: &'static str,
    location: Option<[f64; 3]>,
    target: Option<u32>,
}

impl Signal {
    fn new(at: Position, source: Source, label: &'static str) -> Self {
        Self {
            at,
            source,
            label,
            location: None,
            target: None,
        }
    }

    fn emit(mut self, points: Option<Vec<FVector>>, output: &mut Vec<Self>) {
        if let Some(points) = points.filter(|points| !points.is_empty()) {
            for point in points {
                output.push(Self {
                    location: Some(point.to_array()),
                    ..self
                });
            }
        } else {
            self.location = self.location.filter(|p| p.iter().all(|n| n.is_finite()));
            output.push(self);
        }
    }
}

#[derive(Default)]
pub(crate) struct Collector {
    context: Context,
    decoder: Option<Decoder>,
    instances: Option<InstanceReader>,
    rounds: Vec<(u32, u32)>,
    signals: Vec<Signal>,
}

impl ReplayVisitor for Collector {
    type Error = Error;
    fn visit(&mut self, event: ReplayEvent<'_>) -> Result<(), Error> {
        match event {
            ReplayEvent::Metadata(header) => {
                let branch = &header.header.replay_version.branch;
                let decoder = Decoder::for_branch(branch).ok_or(Error::Unsupported)?;
                self.context.start(branch).ok_or(Error::Unsupported)?;
                self.decoder = Some(decoder);
                self.instances = Some(decoder.instances(Scope::Main));
            }
            ReplayEvent::ContainerEvent(event) if event.group == "roundStarted" => {
                let Some(GameplayKind::RoundStarted { round_number }) =
                    native_event(&event).ok().flatten().map(|e| e.kind)
                else {
                    return Err(Error::Incomplete);
                };
                if self
                    .rounds
                    .last()
                    .is_some_and(|&(time, n)| time >= event.time1 || n >= round_number)
                {
                    return Err(Error::Incomplete);
                }
                self.rounds.push((event.time1, round_number));
            }
            ReplayEvent::Records(rows) => self.packet(rows)?,
            _ => {}
        }
        Ok(())
    }
}

fn state_class(class: &str) -> Option<&'static str> {
    [groups::STATE_RPC, groups::SWIFT_RPC]
        .into_iter()
        .filter_map(|s| s.strip_suffix(CLASS_NET_CACHE_SUFFIX))
        .find(|s| *s == class)
}

fn guid(value: Option<&Scalar>) -> Option<u32> {
    match value {
        Some(Scalar::NetGuid(id)) if *id != 0 => Some(*id),
        _ => None,
    }
}

fn downed(name: &str) -> bool {
    matches!(
        name,
        "MulticastStartDownedTimer"
            | "MulticastPauseDownedTimer"
            | "MulticastUnpauseDownedTimer"
            | "MulticastEndDownedTimer"
            | "MulticastOnResistDeath"
            | "MulticastRecoverWhileDowned"
            | "MulticastReceivePlayerDownedEvent_Base"
            | "MulticastReceivePlayerDownedEvent_Point"
            | "MulticastReceivePlayerTemporaryDeathEvent"
            | "MulticastReceivePlayerTemporaryDeathEvent_Base"
            | "MulticastReceivePlayerTemporaryDeathEvent_Point"
    )
}

fn named(at: Position, class: &str, call: &MethodCall) -> Option<Signal> {
    let method = call.method;
    let name = method.name;
    if !method.component && method.receiver.strip_suffix(CLASS_NET_CACHE_SUFFIX)? != class {
        return None;
    }
    if let Some(space) = call.playspace() {
        return Some(Signal::new(
            at,
            Source::Playspace {
                class: state_class(class)?,
                destination: space.new_playspace,
            },
            name,
        ));
    }
    if downed(name) {
        const SWIFT_PLAYER: &str = "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/Swiftplay_EoRCredits_PlayerState.Swiftplay_EoRCredits_PlayerState_C";
        let class = state_class(class)
            .or_else(|| client::body(class).map(|body| body.path))
            .or_else(|| {
                [groups::PLAYER, SWIFT_PLAYER]
                    .into_iter()
                    .find(|&s| s == class)
            })?;
        let subject = guid(call.scalar_named("DownedCharacter"))
            .or_else(|| guid(call.scalar_named("DownedPlayer")))
            .unwrap_or(at.source.actor_net_guid);
        return Some(Signal::new(
            at,
            Source::Downed {
                class,
                subject,
                rescuer: guid(call.scalar_named("RecoveredByPlayer")),
            },
            name,
        ));
    }
    let receiver = Receiver::lookup(class)?;
    let kind = receiver.call(name, method.component.then_some(method.receiver))?;
    let mut signal = Signal::new(at, Source::Actor(receiver, kind), name);
    signal.target = [
        "CagedPlayer",
        "TargetCharacter",
        "AttackTarget",
        "EnemyTrigger",
    ]
    .into_iter()
    .find_map(|key| guid(call.scalar_named(key)));
    signal.location = [
        "NewLocation",
        "EndLocation",
        "Destination",
        "Translation",
        "Impact Point",
        "WallEndLocation",
        "ProjectileLocation",
    ]
    .into_iter()
    .find_map(|key| match call.scalar_named(key) {
        Some(Scalar::Vector(point)) => Some(point.to_array()),
        _ => None,
    });
    Some(signal)
}

impl Collector {
    fn packet(&mut self, rows: ReplayRecords<'_>) -> Result<(), Error> {
        let base = self.context.record(rows).ok_or(Error::Incomplete)?;
        let actors = self.context.actors();
        let decoder = self.decoder.ok_or(Error::Incomplete)?;
        let start = self.signals.len();
        for obs in rows.wire_values.ok_or(Error::Incomplete)? {
            let Ok(value) = &obs.value else { continue };
            let row = &rows.fields[obs.fields.start];
            let Some(class) = actors.class_at(row) else {
                continue;
            };
            let at = Position::new(row, base + obs.fields.start as u64);
            match value {
                Value::DeclaredRpc(call) => {
                    if let Some(signal) = named(at, class, call) {
                        signal.emit(call.map_locations(), &mut self.signals);
                    }
                }
                Value::Resurrect(value)
                    if row.group_path.strip_suffix(CLASS_NET_CACHE_SUFFIX) == Some(class) =>
                {
                    if let Some(class) = state_class(class) {
                        let source = Source::Resurrection {
                            class,
                            caster: value.caster_player_state,
                            target: value.target_player_state,
                        };
                        self.signals.push(Signal::new(
                            at,
                            source,
                            "MulticastReceivePlayerResurrectEvent",
                        ));
                    }
                }
                _ => {}
            }
        }
        let packet = Packet::new(rows.schema, rows.fields, rows.actors);
        let instances = self
            .instances
            .as_mut()
            .ok_or(Error::Incomplete)?
            .packet(packet)
            .map_err(|_| Error::Incomplete)?;
        for item in instances.calls {
            let Ok(call) = item.value else { continue };
            let row = &rows.fields[item.row_index];
            let Some(receiver) = actors.class_at(row).and_then(Receiver::lookup) else {
                continue;
            };
            let method = call.method;
            let Some(kind) = receiver.call(method.name, Some(method.instance.name)) else {
                continue;
            };
            let at = Position::new(row, base + item.row_index as u64);
            let label = match (method.instance.name, method.name) {
                ("Slide_State_Sliding", "RemoteClientModuleEnd") => {
                    "Slide_State_Sliding.RemoteClientModuleEnd"
                }
                ("State_Dashing", "RemoteClientModuleEnd") => "State_Dashing.RemoteClientModuleEnd",
                ("FightingState_WaitForKillOrAssist", "MulticastKillOrAssist") => {
                    "FightingState_WaitForKillOrAssist.MulticastKillOrAssist"
                }
                ("StartTeleportAndCheckDestination_TeleportStart", "MulticastSucceedState") => {
                    "TeleportStart.MulticastSucceedState"
                }
                ("StartTeleportAndCheckDestination_TeleportExecute", "MulticastSucceedState") => {
                    "TeleportExecute.MulticastSucceedState"
                }
                ("SelfResFindTeleportLocationState", "MulticastSucceedState") => {
                    "SelfResFindTeleportLocationState.MulticastSucceedState"
                }
                _ => method.name,
            };
            Signal::new(at, Source::Actor(receiver, kind), label)
                .emit(call.map_locations(), &mut self.signals);
        }
        for (i, row) in rows.fields.iter().enumerate() {
            if let Some(signal) = property(decoder, rows, row, actors, base + i as u64) {
                self.signals.push(signal);
            }
        }
        // Actor and field tables have no common within-packet ordinal.
        // Publish openings after field evidence, with ownership as of packet end.
        let first = actors.rows - rows.actors.len() as u64;
        for (i, row) in rows.actors.iter().enumerate() {
            if row.event != "open" {
                continue;
            }
            let Some(actor) = actors.get(row.actor_net_guid) else {
                continue;
            };
            if actor.opened.ordinal != first + i as u64 {
                continue;
            }
            let Some(spec) = client::lookup(&actor.class) else {
                continue;
            };
            if !spec.evidence(decoder.build(), Scope::Main).opened {
                continue;
            }
            let Some(receiver) = Receiver::lookup(spec.path) else {
                continue;
            };
            let Some((kind, label)) = receiver.opening() else {
                continue;
            };
            let at = Position {
                field_row_ordinal: base + rows.fields.len() as u64,
                source: RecordProvenance {
                    time_ms: row.time_ms,
                    packet_id: row.packet_id,
                    channel_index: row.channel_index,
                    actor_net_guid: row.actor_net_guid,
                    object_net_guid: None,
                },
            };
            let mut signal = Signal::new(at, Source::Actor(receiver, kind), label);
            if let (Some(x), Some(y), Some(z)) = (row.spawn_x, row.spawn_y, row.spawn_z) {
                signal.location = Some([x.into(), y.into(), z.into()]);
            }
            signal.emit(None, &mut self.signals);
        }
        self.signals[start..].sort_by_key(|s| s.at.field_row_ordinal);
        Ok(())
    }
}

fn property(
    decoder: Decoder,
    rows: ReplayRecords<'_>,
    row: &FieldRecord,
    actors: &crate::actors::Actors,
    ordinal: u64,
) -> Option<Signal> {
    let name = row.field_name.as_deref()?;
    if name == "CurrentState" {
        let (receiver, kind, label) =
            super::state::transition(decoder.build(), rows.schema, row, actors.class_at(row)?)?;
        return Some(Signal::new(
            Position::new(row, ordinal),
            Source::Actor(receiver, kind),
            label,
        ));
    }
    if !row.group_path.starts_with("/Game/Characters/") && name != "CursorWorldLocation" {
        return None;
    }
    let receiver = Receiver::lookup(actors.class_at(row)?)?;
    let kind = receiver.property(name)?;
    let update = decoder.scalar(rows.schema, row, Scope::Main)?.ok()?;
    if update.binding.argument.is_some()
        || (!update.binding.component && update.binding.receiver != receiver.path)
    {
        return None;
    }
    let mut signal = Signal::new(
        Position::new(row, ordinal),
        Source::Actor(receiver, kind),
        update.binding.name,
    );
    match update.value {
        Scalar::Vector(v) => signal.location = Some(v.to_array()),
        Scalar::NetGuid(id) if matches!(name, "Target" | "AssignedPlayspace") => {
            signal.target = Some(id)
        }
        Scalar::Flag(false) => {
            signal.label = match name {
                "IsPossessed" => "IsPossessed=false",
                "bIsRecording" => "bIsRecording=false",
                "bIsRewinding" => "bIsRewinding=false",
                "IsDeployed" => "IsDeployed=false",
                "Deployed" => "Deployed=false",
                "Possessed" => "Possessed=false",
                "SeekingActive" => "SeekingActive=false",
                "Started Defusing" => "Started Defusing=false",
                "Started Planting" => "Started Planting=false",
                "Started Attack Windup" => "Started Attack Windup=false",
                "ProjectileStopped" => "ProjectileStopped=false",
                "ProjectileThrown" => "ProjectileThrown=false",
                _ => return None,
            }
        }
        _ => {}
    }
    Some(signal)
}

// Resolve using only writes strictly before each signal. The actor table
// also rejects GUIDs whose lifetimes became inconsistent later in the file.
struct Links<'a> {
    context: &'a Context,
    cursor: Cursor<'a>,
    arenas: FxHashMap<u32, u32>,
}

impl Links<'_> {
    fn player(&self, id: u32, at: RecordProvenance) -> Option<(Agent, u32)> {
        let actors = self.context.actors();
        let actor = actors.get(id)?;
        let body = if crate::counters::player(&actor.class) {
            self.cursor.body(id, at)?
        } else {
            self.cursor.source(id, at).body()?
        };
        let agent = Agent::from_character_class(&actors.get(body.character_net_guid)?.class)?;
        Some((agent, body.player_state_net_guid))
    }

    fn owner(&self, receiver: Receiver, at: RecordProvenance) -> Option<u32> {
        if let Some((agent, state)) = self.player(at.actor_net_guid, at) {
            return (agent == receiver.agent).then_some(state);
        }
        let mut owner = None;
        for role in [EvidenceKind::Instigator, EvidenceKind::Owner] {
            let Some((id, _)) = self.cursor.prior.reference(at.actor_net_guid, role, at) else {
                continue;
            };
            if let Some((agent, state)) = self.player(id, at) {
                if agent != receiver.agent
                    || owner.replace(state).is_some_and(|other| other != state)
                {
                    return None;
                }
            }
        }
        owner
    }

    fn event(&mut self, s: Signal) -> Option<AgentMechanicEvent> {
        self.cursor.before(s.at.field_row_ordinal);
        let at = s.at.source;
        let actors = self.context.actors();
        if !actors.consistent(at) {
            return None;
        }
        let (agent, kind, class, owner, target) = match s.source {
            Source::Actor(receiver, kind) => {
                let owner = self.owner(receiver, at);
                let target = if s.label == "AssignedPlayspace" {
                    self.arenas.insert(at.actor_net_guid, s.target?);
                    None
                } else {
                    s.target
                        .and_then(|id| self.player(id, at))
                        .map(|(_, id)| id)
                };
                (receiver.agent, kind, receiver.path, owner, target)
            }
            Source::Playspace { class, destination } => {
                // Regular round spawns also enter a playspace. Require a
                // matching assignment from a live Sequoia arena.
                if destination == 0
                    || !self.arenas.iter().any(|(&arena, &id)| {
                        id == destination && actors.get(arena).is_some_and(|a| a.active(at))
                    })
                {
                    return None;
                }
                (Agent::Sequoia, Kind::DuelArena, class, None, None)
            }
            Source::Resurrection {
                class,
                caster,
                target,
            } => {
                let (agent, owner) = self.player(caster, at)?;
                if owner != caster {
                    return None;
                }
                let kind = if caster == target {
                    Kind::SelfRevive
                } else {
                    Kind::Revive
                };
                let target = actors
                    .get(target)
                    .filter(|a| a.active(at) && crate::counters::player(&a.class))
                    .map(|_| target);
                (agent, kind, class, Some(owner), target)
            }
            Source::Downed {
                class,
                subject,
                rescuer,
            } => {
                let (agent, state) = self.player(subject, at)?;
                let kind = match agent {
                    Agent::Smonk | Agent::Phoenix => Kind::SelfRevive,
                    Agent::Grenadier => Kind::Revive,
                    _ => return None,
                };
                let owner = if s.label == "MulticastRecoverWhileDowned" {
                    rescuer.and_then(|id| self.player(id, at)).map(|(_, id)| id)
                } else {
                    Some(state)
                };
                (agent, kind, class, owner, Some(state))
            }
        };
        Some(AgentMechanicEvent {
            round_number: None,
            time_ms: at.time_ms,
            packet_id: at.packet_id,
            agent_code: agent.codename(),
            kind,
            detail_label: s.label,
            actor_net_guid: at.actor_net_guid,
            owner_player: owner,
            target_player: target,
            location: s.location,
            source_class: class,
        })
    }
}

impl RecordSink for Collector {
    type Output = AgentMechanicsReport;

    fn finish(self, replay: &ReplaySummary) -> Result<Self::Output, Error> {
        projection::check_clock(None, replay, Error::Clock)?;
        if !self.context.stream.complete(replay, Origin::FirstWrite) {
            return Err(Error::Incomplete);
        }
        let mut report = AgentMechanicsReport::default();
        let mut links = Links {
            context: &self.context,
            cursor: self.context.cursor(),
            arenas: FxHashMap::default(),
        };
        for signal in self.signals {
            let Some(mut event) = links.event(signal) else {
                continue;
            };
            let end = self
                .rounds
                .partition_point(|&(time, _)| time <= event.time_ms);
            event.round_number = self.rounds[..end].last().map(|&(_, n)| n);
            *report.by_agent.entry(event.agent_code).or_default() += 1;
            *report.by_kind.entry(event.kind).or_default() += 1;
            report.events.push(event);
        }
        Ok(report)
    }
}
