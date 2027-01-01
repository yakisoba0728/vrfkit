#![forbid(unsafe_code)]

//! Opt-in main-stream use and hold evidence. A target, a progress sample,
//! and permission to exploit a corpse are independent observations. None
//! establishes who performed an action or that an interaction succeeded.
//!
//! [History::events] preserves sparse user edits (including unmatched resets)
//! and individual target writes in physical order. [History::holds] links
//! only ordered changes on one user component with verified target ownership.
//! The target's progress remains keyed by its own actor and component.
//!
//! Use [read_bytes], native `read_path`, or a shared pass through [Builder].
//! Snapshots are ignored. All references are local to the main stream.

mod capture;
mod holds;

use crate::support::stream::world::Stream;
pub use crate::{counters::Position, support::stream::world::Error};
use capture::Capture;
pub use holds::{End, Hold};
use std::collections::BTreeMap;
use vrf_decode::Routes;
use vrf_engine::{ReplayEvent, ReplaySummary};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Component {
    pub actor_net_guid: u32,
    pub component_net_guid: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Change {
    Start {
        target: Component,
    },
    /// Exact null and clock sentinels. The finish code is still a wire code.
    Reset {
        finish_type: u8,
    },
    ClockRewrite,
    ChangeOnly,
    /// Includes a non-null target with unresolved or inconsistent ownership.
    Incomplete,
}

#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct UserUpdate {
    pub change: Change,
    pub last_field_row_ordinal: u64,
    pub current_using_component: Option<u32>,
    pub use_finish_type: Option<u8>,
    pub change_id: Option<i32>,
    pub current_using_start_time: Option<f32>,
    pub character: Option<u32>,
    pub net_timestamp: Option<f32>,
    pub respawn_number: Option<i32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct UserReference {
    pub index: u32,
    /// The array member references an InteractableUser component.
    pub component_net_guid: u32,
    /// Present only for an independently verified owner at this packet.
    pub actor_net_guid: Option<u32>,
}

#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Kind {
    User(Box<UserUpdate>),
    CurrentUsableTarget(u32),
    AuthUsingCharacters {
        capacity: u32,
        edits: Vec<UserReference>,
    },
    HighestProgress(f32),
    UseTime(f32),
    IsUsable(bool),
    /// A first observation has no previous state. Repeated values are retained.
    CorpseAvailability {
        previous: Option<bool>,
        can_be_exploited: bool,
    },
}

#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Event {
    /// First user field in a contiguous edit, or the scalar / array parent.
    pub position: Position,
    pub kind: Kind,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct Progress {
    pub samples: usize,
    pub positive_samples: usize,
    pub peak: Option<f32>,
    pub last: Option<f32>,
}

#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct Summary {
    pub starts: usize,
    pub resets: usize,
    pub clock_rewrites: usize,
    pub change_only: usize,
    pub incomplete: usize,
    pub target_writes: usize,
    pub user_array_writes: usize,
    pub use_time_writes: usize,
    pub usability_writes: usize,
    pub corpse_writes: usize,
    pub corpse_transitions: usize,
    /// Independent target samples, even if no user could be established.
    pub progress: BTreeMap<Component, Progress>,
}

#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct History {
    pub events: Vec<Event>,
    pub holds: Vec<Hold>,
    /// Invalid field or edit positions. A valid but partial edit is an event.
    pub refused: Vec<Position>,
}

impl History {
    pub fn summary(&self) -> Summary {
        let mut summary = Summary::default();
        for event in &self.events {
            match &event.kind {
                Kind::User(update) => match update.change {
                    Change::Start { .. } => summary.starts += 1,
                    Change::Reset { .. } => summary.resets += 1,
                    Change::ClockRewrite => summary.clock_rewrites += 1,
                    Change::ChangeOnly => summary.change_only += 1,
                    Change::Incomplete => summary.incomplete += 1,
                },
                Kind::CurrentUsableTarget(_) => summary.target_writes += 1,
                Kind::AuthUsingCharacters { .. } => summary.user_array_writes += 1,
                Kind::HighestProgress(value) => {
                    let source = event.position.source;
                    if let Some(component_net_guid) = source.object_net_guid {
                        let key = Component {
                            actor_net_guid: source.actor_net_guid,
                            component_net_guid,
                        };
                        let p = summary.progress.entry(key).or_default();
                        p.samples += 1;
                        p.positive_samples += usize::from(*value > 0.0);
                        p.peak = Some(p.peak.map_or(*value, |peak| peak.max(*value)));
                        p.last = Some(*value);
                    }
                }
                Kind::UseTime(_) => summary.use_time_writes += 1,
                Kind::IsUsable(_) => summary.usability_writes += 1,
                Kind::CorpseAvailability {
                    previous,
                    can_be_exploited,
                } => {
                    summary.corpse_writes += 1;
                    summary.corpse_transitions +=
                        usize::from(previous.is_some_and(|v| v != *can_be_exploited));
                }
            }
        }
        summary
    }
}

#[derive(Default)]
pub struct Builder {
    stream: Stream,
    capture: Capture,
}

history!(Routes::NONE);
pub use read as read_bytes;

impl Builder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        self.stream.observe(event, |packet| {
            self.capture.packet(packet);
            Ok(())
        })
    }

    pub fn finish(self, replay: &ReplaySummary) -> Result<History, Error> {
        self.stream.finish(replay)?;
        Ok(self.capture.history)
    }
}
