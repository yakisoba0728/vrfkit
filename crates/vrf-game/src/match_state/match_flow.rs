#![forbid(unsafe_code)]

//! Opt-in lobby and round observations. Only replay-local numeric references
//! appear in [History]. The accompanying engine summary contains private data.
//! Times are packet receipt times. Round numbers are the native wire numbers,
//! absent before the first known start or for conflicting starts.

pub(crate) mod timeline;
use crate::{groups, rpc};
pub use timeline::Error;
use timeline::Timeline;
use vrf_decode::wire::health::{field_bool, field_float, field_guid, field_int};
use vrf_engine::{ReplayEvent, ReplayRecords, ReplaySummary, Routes};
use vrf_records::{FieldRecord, FxHashMap};

const SKIRMISH_PACKAGE: &str = "/Game/GameModes/Skirmish/SkirmishGameMode";
const MODE_CLASS: u32 = 3_576_505_449;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum GameMode {
    Competitive,
    Unrated,
    Premier,
    Swiftplay,
    Skirmish,
    TeamDeathmatch,
    Deathmatch,
    Custom,
    #[default]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Player {
    pub player_state_net_guid: u32,
    /// Latest declared tier if nonnegative, including zero. This is `None`
    /// if never observed or if the latest write was negative or undecodable.
    /// Only -1 and 0 count as explicit unranked evidence for mode inference.
    pub competitive_tier: Option<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct OrbPickup {
    pub round: Option<u32>,
    pub time_ms: u32,
    pub collector_net_guid: Option<u32>,
    pub player_state_net_guid: Option<u32>,
    pub orb_net_guid: Option<u32>,
    /// Orb spawn location in world centimeters, if carried by the open.
    pub location: Option<[f32; 3]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Vote {
    Surrender,
    Remake,
    OvertimeDraw { ballot: u8 },
    Timeout,
}

impl Vote {
    fn class(path: &str) -> Option<Self> {
        Some(match path.strip_prefix("/Game/Voting/")? {
            "Surrender/SurrenderVote.SurrenderVote_C" => Self::Surrender,
            "Remake/RemakeVoteNew.RemakeVoteNew_C" => Self::Remake,
            "TimeoutVote.TimeoutVote_C" => Self::Timeout,
            "DrawVote/Vote_Draw_Round1.Vote_Draw_Round1_C" => Self::OvertimeDraw { ballot: 1 },
            "DrawVote/Vote_Draw_Round2.Vote_Draw_Round2_C" => Self::OvertimeDraw { ballot: 2 },
            "DrawVote/Vote_Draw_Round3.Vote_Draw_Round3_C" => Self::OvertimeDraw { ballot: 3 },
            _ => return None,
        })
    }
}

/// Vote codes are retained as transmitted. A vote actor can be present
/// before anyone requests a vote. Opening it is not itself a request.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum FlowKind {
    VoteRequested { vote: Vote, requester_net_guid: u32 },
    VoteState { vote: Vote, code: u8 },
    VotePeriod { vote: Vote, seconds: f32 },
    VoteStateDuration { vote: Vote, seconds: f32 },
    OvertimePriority { granted: bool },
    TimeoutCaller { actor_net_guid: Option<u32> },
    TimeoutExpiry { seconds: f32 },
    TimeoutPending,
    TimeoutStarted,
    TimeoutEnding,
    TimeoutEnded,
    Paused,
    Unpaused,
}

#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct FlowEvent {
    pub round: Option<u32>,
    pub time_ms: u32,
    pub actor_net_guid: u32,
    pub kind: FlowKind,
}

#[derive(Debug, Default, Clone, PartialEq)]
#[non_exhaustive]
pub struct History {
    pub mode: GameMode,
    /// True if the queue is estimated from a generic Bomb lobby. Explicit
    /// mode classes take precedence. Capped overtime with tactical voting
    /// suggests Premier, a dedicated observer suggests Custom, positive ranks
    /// suggest Competitive, and a complete unranked lobby suggests Unrated.
    /// Shared rules and hidden ranks can make these estimates ambiguous.
    pub mode_inferred: bool,
    pub observer_present: bool,
    pub players: Vec<Player>,
    pub orbs: Vec<OrbPickup>,
    pub events: Vec<FlowEvent>,
}

#[derive(Default)]
pub struct Builder {
    timeline: Timeline,
    pub(crate) history: History,
    bomb: bool,
    conflicting_modes: bool,
    player_indices: FxHashMap<u32, usize>,
    unranked: vrf_records::FxHashSet<u32>,
    locations: FxHashMap<u32, [f32; 3]>,
    error: Option<Error>,
}
history!(Routes::NONE);
pub use read as read_match_flow;
#[cfg(not(target_arch = "wasm32"))]
pub use read_path as read_match_flow_path;

fn vote_update(vote: Vote, row: &FieldRecord) -> Option<FlowKind> {
    Some(
        match (row.field_name.as_deref()?, row.compatible_checksum?) {
            ("Requester", 1_282_042_504) => {
                let requester_net_guid = field_guid(row).ok()?;
                if requester_net_guid == 0 {
                    return None;
                }
                FlowKind::VoteRequested {
                    vote,
                    requester_net_guid,
                }
            }
            ("CurrentState", 299_573_704) => FlowKind::VoteState {
                vote,
                code: rpc::raw_byte(row, 3)?,
            },
            ("VotePeriodSeconds", 2_354_727_697) => FlowKind::VotePeriod {
                vote,
                seconds: field_float(row).ok()?,
            },
            ("TotalTimeForCurrentState", 2_140_525_032) => FlowKind::VoteStateDuration {
                vote,
                seconds: field_float(row).ok()?,
            },
            _ => return None,
        },
    )
}

fn orb(rows: ReplayRecords<'_>, i: usize, timeline: &Timeline) -> Option<OrbPickup> {
    const PATH: &str = "/Game/BaseGameState.BaseGameState_C:OrbPickedUpRPC";
    let row = &rows.fields[i];
    let class = rpc::route(
        &timeline.stream.actors,
        rows.schema,
        row,
        "OrbPickedUpRPC",
        1_724_495_172,
    )?;
    if vrf_decode::canonical_group(class) != groups::STATE {
        return None;
    }
    let gatherer =
        |f: &FieldRecord| rpc::argument(rows.schema, f, PATH, 0, "Orb Gatherer", 2_930_585_102);
    let collectable =
        |f: &FieldRecord| rpc::argument(rows.schema, f, PATH, 1, "Collectable Orb", 2_066_098_074);
    // Parameters are sparse. Never take a second argument from a different
    // packet, receiver, or a following call with a repeated first argument.
    let (collector, object) = if gatherer(row) {
        (
            Some(row),
            rows.fields
                .get(i + 1)
                .filter(|f| rpc::same(row, f) && collectable(f)),
        )
    } else if collectable(row) {
        if i > 0 && rpc::same(row, &rows.fields[i - 1]) && gatherer(&rows.fields[i - 1]) {
            return None;
        }
        (None, Some(row))
    } else {
        return None;
    };
    let reference = |r: &FieldRecord| field_guid(r).ok().filter(|&id| id != 0);
    let collector_net_guid = collector.and_then(reference);
    let orb_net_guid = object.and_then(reference);
    Some(OrbPickup {
        round: None,
        time_ms: row.time_ms,
        collector_net_guid,
        player_state_net_guid: collector_net_guid
            .and_then(|actor| timeline.player(actor, row.packet_id)),
        orb_net_guid,
        location: None,
    })
}

/// Classify a game state, mode or game-mode component. Generic Bomb classes
/// are shared by several queues and are insufficient on their own.
pub fn classify_class(path: &str) -> GameMode {
    if groups::SWIFT_RPC.strip_suffix(vrf_records::CLASS_NET_CACHE_SUFFIX) == Some(path) {
        return GameMode::Swiftplay;
    }
    if matches!(
        path,
        groups::SKIRMISH_STATE
            | "/Game/GameModes/Skirmish/SkirmishGameMode.SkirmishGameMode_C"
            | "SkirmishGameState_C"
            | "SkirmishGameMode_C"
    ) {
        return GameMode::Skirmish;
    }
    let name = path.rsplit('.').next_back().unwrap_or_default();
    let name = name.strip_suffix("_C").unwrap_or(name);
    if !(name.ends_with("GameState")
        || name.ends_with("GameMode")
        || name.starts_with("Comp_GameMode_")
        || name.ends_with("GameModeComponent"))
    {
        return GameMode::Unknown;
    }
    if name.starts_with("Swiftplay") {
        GameMode::Swiftplay
    } else if name.starts_with("HURM") || name.starts_with("TeamDeathmatch") {
        GameMode::TeamDeathmatch
    } else if name.starts_with("Deathmatch") || name.starts_with("DeathMatch") {
        GameMode::Deathmatch
    } else if name.starts_with("Premier") || name.starts_with("Comp_GameMode_Premier") {
        GameMode::Premier
    } else if name.starts_with("Custom") || name.starts_with("Comp_GameMode_Custom") {
        GameMode::Custom
    } else if name.starts_with("Competitive") || name.starts_with("Comp_GameMode_Competitive") {
        GameMode::Competitive
    } else if name.starts_with("Unrated") || name.starts_with("Comp_GameMode_Unrated") {
        GameMode::Unrated
    } else {
        GameMode::Unknown
    }
}

impl Builder {
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        sticky!(self, {
            self.timeline.enter(event)?;
            if let ReplayEvent::Records(rows) = event {
                self.packet(*rows);
            }
            Ok(())
        })
    }

    fn mode(&mut self, path: &str) {
        let mode = classify_class(path);
        // A referenced class or a similarly named component cannot establish
        // Skirmish without the exact, live state receiver on the measured build.
        if mode == GameMode::Skirmish
            && (path != groups::SKIRMISH_STATE
                || self
                    .timeline
                    .stream
                    .branch
                    .as_deref()
                    .and_then(vrf_decode::measured_version)
                    != Some("13.11"))
        {
            return;
        }
        if mode != GameMode::Unknown {
            if self.history.mode != GameMode::Unknown && self.history.mode != mode {
                self.conflicting_modes = true;
            }
            self.history.mode = mode;
        }
    }

    fn packet(&mut self, rows: ReplayRecords<'_>) {
        for a in rows.actors {
            if a.event != "open" {
                continue;
            }
            let Some(class) = a.class_path.as_deref() else {
                continue;
            };
            let id = a.actor_net_guid;
            if self.timeline.class(id, a.packet_id) != Some(class) {
                continue;
            }
            self.bomb |= class == groups::STATE;
            if class.starts_with("/Game/GameModes/") || class.starts_with("/Script/ShooterGame.") {
                self.mode(class);
            }
            if timeline::player_state(class) && !self.player_indices.contains_key(&id) {
                self.player_indices.insert(id, self.history.players.len());
                self.history.players.push(Player {
                    player_state_net_guid: id,
                    competitive_tier: None,
                });
            }
            match class {
                "/Game/GameModes/Common/BaseObserverPlayerState.BaseObserverPlayerState_C" => {
                    self.history.observer_present = true
                }
                "/Game/GameObjects/CollectibleOrbs/UltPointOrb.UltPointOrb_C" => {
                    if let (Some(x), Some(y), Some(z)) = (a.spawn_x, a.spawn_y, a.spawn_z) {
                        if x.is_finite() && y.is_finite() && z.is_finite() {
                            self.locations.insert(id, [x, y, z]);
                        }
                    }
                }
                _ => {}
            }
        }
        for (i, row) in rows.fields.iter().enumerate() {
            self.timeline.observe_link(rows.schema, row);
            let group = row.group_path.as_ref();
            if group.starts_with("/Game/GameModes/Components/Comp_GameMode_")
                && row.object_net_guid.is_some()
                && self.timeline.stream.actors.class_at(row) == Some(groups::STATE)
                && rows.schema.declaration(row).is_some()
            {
                self.mode(group);
                if group
                    == "/Game/GameModes/Components/Comp_GameMode_Overtime_WinByTwo_Capped.Comp_GameMode_Overtime_WinByTwo_Capped_C"
                    && row.field_name.as_deref() == Some("bHasOvertimePriorityBeenGranted")
                    && row.compatible_checksum == Some(3_860_699_473)
                {
                    if let Ok(granted) = field_bool(row) {
                        self.emit(row, FlowKind::OvertimePriority { granted });
                    }
                }
            }
            if matches!(
                group,
                "/Script/ShooterGame.ObserverViewOptionsComponent"
                    | "/Script/ShooterGame.FreeCamPlayspaceComponent"
            ) {
                // The built-in replay controller has a free camera even when
                // there is no separate spectator in the lobby.
                if let Some(class) = self.timeline.stream.actors.class_at(row) {
                    if !class.ends_with(".BaseReplayController_C") && row.object_net_guid.is_some()
                    {
                        self.history.observer_present = true;
                    }
                }
            }
            if row.object_net_guid.is_some() {
                continue;
            }
            if group == groups::SKIRMISH_STATE {
                // A live state open is positive evidence. A contradictory
                // declaration or reference must not silently leave it intact.
                if (row.handle == 14
                    || row.field_name.as_deref() == Some("GameModeClass")
                    || row.compatible_checksum == Some(MODE_CLASS))
                    && self.timeline.stream.actors.class_at(row) == Some(group)
                {
                    let package = field_guid(row)
                        .ok()
                        .and_then(|id| rpc::asset(rows.schema, id));
                    self.conflicting_modes |= !crate::counters::declared(
                        rows.schema,
                        row,
                        14,
                        "GameModeClass",
                        MODE_CLASS,
                    ) || rows.schema.slot_count(group) != Some(130)
                        || package != Some(SKIRMISH_PACKAGE);
                }
                continue;
            }
            let Some(name) = row.field_name.as_deref() else {
                continue;
            };
            if name.starts_with("OrbPickedUpRPC.") {
                if let Some(mut event) = orb(rows, i, &self.timeline) {
                    event.location = event
                        .orb_net_guid
                        .and_then(|id| self.locations.get(&id).copied());
                    self.history.orbs.push(event);
                }
                continue;
            }
            if name == "MulticastTimeoutEnding" {
                if row.bit_count == 0
                    && rpc::route(
                        &self.timeline.stream.actors,
                        rows.schema,
                        row,
                        name,
                        943_640_310,
                    ) == Some(groups::STATE)
                {
                    self.emit(row, FlowKind::TimeoutEnding);
                }
                continue;
            }
            if !(group.starts_with("/Game/Voting/")
                || group.starts_with("/Game/GameModes/")
                || timeline::player_state(group))
            {
                continue;
            }
            if self.timeline.stream.actors.class_at(row) != Some(group)
                || rows.schema.declaration(row).is_none()
            {
                continue;
            }
            if let Some(vote) = Vote::class(group) {
                if let Some(kind) = vote_update(vote, row) {
                    self.emit(row, kind);
                }
            } else if timeline::player_state(group)
                && name == "CompetitiveTier"
                && row.compatible_checksum == Some(1_219_835_014)
            {
                let id = row.actor_net_guid;
                if let Some(&index) = self.player_indices.get(&id) {
                    let tier = field_int(row).ok();
                    self.history.players[index].competitive_tier = tier.filter(|&n| n >= 0);
                    if matches!(tier, Some(-1 | 0)) {
                        self.unranked.insert(id);
                    } else {
                        self.unranked.remove(&id);
                    }
                }
            } else if vrf_decode::canonical_group(group) == groups::STATE {
                if name == "GameModeClass" && row.compatible_checksum == Some(MODE_CLASS) {
                    if let Some((class, _)) =
                        field_guid(row).ok().and_then(|id| rows.schema.guid(id))
                    {
                        self.mode(class);
                    }
                } else if let Some(kind) = timeout(row) {
                    self.emit(row, kind);
                }
            }
        }
    }

    fn emit(&mut self, row: &FieldRecord, kind: FlowKind) {
        self.history.events.push(FlowEvent {
            round: None,
            time_ms: row.time_ms,
            actor_net_guid: row.actor_net_guid,
            kind,
        });
    }

    pub fn finish(mut self, replay: &ReplaySummary) -> Result<History, Error> {
        self.timeline.check(replay, self.error)?;
        for e in &mut self.history.orbs {
            e.round = self.timeline.round(e.time_ms);
        }
        for e in &mut self.history.events {
            e.round = self.timeline.round(e.time_ms);
        }
        if self.conflicting_modes || (self.bomb && self.history.mode == GameMode::Skirmish) {
            self.history.mode = GameMode::Unknown;
        } else if self.bomb && self.history.mode == GameMode::Unknown {
            let players = &self.history.players;
            let capped = self
                .history
                .events
                .iter()
                .any(|e| matches!(e.kind, FlowKind::OvertimePriority { .. }));
            let tactical = self.history.events.iter().any(|e| {
                matches!(
                    e.kind,
                    FlowKind::TimeoutStarted
                        | FlowKind::VoteRequested {
                            vote: Vote::Timeout,
                            ..
                        }
                )
            });
            self.history.mode = if capped && tactical {
                GameMode::Premier
            } else if self.history.observer_present {
                GameMode::Custom
            } else if players
                .iter()
                .any(|p| p.competitive_tier.is_some_and(|t| t > 0))
            {
                GameMode::Competitive
            } else if players.len() == 10 && self.unranked.len() == players.len() && !tactical {
                GameMode::Unrated
            } else {
                GameMode::Unknown
            };
            self.history.mode_inferred = self.history.mode != GameMode::Unknown;
        }
        Ok(self.history)
    }
}

fn timeout(row: &FieldRecord) -> Option<FlowKind> {
    Some(
        match (row.field_name.as_deref()?, row.compatible_checksum?) {
            ("MatchTimeoutCallingPlayer", 333_159_265) => FlowKind::TimeoutCaller {
                actor_net_guid: Some(field_guid(row).ok()?).filter(|&id| id != 0),
            },
            ("MatchTimeoutExpireTimeStamp", 4_071_635_693) => FlowKind::TimeoutExpiry {
                seconds: field_float(row).ok()?,
            },
            ("MatchTimeoutState", 1_899_373_293) => match rpc::raw_byte(row, 3)? {
                1 => FlowKind::TimeoutPending,
                2 => FlowKind::TimeoutStarted,
                0 => FlowKind::TimeoutEnded,
                _ => return None,
            },
            ("bIsMatchTimerPaused", 3_295_680_208) => {
                if field_bool(row).ok()? {
                    FlowKind::Paused
                } else {
                    FlowKind::Unpaused
                }
            }
            _ => return None,
        },
    )
}
