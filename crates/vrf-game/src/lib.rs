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
mod support;
mod engagement;
mod environment;
mod inventory;
mod match_state;
mod objective;
mod perception;
mod players;
mod reports;
pub mod timeline;
mod utility;

pub use engagement::{combat, firing, health, lives, mechanics, melee, weapons};
pub use environment::{
    interactions, performance, physics_forces, random_state, regions, world, world_clock,
};
pub use inventory::{buy_requests, economy, items, loadout_state, loot};
pub use match_state::{arenas, match_flow, recognition, rules_tuning, saved_state, scores};
pub use objective::{spike, spike_actions};
pub use perception::{
    blinds, crosshair, footsteps, pings, spotting, vision_effects, voice_cosmetics, zoom,
};
pub use players::{classes, connections};
pub use reports::review;
pub use support::records;
pub use utility::{
    abilities, ability_casts, agent_mechanics, effects, gadgets, statuses, targets, ultimates,
};

use engagement::rewards;
use inventory::custody;
use match_state::rounds;
use objective::spike_summary;
use players::{association, identity, inputs, ledger, ownership, roster};
use reports::{events, streaming, summary};
#[cfg(not(target_arch = "wasm32"))]
use support::paths;
use support::{actors, array, checkpoint, context, counters, groups, projection, public_text, rpc};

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
