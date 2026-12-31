//! Deterministic builders for synthetic replay tests. All encoders are
//! independent of the reader crates and accept editable wire fragments.
//!
//! Use the same [Build] for the header and all [actor::Actor] values.
//! Field handles, array indices and checkpoint numbers are zero based.
//! Lower-level functions in [replay] return payloads for [chunk].
//!
//! ```
//! #![forbid(unsafe_code)]
//! use vrf_testkit::{Build, Replay, actor::Actor, frame::Frame};
//! use vrf_testkit::schema::{Group, Guid, Snapshot};
//!
//! let actor = Actor::new(Build::V1311, 2, 3);
//! let path = "/Script/Test.Light";
//! let schema = Snapshot {
//!     guids: vec![Guid::new(actor.guid, 0, path)],
//!     groups: vec![Group::new(1, path, 2).field(1, "Visible", 0)],
//! };
//! let open = actor.open(None, &actor.properties(&[(1, vec![false])]));
//! let main = Frame::new(1.0).schema(&schema).bunch(open.clone()).encode();
//! let saved = Frame::new(1.0).bunch(open).encode();
//! let mut replay = Replay::stored(actor.build);
//! replay.data(1000, 1000, &main).checkpoint(0, 1000, &schema.encode(&saved));
//! let bytes = replay.finish();
//! assert!(bytes.starts_with(&Replay::stored(actor.build).finish()));
//! ```
//!
//! For intentionally inconsistent sizes or flags, use [Replay::push_chunk]
//! with a raw payload. [mermaid::Mermaid] keeps the decoded size independent
//! from its encoded bytes. [BitBuf] remains a directly editable bit vector.
//!
//! ```
//! #![forbid(unsafe_code)]
//! use vrf_testkit::{BitBuf, BitWrite, mermaid::{BLOCK, Mermaid}};
//! let mut bits = BitBuf::new();
//! bits.bit(true).int_packed(300).rotator([None, Some(64), None], 8);
//! assert_eq!(bits.bit_len(), 28);
//! let stream = Mermaid::new().rle(BLOCK, 7, true).copy_previous(128, 8).archive(BLOCK + 128);
//! assert_eq!(&stream[..4], &((BLOCK + 128) as u32).to_le_bytes());
//! ```
#![forbid(unsafe_code)]

pub mod actor;
mod bits;
mod bytes;
pub mod checksum;
pub mod container;
pub mod doors;
pub mod effects;
pub mod event;
pub mod frame;
pub mod gameplay_effects;
pub mod mermaid;
pub mod movement;
pub mod packet;
pub mod replay;
pub mod replication;
pub mod schema;
mod test_dir;
pub mod transform;

pub use bits::{BitBuf, BitWrite, BitWriter, pack, unpack};
pub use bytes::*;
pub use container::{
    Header, Info, LOCAL_REPLAY, Replay, chunk, header_payload, header_payload_for_branch,
    replay_info, replay_preamble,
};
pub use mermaid::{archive_that_panics_the_codec, archive_with_unread_input};
pub use replication::life_change;
pub use test_dir::TestDir;
pub use transform::Build;
