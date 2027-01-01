#![forbid(unsafe_code)]

//! Replicated ultimate counters and native use events. Held and acquired
//! writes remain separate, including a first write of only one counter.
mod capture;
pub mod evidence;
pub mod orbs;
pub mod rewards;
pub use crate::counters::{Origin, Position, Write};
use crate::{ActorReference, GameplayError, counters::Stream, projection};
use std::collections::BTreeMap;
use vrf_engine::{ReplayEvent, ReplaySummary};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Balance {
    pub held: Option<i32>,
    pub acquired: Option<i32>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Change {
    pub grant: i64,
    pub removed: i64,
}

impl Balance {
    fn change(self, old: Self) -> Option<Change> {
        let grant = i64::from(self.acquired?) - i64::from(old.acquired?);
        let difference = i64::from(self.held?) - i64::from(old.held?);
        Some(Change {
            grant,
            removed: grant - difference,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Step {
    pub time_ms: u32,
    pub held: Option<Write>,
    pub acquired: Option<Write>,
    pub balance: Balance,
    pub change: Option<Change>,
}

impl Step {
    pub fn consistent(&self) -> bool {
        let Balance { held, acquired } = self.balance;
        held.is_none_or(|n| (0..=9).contains(&n))
            && acquired.is_none_or(|n| n > 0)
            && held.zip(acquired).is_none_or(|(n, total)| n <= total)
            && self.change.is_none_or(|c| c.grant >= 0 && c.removed >= 0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
    pub fn steps(&self) -> &[Step] {
        &self.steps
    }
    pub fn flags(&self) -> &[Flag] {
        &self.flags
    }
    pub fn step_at(&self, t: u32) -> Option<&Step> {
        self.steps[..self.steps.partition_point(|s| s.time_ms <= t)].last()
    }
    pub fn flag_at(&self, t: u32) -> Option<Flag> {
        self.flags[..self
            .flags
            .partition_point(|f| f.position.source.time_ms <= t)]
            .last()
            .copied()
    }
    pub fn next_active(&self, t: u32) -> Option<Flag> {
        self.flags[self
            .flags
            .partition_point(|f| f.position.source.time_ms < t)..]
            .iter()
            .find(|f| f.active)
            .copied()
    }
    fn finish(&mut self, origin: Origin) {
        let mut last = Balance::default();
        for (i, step) in self.steps.iter_mut().enumerate() {
            let base = if i == 0 && origin == Origin::Zero {
                Balance {
                    held: Some(0),
                    acquired: Some(0),
                }
            } else {
                last
            };
            if let Some(w) = step.held {
                last.held = Some(w.value);
            }
            if let Some(w) = step.acquired {
                last.acquired = Some(w.value);
            }
            step.balance = last;
            step.change = last.change(base);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Link {
    pub position: Position,
    pub spawned_character: Position,
    pub player_state_net_guid: u32,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Use {
    pub event_row_ordinal: u64,
    pub time_ms: u32,
    pub character: ActorReference,
    pub link: Option<Link>,
}
#[derive(Debug, Default, PartialEq, Eq)]
pub struct History {
    pub origin: Origin,
    pub players: BTreeMap<u32, Player>,
    pub uses: Vec<Use>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("non-finite replay frame time")]
    Clock,
    #[error("unknown ultimate layout")]
    Unsupported,
    #[error("inconsistent ultimate observations or coverage")]
    Incomplete,
    #[error("invalid ultimate actor or declaration at row {row}")]
    Field { row: u64 },
    #[error("duplicate, reversed or separated ultimate write at row {row}")]
    Order { row: u64 },
    #[error("invalid native ultimate at ordinal {ordinal}")]
    Event {
        ordinal: u64,
        #[source]
        source: GameplayError,
    },
}

#[derive(Default)]
pub struct Builder {
    stream: Stream,
    spawn: u32,
    events: u64,
    links: capture::Links,
    history: History,
    error: Option<Error>,
}
counter_history!(vrf_decode::Routes::NONE);
impl Builder {
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        sticky!(self, {
            if let Some(branch) =
                projection::enter(&mut self.stream.branch, event, Error::Incomplete)?
            {
                self.spawn = crate::identity::spawn_slot(
                    vrf_decode::measured_version(branch).ok_or(Error::Unsupported)?,
                );
            }
            match event {
                ReplayEvent::ContainerEvent(chunk) => self.native(chunk)?,
                ReplayEvent::Records(rows) => self.packet(*rows)?,
                _ => {}
            }
            Ok(())
        })
    }

    pub fn finish(mut self, replay: &ReplaySummary, origin: Origin) -> Result<History, Error> {
        projection::check_clock(self.error, replay, Error::Clock)?;
        if self.events != replay.event_chunks || !self.stream.complete(replay, origin) {
            return Err(Error::Incomplete);
        }
        self.history.origin = origin;
        for (&id, player) in &mut self.history.players {
            self.stream.actors.get(id).ok_or(Error::Incomplete)?;
            player.finish(origin);
        }
        for event in &mut self.history.uses {
            event.link =
                self.links
                    .resolve(&self.stream.actors, event.character.net_guid, event.time_ms);
        }
        Ok(self.history)
    }
}
