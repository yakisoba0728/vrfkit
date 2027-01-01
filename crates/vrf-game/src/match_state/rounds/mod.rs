#![forbid(unsafe_code)]

//! Round windows open at resets, or at the first observed phase of an
//! already-running round. Native starts are joined only after these windows
//! have been checked against their named RPCs.

mod builder;
mod model;
mod skirmish;

pub(crate) use builder::{Marker, RoundField, Rounds};
pub use model::*;
