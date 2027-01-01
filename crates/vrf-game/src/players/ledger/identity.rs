#![forbid(unsafe_code)]

//! Two independent clocks participate in death resolution. Sorting by the
//! pair (time, packet) breaks ties between writes, while a time tied with
//! the event itself is always an unresolved boundary.
use crate::{ActorReference, MatchError, identity::checked_guid};
use smallvec::SmallVec;
use std::{collections::BTreeMap, sync::Arc};
use vrf_records::{ActorRecord, FieldRecord, FxHashMap};

macro_rules! statuses {
    ($($name:ident => $label:literal),+ $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        #[non_exhaustive]
        pub enum IdentityStatus { $($name),+ }
        impl IdentityStatus {
            pub const fn as_str(self) -> &'static str {
                match self { $(Self::$name => $label),+ }
            }
        }
    }
}
statuses! {
    Resolved => "resolved",
    NullReference => "null_reference",
    LifecycleTimeRegression => "lifecycle_time_regression",
    EventTimeLifecycleBoundary => "event_time_lifecycle_boundary",
    NoPriorActorOpen => "no_prior_actor_open",
    AmbiguousActorLifecycle => "ambiguous_actor_lifecycle",
    ActorClosed => "actor_closed",
    NonCharacterActor => "non_character_actor",
    EventTimeMappingBoundary => "event_time_mapping_boundary",
    NoPriorPlayerState => "no_prior_player_state",
    AmbiguousPlayerState => "ambiguous_player_state",
    UntypedPlayerState => "untyped_player_state",
    NullPlayerState => "null_player_state",
}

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

type Point = (u32, u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Edge {
    Open,
    Dormant,
    Close,
}

/// Single compact log shared with custody. The index is the physical actor
/// ordinal. Dynamic transforms and unrelated object paths never enter it.
pub(crate) struct ActorChange {
    pub id: u32,
    pub class: Option<Arc<str>>,
    pub channel: u32,
    pub point: Point,
    pub edge: Edge,
}

impl TryFrom<&ActorRecord> for ActorChange {
    type Error = MatchError;
    fn try_from(row: &ActorRecord) -> Result<Self, MatchError> {
        let edge = match row.event {
            "open" => Edge::Open,
            "dormant" => Edge::Dormant,
            "close" => Edge::Close,
            _ => return Err(MatchError::Field("actor lifecycle")),
        };
        Ok(Self {
            edge,
            id: row.actor_net_guid,
            class: row.class_path.clone(),
            channel: row.channel_index,
            point: (row.time_ms, row.packet_id),
        })
    }
}

#[derive(Default)]
struct Life {
    last: Option<Point>,
    max: Option<(Point, Boundary)>,
    dormant: bool,
}

#[derive(Clone, Copy)]
enum Boundary {
    Open(usize),
    Closed,
    Conflict,
}

#[derive(Default)]
struct Pawn {
    regressed: bool,
    boundaries: Vec<(Point, Boundary)>,
}

struct Sample {
    state: Option<u32>,
    conflict: bool,
    rows: SmallVec<[u64; 1]>,
    frozen: Option<Arc<[u64]>>,
}

#[derive(Default)]
pub(crate) struct Links {
    pawns: FxHashMap<u32, Pawn>,
    writes: FxHashMap<u32, BTreeMap<Arc<str>, BTreeMap<Point, Sample>>>,
}

impl Links {
    pub fn consider(&mut self, pawn: ActorReference) {
        self.pawns.entry(pawn.net_guid).or_default();
    }

    pub fn write(&mut self, row: &FieldRecord, ordinal: u64) -> Result<(), MatchError> {
        if row.object_net_guid.is_some() || !row.group_path.starts_with("/Game/Characters/") {
            return Ok(());
        }
        let err = MatchError::Field("character PlayerState");
        if row.actor_net_guid == 0
            || row.handle != 14
            || row.compatible_checksum != Some(3_964_024_390)
        {
            return Err(err);
        }
        let state = if row.value.is_none() {
            None
        } else {
            Some(checked_guid(row).map_err(|_| err)?)
        };
        if state == Some(row.actor_net_guid) {
            return Err(err);
        }
        let samples = self
            .writes
            .entry(row.actor_net_guid)
            .or_default()
            .entry(row.group_path.clone())
            .or_default();
        let slot = samples
            .entry((row.time_ms, row.packet_id))
            .or_insert_with(|| Sample {
                state,
                conflict: false,
                rows: SmallVec::new(),
                frozen: None,
            });
        slot.conflict |= state != slot.state;
        slot.rows.push(ordinal);
        Ok(())
    }

    /// Track wake counts for every actor but allocate boundary lists only
    /// for references that will be queried by a native death.
    pub fn index(&mut self, rows: &[ActorChange]) -> u64 {
        let mut cursors = FxHashMap::<u32, Life>::default();
        let mut wakes = 0;
        for (i, row) in rows.iter().enumerate() {
            let life = cursors.entry(row.id).or_default();
            let mut pawn = self.pawns.get_mut(&row.id);
            if life
                .last
                .replace(row.point)
                .is_some_and(|prev| prev > row.point)
            {
                if let Some(target) = pawn.as_deref_mut() {
                    target.regressed = true;
                }
            }
            let previous = life.max.map(|(_, state)| state);
            let dormant = std::mem::take(&mut life.dormant);
            let next = match (row.edge, previous) {
                (Edge::Dormant, _) => {
                    life.dormant = matches!(previous, Some(Boundary::Open(_)));
                    continue;
                }
                (Edge::Open, Some(Boundary::Open(open)))
                    if dormant && rows[open].class == row.class =>
                {
                    wakes += 1;
                    continue;
                }
                (Edge::Open, Some(Boundary::Open(_) | Boundary::Conflict)) => Boundary::Conflict,
                (Edge::Open, _) if dormant => Boundary::Conflict,
                (Edge::Open, _) => Boundary::Open(i),
                (Edge::Close, _) => Boundary::Closed,
            };
            // A clock regression already prevents identity resolution.
            // Only the greatest boundary remains relevant to future wakes.
            if life.max.is_some_and(|(at, _)| at > row.point) {
                continue;
            }
            let same = life.max.is_some_and(|(at, _)| at == row.point);
            let boundary = if same { Boundary::Conflict } else { next };
            life.max = Some((row.point, boundary));
            if let Some(pawn) = pawn {
                if same {
                    pawn.boundaries.pop();
                }
                pawn.boundaries.push((row.point, boundary));
            }
        }
        wakes
    }

    pub fn identify(
        &mut self,
        actor: ActorReference,
        time_ms: u32,
        log: &[ActorChange],
    ) -> DeathIdentity {
        let mut id = DeathIdentity {
            pawn: actor,
            status: IdentityStatus::NoPriorActorOpen,
            actor_open_row: None,
            actor_class: None,
            player_state_net_guid: None,
            mapping_time_ms: None,
            mapping_packet_id: None,
            mapping_field_rows: Arc::default(),
        };
        id.status = self.resolve(&mut id, time_ms, log);
        id
    }

    fn resolve(
        &mut self,
        id: &mut DeathIdentity,
        time: u32,
        log: &[ActorChange],
    ) -> IdentityStatus {
        use IdentityStatus::*;
        let key = id.pawn.net_guid;
        if key == 0 {
            return NullReference;
        }
        let Some(pawn) = self.pawns.get(&key) else {
            return NoPriorActorOpen;
        };
        if pawn.regressed {
            return LifecycleTimeRegression;
        }
        let end = pawn.boundaries.partition_point(|(at, _)| at.0 <= time);
        let Some(&(start, boundary)) = pawn.boundaries[..end].last() else {
            return NoPriorActorOpen;
        };
        if start.0 == time {
            return EventTimeLifecycleBoundary;
        }
        match boundary {
            Boundary::Closed => return ActorClosed,
            Boundary::Conflict => return AmbiguousActorLifecycle,
            Boundary::Open(index) => {
                id.actor_open_row = Some(index as u64);
                id.actor_class.clone_from(&log[index].class);
            }
        }
        let Some(path) = id
            .actor_class
            .as_deref()
            .filter(|p| p.starts_with("/Game/Characters/"))
        else {
            return NonCharacterActor;
        };
        let Some((&(stamp, packet), sample)) = self
            .writes
            .get_mut(&key)
            .and_then(|classes| classes.get_mut(path))
            .and_then(|edits| edits.range_mut(start..=(time, u32::MAX)).next_back())
        else {
            return NoPriorPlayerState;
        };
        if stamp == time {
            return EventTimeMappingBoundary;
        }
        if sample.conflict {
            return AmbiguousPlayerState;
        }
        id.mapping_time_ms = Some(stamp);
        id.mapping_packet_id = Some(packet);
        id.mapping_field_rows = sample
            .frozen
            .get_or_insert_with(|| Arc::from(std::mem::take(&mut sample.rows).as_slice()))
            .clone();
        match sample.state {
            None => UntypedPlayerState,
            Some(0) => NullPlayerState,
            Some(state) => {
                id.player_state_net_guid = Some(state);
                Resolved
            }
        }
    }
}
