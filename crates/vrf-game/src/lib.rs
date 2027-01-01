#![forbid(unsafe_code)]

//! Match summaries, event subscriptions and replay-local histories.
//!
//! [read] assembles the main stream and returns a [MatchSummary] paired with
//! the reader's summary. Keep that pair together when formatting gameplay v1.
//! Both the metadata and the roster can contain private identifiers. The
//! [JSON report](MatchSummary::to_json) selects only public fields.
//!
//! ```
//! #![forbid(unsafe_code)]
//! # let bytes = vrf_testkit::replay_preamble();
//! let decoded = vrf_game::read(&bytes)?;
//! let report = decoded.value.to_json(&decoded.summary)?;
//! assert!(report.ends_with('\n'));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! [stream] delivers owned, redacted [GameplayEvent]s in file order. Native
//! deaths retain unresolved actor references. Use [read] for the completed
//! roster and credited kills. A consumer should treat observations as
//! provisional until the read succeeds.
//!
//! ```
//! #![forbid(unsafe_code)]
//! use vrf_game::{GameplayEvent, GameplayKind, stream};
//! # let bytes = vrf_testkit::replay_preamble();
//! let mut starts = Vec::new();
//! let counts = stream(&bytes, &mut |event: GameplayEvent| {
//!     if let GameplayKind::RoundStarted { round_number } = event.kind {
//!         starts.push(round_number);
//!     }
//!     Ok::<_, std::convert::Infallible>(())
//! })?;
//! assert_eq!(counts.round_started, starts.len() as u64);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! To combine evidence from one traversal, select the union of the builders'
//! requirements and offer each borrowed [vrf_engine::ReplayEvent] to every
//! builder in order. Finish them against the same [vrf_engine::ReplaySummary].
//! [review] combines related histories and retains their individual refusals.
//! [review::saved] keeps each checkpoint independent. [world::doors] is a
//! separate opt-in observer.

#[macro_use]
mod projection;

mod actors;
mod array;
mod association;
mod checkpoint;
mod context;
mod counters;
mod custody;
mod events;
mod groups;
mod identity;
mod inputs;
mod ledger;
mod ownership;
#[cfg(not(target_arch = "wasm32"))]
mod paths;
mod public_text;
mod report;
mod rewards;
mod roster;
mod rounds;
mod rpc;
mod spike_summary;
mod streaming;
mod summary;

pub mod abilities;
pub mod ability_casts;
pub mod agent_mechanics;
pub mod arenas;
pub mod blinds;
pub mod buy_requests;
pub mod classes;
pub mod combat;
pub mod connections;
pub mod crosshair;
pub mod economy;
pub mod effects;
pub mod firing;
pub mod footsteps;
pub mod gadgets;
pub mod health;
pub mod interactions;
pub mod items;
pub mod lives;
pub mod loadout_state;
pub mod loot;
pub mod match_flow;
pub mod mechanics;
pub mod melee;
pub mod performance;
pub mod physics_forces;
pub mod pings;
pub mod random_state;
pub mod recognition;
pub mod records;
pub mod regions;
pub mod review;
pub mod rules_tuning;
pub mod saved_state;
pub mod scores;
pub mod spike;
pub mod spike_actions;
pub mod spotting;
pub mod statuses;
pub mod targets;
pub mod timeline;
pub mod ultimates;
pub mod vision_effects;
pub mod voice_cosmetics;
pub mod weapons;
pub mod world;
pub mod world_clock;
pub mod zoom;

pub use association::{Association, Associations};
pub use checkpoint::CheckpointVisitor;
pub use custody::*;
pub use events::*;
pub use identity::*;
pub use inputs::*;
pub use ledger::*;
pub use public_text::PublicText;
pub use records::*;
pub use rewards::*;
pub use roster::*;
pub use rounds::*;
pub use spike_summary::*;
pub use streaming::*;
pub use summary::*;
pub use world::{doors, interactables};

use vrf_engine::{MovementMode, ReadOptions};
use vrf_records::FieldRecord;

fn counts_only() -> ReadOptions {
    ReadOptions::default().with_movement(MovementMode::Counts)
}

fn checked_location(row: &FieldRecord) -> Option<vrf_decode::FVector> {
    use std::fmt::{self, Write};

    // Compare the exact Display spelling without allocating another vector
    // string for every cast target, damage point or spike location.
    struct Expected<'a>(&'a str);
    impl Write for Expected<'_> {
        fn write_str(&mut self, part: &str) -> fmt::Result {
            self.0 = self.0.strip_prefix(part).ok_or(fmt::Error)?;
            Ok(())
        }
    }

    let vector = vrf_decode::FVector::from_finite_doubles(row.raw_bits.as_deref()?, row.bit_count)?;
    let mut expected = Expected(row.value_str()?);
    write!(expected, "{vector}").ok()?;
    expected.0.is_empty().then_some(vector)
}
