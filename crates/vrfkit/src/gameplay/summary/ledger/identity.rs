//! Resolve the native event's pawn within an actor lifetime, on its own
//! clock. This is independent of the whole-match SpawnedCharacter roster.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::MatchError;
use crate::gameplay::{ActorReference, identity::checked_guid};
use crate::{ActorRecord, FieldRecord};

/// Status of a native death's actor-to-PlayerState evidence. Class and
/// mapping boundaries at the event time are deliberately unresolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum IdentityStatus {
    Resolved,
    NullReference,
    LifecycleTimeRegression,
    EventTimeLifecycleBoundary,
    NoPriorActorOpen,
    AmbiguousActorLifecycle,
    ActorClosed,
    NonCharacterActor,
    EventTimeMappingBoundary,
    NoPriorPlayerState,
    AmbiguousPlayerState,
    UntypedPlayerState,
    NullPlayerState,
}

impl IdentityStatus {
    /// Stable labels shared with the Python kill ledger.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Resolved => "resolved",
            Self::NullReference => "null_reference",
            Self::LifecycleTimeRegression => "lifecycle_time_regression",
            Self::EventTimeLifecycleBoundary => "event_time_lifecycle_boundary",
            Self::NoPriorActorOpen => "no_prior_actor_open",
            Self::AmbiguousActorLifecycle => "ambiguous_actor_lifecycle",
            Self::ActorClosed => "actor_closed",
            Self::NonCharacterActor => "non_character_actor",
            Self::EventTimeMappingBoundary => "event_time_mapping_boundary",
            Self::NoPriorPlayerState => "no_prior_player_state",
            Self::AmbiguousPlayerState => "ambiguous_player_state",
            Self::UntypedPlayerState => "untyped_player_state",
            Self::NullPlayerState => "null_player_state",
        }
    }
}

/// A validated native pawn reference and the strictly earlier actor and field
/// evidence for a PlayerState. Each source row is a physical table ordinal.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct DeathIdentity {
    pub pawn: ActorReference,
    pub status: IdentityStatus,
    pub player_state_net_guid: Option<u32>,
    pub actor_open_row: Option<u64>,
    pub actor_class: Option<Arc<str>>,
    pub mapping_time_ms: Option<u32>,
    pub mapping_packet_id: Option<u32>,
    pub mapping_field_rows: Arc<[u64]>,
}

type Coordinate = (u32, u32);

enum Boundary {
    Open(u64, Option<Arc<str>>),
    Closed,
    Conflict,
}

struct Sample {
    state: Option<u32>,
    ambiguous: bool,
    rows: Vec<u64>,
    shared: Option<Arc<[u64]>>,
}

#[derive(Default)]
pub(super) struct History {
    last: Option<Coordinate>,
    regressed: bool,
    asleep: bool,
    boundaries: BTreeMap<Coordinate, Boundary>,
    samples: BTreeMap<Arc<str>, BTreeMap<Coordinate, Sample>>,
}

impl History {
    /// True only for a continuation after a dormant row with the same class.
    pub fn actor(&mut self, row: &ActorRecord, ordinal: u64) -> Result<bool, MatchError> {
        let at = (row.time_ms, row.packet_id);
        self.regressed |= self.last.is_some_and(|prev| prev > at);
        self.last = Some(at);
        let previous = self.boundaries.last_key_value().map(|(_, v)| v);
        let boundary = match row.event {
            "dormant" => {
                self.asleep = matches!(previous, Some(Boundary::Open(..)));
                return Ok(false);
            }
            "open" if self.asleep => {
                self.asleep = false;
                if matches!(previous, Some(Boundary::Open(_, path)) if *path == row.class_path) {
                    return Ok(true);
                }
                Boundary::Conflict
            }
            "open" if matches!(previous, Some(Boundary::Open(..) | Boundary::Conflict)) => {
                Boundary::Conflict
            }
            "open" => Boundary::Open(ordinal, row.class_path.clone()),
            "close" => Boundary::Closed,
            _ => return Err(MatchError::Field("actor lifecycle")),
        };
        self.asleep = false;
        self.boundaries
            .entry(at)
            .and_modify(|v| *v = Boundary::Conflict)
            .or_insert(boundary);
        Ok(false)
    }

    pub fn mapping(&mut self, field: &FieldRecord, ordinal: u64) -> Result<(), MatchError> {
        let err = MatchError::Field("character PlayerState");
        if field.actor_net_guid == 0
            || field.handle != 14
            || field.compatible_checksum != Some(3_964_024_390)
        {
            return Err(err);
        }
        let state = if field.value.is_none() {
            None
        } else {
            Some(checked_guid(field).map_err(|_| err)?)
        };
        if state == Some(field.actor_net_guid) {
            return Err(err);
        }
        let samples = self.samples.entry(field.group_path.clone()).or_default();
        let sample = samples
            .entry((field.time_ms, field.packet_id))
            .or_insert_with(|| Sample {
                state,
                ambiguous: false,
                rows: Vec::new(),
                shared: None,
            });
        sample.ambiguous |= sample.state != state;
        sample.rows.push(ordinal);
        Ok(())
    }

    pub fn identity(&mut self, pawn: ActorReference, time: u32) -> DeathIdentity {
        let mut result = DeathIdentity {
            pawn,
            status: IdentityStatus::NoPriorActorOpen,
            player_state_net_guid: None,
            actor_open_row: None,
            actor_class: None,
            mapping_time_ms: None,
            mapping_packet_id: None,
            mapping_field_rows: Arc::default(),
        };
        result.status = self.resolve(time, &mut result);
        result
    }

    fn resolve(&mut self, time: u32, result: &mut DeathIdentity) -> IdentityStatus {
        use IdentityStatus::*;
        if result.pawn.net_guid == 0 {
            return NullReference;
        }
        if self.regressed {
            return LifecycleTimeRegression;
        }
        let through = (time, u32::MAX);
        let Some((&from, opening)) = self.boundaries.range(..=through).next_back() else {
            return NoPriorActorOpen;
        };
        if from.0 == time {
            return EventTimeLifecycleBoundary;
        }
        let path = match opening {
            Boundary::Closed => return ActorClosed,
            Boundary::Conflict => return AmbiguousActorLifecycle,
            Boundary::Open(ordinal, path) => {
                result.actor_open_row = Some(*ordinal);
                result.actor_class.clone_from(path);
                path.as_deref().unwrap_or_default()
            }
        };
        if !path.starts_with("/Game/Characters/") {
            return NonCharacterActor;
        }
        let Some((&(stamp, packet), sample)) = self
            .samples
            .get_mut(path)
            .and_then(|rows| rows.range_mut(from..=through).next_back())
        else {
            return NoPriorPlayerState;
        };
        if stamp == time {
            return EventTimeMappingBoundary;
        }
        if sample.ambiguous {
            return AmbiguousPlayerState;
        }
        result.mapping_time_ms = Some(stamp);
        result.mapping_packet_id = Some(packet);
        result.mapping_field_rows = sample
            .shared
            .get_or_insert_with(|| std::mem::take(&mut sample.rows).into())
            .clone();
        match sample.state {
            None => UntypedPlayerState,
            Some(0) => NullPlayerState,
            Some(state) => {
                result.player_state_net_guid = Some(state);
                Resolved
            }
        }
    }
}
