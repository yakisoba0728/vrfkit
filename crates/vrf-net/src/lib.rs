#![forbid(unsafe_code)]

//! VALORANT demo frames and ordered, bounded replication events.
//!
//! Keep a [ReplicationReader] and [vrf_records::Registry] together for one
//! stream. Feed every ReplayData chunk to [walk_demo_frames] and number its
//! packets cumulatively. For a checkpoint, start a new pair, read its tables
//! with [vrf_records::read_checkpoint_tables], then walk the frame suffix.
//! Finish each stream once to account for incomplete partials.
//!
//! A [BlockSink] can inspect a borrowed event and use the registry at that
//! exact wire position. [BlockEvent::ContentBlock] precedes every decoded
//! field or RPC, even when the block has no payload. Reply with a function
//! count for an RPC block and a [BlockDecision] for any property tail.
//! Values that must live beyond the callback need an owned copy.
//!
//! ```
//! #![forbid(unsafe_code)]
//! use vrf_net::{BlockDecision, BlockEvent, ReplicationReader};
//! use vrf_records::Registry;
//! use vrf_testkit::{Build, actor::Actor};
//!
//! let actor = Actor::new(Build::V1311, 7, 3);
//! let open = actor.open(None, &actor.calls(4, &[(2, vec![true, false])]));
//! let mut registry = Registry::new();
//! let mut reader = ReplicationReader::new(actor.build.branch()).unwrap();
//! let mut calls = Vec::new();
//! let mut sink = |event: BlockEvent<'_>, _: &Registry| {
//!     match event {
//!         BlockEvent::ContentBlock { header, .. }
//!             if !header.is_deleted && !header.has_rep_layout => {
//!                 // The example's function table has four entries.
//!                 return Ok::<_, ()>(BlockDecision::FunctionCount(4));
//!             }
//!         BlockEvent::Rpc { handle, payload } => {
//!             calls.push((handle, payload.bit_len(), payload.to_vec()));
//!         }
//!         _ => {}
//!     }
//!     Ok(BlockDecision::Continue)
//! };
//! reader.process_packet(&open.packet(), 0, &mut registry, &mut sink).unwrap();
//! reader.finish_with_sink(&registry, &mut sink).unwrap();
//! assert_eq!(calls, [(2, 2, vec![1])]);
//! assert_eq!(reader.into_stats().rpcs, 1);
//! ```

mod blocks;
mod channel;
mod event;
pub mod field;
mod fragments;
pub mod frame;
pub mod packet;
mod replication;
mod slots;
pub mod stats;
pub mod transform;

pub use channel::PLAYER_CONTROLLER_LEAF;
pub use event::*;
pub use field::{FieldError, FieldSink, parse_class_net_cache, parse_rep_layout};
pub use frame::*;
pub use packet::{BunchHeader, PacketReadResult, RawPacketReader};
pub use replication::ReplicationReader;
pub use stats::{FramingResiduals, NetStats};
pub use transform::{Transform, UnsupportedBranch, seed_for};
