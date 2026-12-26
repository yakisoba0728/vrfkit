//! Portable, synchronous oozextract for vrfkit. See README.md for the
//! upstream revision and local depth bound.
#![forbid(unsafe_code)]
#![allow(clippy::too_many_arguments)]
#![warn(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::panic,
    clippy::missing_asserts_for_indexing
)]
mod algorithm;
mod decoder;
mod ooz;

pub use crate::ooz::Extractor;
pub use crate::ooz::error::OozError;
