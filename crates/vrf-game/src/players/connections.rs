#![forbid(unsafe_code)]

//! Controller ownership and per-player consensus over the replicated
//! connection views. Public results retain local references and row positions.
mod arrays;
mod source;
use crate::{RecordProvenance, projection};
use arrays::View;
use std::collections::BTreeMap;
use vrf_decode::Routes;
use vrf_engine::{ReplayEvent, ReplaySummary};

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("non-finite replay frame time")]
    Clock,
    #[error("unsupported connection layout")]
    Unsupported,
    #[error("incomplete main-stream observation")]
    Incomplete,
    #[error("invalid connection actor, class or channel lifetime")]
    Actor,
    #[error("unexpected field or missing connection declaration")]
    Declaration,
    #[error("missing, duplicate or inconsistent player identity")]
    Identity,
    #[error("inconsistent team component or mixed owner view")]
    Team,
    #[error("invalid connection reference")]
    Reference,
    #[error("invalid connection status window")]
    Window,
    #[error("connection array disagrees with its expanded members")]
    Children,
    #[error("incomplete or ambiguous connection slots")]
    Slots,
    #[error("controller is not uniquely linked to a member of its view")]
    Owner,
    #[error("connection observations are out of order")]
    Order,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Pair {
    pub afk: bool,
    pub status: u8,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Missing,
    Consensus(Pair),
    Conflict,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Change {
    pub time_ms: u32,
    pub player_state_net_guid: u32,
    pub state: State,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct OwnerWrite {
    pub source: RecordProvenance,
    pub row_ordinal: u64,
    pub controller_net_guid: u32,
    raw: [u8; 3],
    len: u8,
}
impl OwnerWrite {
    pub fn raw_bits(&self) -> &[u8] {
        &self.raw[..usize::from(self.len)]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ControllerWrite {
    pub current: OwnerWrite,
    pub previous: Option<OwnerWrite>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Assignment {
    Initial,
    AfterClear,
    AfterNonzero,
    Clear,
}
impl ControllerWrite {
    pub fn kind(&self) -> Assignment {
        match (
            self.current.controller_net_guid,
            self.previous.map(|w| w.controller_net_guid),
        ) {
            (0, _) => Assignment::Clear,
            (_, None) => Assignment::Initial,
            (_, Some(0)) => Assignment::AfterClear,
            _ => Assignment::AfterNonzero,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Vote {
    pub owner: OwnerWrite,
    pub array_time_ms: u32,
    pub array_row_ordinal: u64,
    pub index: u8,
    pub pair: Pair,
    pub subject_row_ordinal: u64,
    pub afk_row_ordinal: u64,
    pub status_row_ordinal: u64,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct TeamCode {
    pub source: RecordProvenance,
    pub row_ordinal: u64,
    pub code: u8,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Coverage {
    pub players: u64,
    pub observers: u64,
    pub base_arrays: u64,
    pub owner_arrays: u64,
    pub with_owner: u64,
    pub null_owner: u64,
    pub without_owner: u64,
    pub bits: u64,
    pub changed_slots: u64,
    pub leaves: u64,
    pub expanded: u64,
    pub replacements: u64,
}
#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct History {
    pub coverage: Coverage,
    teams: BTreeMap<u32, TeamCode>,
    views: BTreeMap<u32, View>,
    controllers: Vec<ControllerWrite>,
    times: Vec<u32>,
    changes: Vec<Change>,
}
impl History {
    pub fn players(&self) -> impl ExactSizeIterator<Item = (u32, &TeamCode)> {
        self.teams.iter().map(|(&id, code)| (id, code))
    }
    pub fn times(&self) -> &[u32] {
        &self.times
    }
    pub fn view_owners(&self) -> impl Iterator<Item = &OwnerWrite> {
        self.views.values().flat_map(|v| v.owners.iter())
    }
    pub fn controllers(&self) -> &[ControllerWrite] {
        &self.controllers
    }
    pub fn changes(&self) -> &[Change] {
        &self.changes
    }
    pub fn owner_at(&self, actor: u32, time_ms: u32) -> Option<OwnerWrite> {
        self.views.get(&actor)?.owner_at(time_ms)
    }
    pub fn votes_at(&self, player: u32, time_ms: u32) -> Vec<Vote> {
        if !self.teams.contains_key(&player) {
            return Vec::new();
        }
        self.views
            .values()
            .filter_map(|v| v.vote(player, time_ms))
            .collect()
    }
    pub fn next_consensus(&self, player: u32, time_ms: u32) -> Option<&Change> {
        let index = self.changes.partition_point(|c| c.time_ms <= time_ms);
        self.changes[index..]
            .iter()
            .find(|c| c.player_state_net_guid == player && matches!(c.state, State::Consensus(_)))
    }
}

#[derive(Default)]
pub struct Builder {
    source: source::Source,
    error: Option<Error>,
}
history!(Routes::NONE);
impl Builder {
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        sticky!(self, self.source.observe(event))
    }
    pub fn finish(self, replay: &ReplaySummary) -> Result<History, Error> {
        projection::check_clock(self.error, replay, Error::Clock)?;
        self.source.finish(replay)
    }
}
