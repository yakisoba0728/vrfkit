//! Ultimate-point balances, replicated activity flags and native use events.
//!
//! Held and acquired counters can be written independently. Each step keeps
//! both physical writes, including omissions, and the resulting balance.
//! Removed points include resets. A use need not coincide with a change of
//! points or with the start of a flag span.
//!
//! ```no_run
//! use vrfkit::gameplay::ultimates::{self, Origin};
//! let (history, _) = ultimates::read_path("match.vrf", Origin::FirstWrite)?;
//! for player in history.players.values() {
//!     for step in player.steps().iter().filter(|step| !step.consistent()) {
//!         println!("check counter at {} ms", step.time_ms);
//!     }
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod source;
#[cfg(test)]
mod tests;

use super::{ActorReference, GameplayError, counters::Stream};
use crate::{ReadError, ReadOptions, ReplayEvent, ReplaySummary};
use std::collections::BTreeMap;

pub use super::counters::{Origin, Position, Write};

/// Last observed counter values. Missing first writes stay unknown.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Balance {
    pub held: Option<i32>,
    pub acquired: Option<i32>,
}

/// Parallel changes over the same interval. A positive grant and removal
/// can appear together even if only one of the counters was sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Change {
    pub grant: i64,
    pub removed: i64,
}

impl Balance {
    fn change(self, previous: Self) -> Option<Change> {
        let grant = i64::from(self.acquired?) - i64::from(previous.acquired?);
        let delta = i64::from(self.held?) - i64::from(previous.held?);
        Some(Change {
            grant,
            removed: grant - delta,
        })
    }
}

/// One member of the timestamp union for a single PlayerState.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Step {
    pub time_ms: u32,
    pub held: Option<Write>,
    pub acquired: Option<Write>,
    pub balance: Balance,
    /// Absent until both sides of the interval have a known balance.
    pub change: Option<Change>,
}

impl Step {
    /// Check measured ranges and conservation without clamping any value.
    /// A missing baseline alone is not an inconsistency.
    #[must_use]
    pub fn consistent(&self) -> bool {
        let Balance { held, acquired } = self.balance;
        held.is_none_or(|v| (0..=9).contains(&v))
            && acquired.is_none_or(|v| v > 0)
            && held.zip(acquired).is_none_or(|(h, a)| h <= a)
            && self.change.is_none_or(|c| c.grant >= 0 && c.removed >= 0)
    }
}

/// An explicit bUltimateActive observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Flag {
    pub position: Position,
    pub active: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Player {
    steps: Vec<Step>,
    flags: Vec<Flag>,
}

impl Player {
    #[must_use]
    pub fn steps(&self) -> &[Step] {
        &self.steps
    }

    #[must_use]
    pub fn flags(&self) -> &[Flag] {
        &self.flags
    }

    /// Last counter update through the inclusive field timestamp.
    #[must_use]
    pub fn step_at(&self, time_ms: u32) -> Option<&Step> {
        let i = self.steps.partition_point(|s| s.time_ms <= time_ms);
        self.steps[..i].last()
    }

    /// Last explicit flag through the inclusive field timestamp.
    #[must_use]
    pub fn flag_at(&self, time_ms: u32) -> Option<Flag> {
        let i = self
            .flags
            .partition_point(|f| f.position.source.time_ms <= time_ms);
        self.flags[..i].last().copied()
    }

    /// First true flag at or after the requested time, without inferring
    /// which event, if any, it relates to.
    #[must_use]
    pub fn next_active(&self, time_ms: u32) -> Option<Flag> {
        let i = self
            .flags
            .partition_point(|f| f.position.source.time_ms < time_ms);
        self.flags[i..].iter().find(|f| f.active).copied()
    }

    fn finish(&mut self, origin: Origin) {
        let mut previous = Balance::default();
        for (i, step) in self.steps.iter_mut().enumerate() {
            let balance = Balance {
                held: step.held.map(|w| w.value).or(previous.held),
                acquired: step.acquired.map(|w| w.value).or(previous.acquired),
            };
            let base = if i == 0 && origin == Origin::Zero {
                Balance {
                    held: Some(0),
                    acquired: Some(0),
                }
            } else {
                previous
            };
            step.balance = balance;
            step.change = balance.change(base);
            previous = balance;
        }
    }
}

/// Reciprocal writes strictly before a use. Same-time resends must agree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Link {
    /// The character's PlayerState property.
    pub position: Position,
    /// The PlayerState's SpawnedCharacter property.
    pub spawned_character: Position,
    pub player_state_net_guid: u32,
}

/// An explicit native event. The container clock does not supply a packet ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Use {
    pub event_row_ordinal: u64,
    pub time_ms: u32,
    pub character: ActorReference,
    /// Absent if a lifetime or preceding link cannot be established.
    pub link: Option<Link>,
}

#[derive(Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct History {
    pub origin: Origin,
    /// Keyed by main-stream PlayerState. No implicit zero-valued players.
    pub players: BTreeMap<u32, Player>,
    /// Physical container order. Multiple uses can share the same flag.
    pub uses: Vec<Use>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("non-finite replay frame time")]
    Clock,
    #[error("ultimate layout not measured on this branch")]
    Unsupported,
    #[error("missing or inconsistent main-stream evidence")]
    Incomplete,
    #[error("invalid ultimate declaration, actor or value at row {row}")]
    Field { row: u64 },
    #[error("duplicate, reversed or separated ultimate writes at row {row}")]
    Order { row: u64 },
    #[error("invalid ultimate event at ordinal {ordinal}")]
    Event {
        ordinal: u64,
        #[source]
        source: GameplayError,
    },
}

/// Observe all reader callbacks in file order. No wire routes are required.
#[derive(Default)]
pub struct Builder {
    stream: Stream,
    events: u64,
    spawn: u32,
    links: source::Links,
    history: History,
    error: Option<Error>,
}

impl Builder {
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        checked_observation!(
            self,
            match (&self.stream.branch, event) {
                (None, ReplayEvent::Metadata(m)) => {
                    let branch = &m.header.replay_version.branch;
                    if let Some(version) = vrf_decode::measured_version(branch) {
                        self.spawn = super::identity::spawn_slot(version);
                        self.stream.branch = Some(branch.clone());
                        Ok(())
                    } else {
                        Err(Error::Unsupported)
                    }
                }
                (Some(_), ReplayEvent::Records(batch)) => self.records(*batch),
                (Some(_), ReplayEvent::ContainerEvent(chunk)) => self.event(chunk),
                (Some(_), ReplayEvent::Checkpoint(_)) => Ok(()),
                _ => Err(Error::Incomplete),
            }
        )
    }

    /// Resolve native events only after both timelines are complete.
    pub fn finish(mut self, replay: &ReplaySummary, origin: Origin) -> Result<History, Error> {
        super::check_clock(self.error, replay.non_finite_frame_times, Error::Clock)?;
        if self.events != replay.event_chunks || !self.stream.complete(replay, origin) {
            return Err(Error::Incomplete);
        }
        self.history.origin = origin;
        for (&state, player) in &mut self.history.players {
            if self.stream.actors.get(state).is_none() {
                return Err(Error::Incomplete);
            }
            player.finish(origin);
        }
        for event in &mut self.history.uses {
            let pawn = event.character.net_guid;
            event.link = self.links.resolve(&self.stream.actors, pawn, event.time_ms);
        }
        Ok(self.history)
    }
}

/// Read all three histories from a single replay without retaining movement.
pub fn read_path(
    path: impl AsRef<std::path::Path>,
    origin: Origin,
) -> Result<(History, ReplaySummary), ReadError<Error>> {
    super::read_history(path, ReadOptions::default(), Builder::observe, |b, r| {
        b.finish(r, origin)
    })
}
